//! Assembly (spec §4.2): the Broker, the services and their Port implementations, and the
//! main loop that plays the UI thread.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ros2studio_agent_client::AgentLink;
use ros2studio_application::broker::{Broker, BrokerMsg, Interface, OperationFinished, ServiceRef, StreamHandle};
use ros2studio_application::clock::{Clock, SystemClock};
use ros2studio_application::error::ErrorInfo;
use ros2studio_application::interfaces::connection::{
    ConnectionMsg, ConnectionService, ConnectionState, ConnectionStateChanged, ConnectionTarget, LinkFactory, SubscriptionFailed,
};
use ros2studio_application::interfaces::data::{DataEngine, DataMsg, StreamRequest};
use ros2studio_application::interfaces::graph::GraphService;
use ros2studio_application::model::{MessageEnvelope, OpId, Principal, Secret, SourceId};
use ros2studio_application::pool::ThreadPool;
use ros2studio_application::port::{DataSource, RosLink, SourceError};
use ros2studio_application::services::connection::{descriptor, ConnectionDeps, ConnectionServiceImpl};
use ros2studio_application::services::data::{self, DataDeps, DataEngineImpl, DataLimits, FileDeps};
use ros2studio_application::services::graph::{self as graph_service, GraphServiceImpl};
use ros2studio_application::services::panels::{GraphPanelService, GraphView, TopicPanelLimits, TopicPanelService, ValueTree};
use ros2studio_application::task::Poster;
use ros2studio_fake_agent::{FakeAgent, Script};
use ros2studio_source_mcap::McapSource;
use ros2studio_source_rosbag2::{is_bag, Rosbag2Source};

use crate::error::CliError;
use crate::print;
use crate::view::Plain;
use crate::{Args, Command};

/// The main loop's queue. Not bounded by blocking: the main loop posts to itself (Broker
/// events), so a full queue would stall it for good. Its traffic is bounded instead: each
/// message answers one request or reports one Graph change, heartbeat or stream end, and
/// message data stays in the bounded topic streams, of which at most one `Wake` is queued.
enum AppMsg {
    Broker(BrokerMsg),
    Connection(ConnectionMsg),
    Data(DataMsg),
    Wake,
}

/// Messages a topic stream buffers between two frames.
const STREAM_CAPACITY: usize = 1000;

/// The main loop's frame: the Data Engine's `tick` runs at least this often.
const FRAME: Duration = Duration::from_millis(100);

/// Decode pool threads.
const DECODE_THREADS: usize = 2;

/// File pool threads (opening and indexing files).
const FILE_THREADS: usize = 2;

/// A rosbag2 bag or an MCAP file as a data source (the File sources' assembly).
fn open_file(path: &Path, id: SourceId) -> Result<Arc<dyn DataSource>, SourceError> {
    let open_mcap = |path: &Path| Ok(Box::new(McapSource::open(path, id.clone())?) as Box<dyn DataSource>);
    if is_bag(path) {
        Ok(Arc::new(Rosbag2Source::open(path, id.clone(), &open_mcap)?))
    } else {
        Ok(Arc::new(McapSource::open(path, id)?))
    }
}

/// Results of the operations the CLI started (opening files).
type Finished = Rc<RefCell<BTreeMap<OpId, Result<SourceId, ErrorInfo>>>>;

fn poster<M: Send + 'static>(tx: &mpsc::Sender<AppMsg>, wrap: fn(M) -> AppMsg) -> Poster<M> {
    let tx = Mutex::new(tx.clone());
    Arc::new(move |m| {
        let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(wrap(m));
    })
}

pub(crate) fn run(args: Args) -> Result<ExitCode, CliError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| CliError::io("tokio runtime", &e))?;
    let clock = Arc::new(SystemClock::new());
    let (tx, rx) = mpsc::channel();

    // Fake Agents from scripts, by address; their timelines run on the runtime.
    let mut fakes = BTreeMap::new();
    let mut targets = Vec::new();
    for path in &args.fakes {
        let (address, agent, script) = load_fake(path)?;
        script.run(&agent, runtime.handle()).map_err(|e| CliError::setup(path.display().to_string(), e))?;
        let source = SourceId::new(format!("agent:{}", script.robot_id));
        if targets.iter().any(|t: &ConnectionTarget| t.source_id == source) {
            return Err(CliError::DuplicateRobot(script.robot_id.clone()));
        }
        targets.push(ConnectionTarget { source_id: source, address: address.clone(), token: script.token.clone().map(Secret::new) });
        fakes.insert(address, agent);
    }
    for address in &args.agents {
        let source = SourceId::new(format!("agent:{address}"));
        targets.push(ConnectionTarget { source_id: source, address: address.clone(), token: args.token.clone().map(Secret::new) });
    }
    let link_clock: Arc<dyn Clock> = clock.clone();
    let links: LinkFactory = Arc::new(move |target: &ConnectionTarget| match fakes.get(&target.address) {
        Some(agent) => Ok(Arc::new(agent.clone()) as Arc<dyn RosLink>),
        None => Ok(Arc::new(AgentLink::new(&target.address, Arc::clone(&link_clock))?) as Arc<dyn RosLink>),
    });

    let mut broker = Broker::new(clock.clone(), poster(&tx, AppMsg::Broker));
    let deps = ConnectionDeps {
        runtime: runtime.handle().clone(),
        clock: clock.clone(),
        post: poster(&tx, AppMsg::Connection),
        links,
        client_id: format!("ros2studio-cli/{}", env!("CARGO_PKG_VERSION")),
    };
    let service = Box::new(ConnectionServiceImpl::new(deps));
    broker.register::<dyn ConnectionService>(descriptor(), service).map_err(|e| CliError::setup("broker", e))?;
    let decode = ThreadPool::new("decode", DECODE_THREADS).map_err(|e| CliError::io("decode pool", &e))?;
    let files = FileDeps {
        pool: Arc::new(ThreadPool::new("file", FILE_THREADS).map_err(|e| CliError::io("file pool", &e))?),
        open: Arc::new(open_file),
        post: poster(&tx, AppMsg::Data),
    };
    let data_deps = DataDeps { clock, decode: Arc::new(decode), limits: DataLimits::default(), files: Some(files) };
    broker
        .register::<dyn DataEngine>(data::descriptor(), Box::new(DataEngineImpl::new(data_deps)))
        .map_err(|e| CliError::setup("broker", e))?;
    broker
        .register::<dyn GraphService>(graph_service::descriptor(), Box::new(GraphServiceImpl::new()))
        .map_err(|e| CliError::setup("broker", e))?;
    broker.start_all();
    let cli = Principal::Builtin("cli".into());
    let connections: ServiceRef<dyn ConnectionService> =
        broker.get(&cli, &<dyn ConnectionService>::id()).map_err(|e| CliError::setup("broker", e))?;
    let data: ServiceRef<dyn DataEngine> = broker.get(&cli, &<dyn DataEngine>::id()).map_err(|e| CliError::setup("broker", e))?;
    let graph: ServiceRef<dyn GraphService> = broker.get(&cli, &<dyn GraphService>::id()).map_err(|e| CliError::setup("broker", e))?;

    // State changes go to stderr, so stdout carries only data.
    broker.subscribe("connection.state_changed", |event| {
        if let Some(change) = event.data::<ConnectionStateChanged>() {
            match &change.error {
                Some(error) => eprintln!("{}: {} ({error})", change.source, change.state),
                None => eprintln!("{}: {}", change.source, change.state),
            }
        }
    });
    let refused = Arc::new(Mutex::new(0usize));
    let counter = Arc::clone(&refused);
    broker.subscribe("connection.subscription_failed", move |event| {
        if let Some(failure) = event.data::<SubscriptionFailed>() {
            if failure.retrying {
                eprintln!("{} {}: subscription failed, retrying ({})", failure.source, failure.topic, failure.error);
            } else {
                eprintln!("{} {}: subscription refused ({})", failure.source, failure.topic, failure.error);
                *counter.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            }
        }
    });

    let finished: Finished = Rc::default();
    let results = Rc::clone(&finished);
    broker.subscribe("broker.operation_finished", move |event| {
        if let Some(f) = event.data::<OperationFinished>() {
            let result =
                f.value::<SourceId>().cloned().ok_or_else(|| f.error().cloned().unwrap_or_else(|| ErrorInfo::from(SourceError::NotFound)));
            results.borrow_mut().insert(f.op_id, result);
        }
    });
    let mut file_ops = Vec::new();
    for path in &args.files {
        let op = data.call(|s, caller| s.open_file(caller, path.clone())).map_err(|e| CliError::setup("broker", e))?;
        file_ops.push((op.map_err(|e| CliError::setup(path.display().to_string(), e))?, path.clone()));
    }

    let sources: Vec<SourceId> = targets.iter().map(|t| t.source_id.clone()).collect();
    for target in targets {
        let source = target.source_id.clone();
        if let Err(error) = connections.call(|s, _| s.connect(target)).map_err(|e| CliError::setup("broker", e))? {
            return Err(CliError::setup(source.to_string(), error));
        }
    }

    let mut streams = Vec::new();
    let wake_pending = Arc::new(AtomicBool::new(false));
    let wake_tx = Mutex::new(tx.clone());
    let pending = Arc::clone(&wake_pending);
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        // At most one Wake queued: the main loop drains all streams when it gets it.
        if !pending.swap(true, Ordering::AcqRel) {
            let _ = wake_tx.lock().unwrap_or_else(|e| e.into_inner()).send(AppMsg::Wake);
        }
    });
    let mut topic_panel = None;
    if let Command::Topic { topic, source, .. } = &args.command {
        let chosen = match source {
            None => sources.first().cloned(),
            Some(name) => sources.iter().find(|s| s.as_str() == name || s.as_str() == format!("agent:{name}")).cloned(),
        };
        let chosen = chosen.ok_or_else(|| CliError::UnknownSource(source.clone().unwrap_or_default()))?;
        let mut panel = TopicPanelService::new(data.clone(), Arc::clone(&wake), TopicPanelLimits::default());
        panel.bind(chosen, topic.clone()).map_err(|e| CliError::setup(topic.clone(), e))?;
        topic_panel = Some(Plain::new(panel));
    }
    if let Command::Echo { topic, .. } = &args.command {
        let sources: Vec<SourceId> =
            connections.call(|s, _| s.connections().into_iter().map(|c| c.source_id).collect()).unwrap_or_default();
        for source in sources {
            let request =
                StreamRequest { source, topic: topic.clone(), max_rate_hz: None, capacity: STREAM_CAPACITY, wake: Arc::clone(&wake) };
            let stream = data.call(|s, caller| s.subscribe(caller, request)).map_err(|e| CliError::setup("broker", e))?;
            streams.push(stream.map_err(|e| CliError::setup(topic.clone(), e))?);
        }
    }
    drop(tx);

    let several = args.fakes.len() + args.agents.len() > 1;
    let mut main = MainLoop {
        broker,
        connections,
        data,
        graph,
        rx,
        streams,
        wake_pending,
        printed: 0,
        refused,
        several,
        topic: topic_panel,
        last_row: None,
        frame_changes: 0,
        peak_bytes: 0,
        file_ops,
        finished,
    };
    Ok(main.run(&args.command))
}

fn load_fake(path: &Path) -> Result<(String, FakeAgent, Script), CliError> {
    let context = path.display().to_string();
    let text = fs::read_to_string(path).map_err(|e| CliError::io(context.clone(), &e))?;
    let script = Script::parse(&text).map_err(|e| CliError::setup(context.clone(), e))?;
    let agent = script.build(FakeAgent::new(&script.robot_id)).map_err(|e| CliError::setup(context, e))?;
    Ok((format!("fake:{}", path.display()), agent, script))
}

struct MainLoop {
    broker: Broker,
    connections: ServiceRef<dyn ConnectionService>,
    data: ServiceRef<dyn DataEngine>,
    rx: Receiver<AppMsg>,
    streams: Vec<StreamHandle<Arc<MessageEnvelope>>>,
    wake_pending: Arc<AtomicBool>,
    printed: usize,
    refused: Arc<Mutex<usize>>,
    several: bool,
    graph: ServiceRef<dyn GraphService>,
    /// The Topic Panel of `topic`.
    topic: Option<Plain<TopicPanelService>>,
    /// The number and message of the last row printed by `topic`.
    last_row: Option<(u64, Arc<MessageEnvelope>)>,
    /// `topic`: the most list changes one frame made, the most bytes the panel kept.
    frame_changes: usize,
    peak_bytes: u64,
    /// The files being opened, by operation.
    file_ops: Vec<(OpId, PathBuf)>,
    finished: Finished,
}

impl MainLoop {
    fn run(&mut self, command: &Command) -> ExitCode {
        loop {
            if let Some(code) = self.done(command) {
                return code;
            }
            match self.rx.recv_timeout(FRAME) {
                Ok(AppMsg::Broker(msg)) => self.broker.handle(msg),
                Ok(AppMsg::Connection(msg)) => {
                    let _ = self.connections.call(|s, _| s.handle(msg));
                }
                Ok(AppMsg::Data(msg)) => {
                    let _ = self.data.call(|s, _| s.handle(msg));
                }
                Ok(AppMsg::Wake) => {
                    // Cleared before draining: a stream that fills meanwhile wakes again.
                    self.wake_pending.store(false, Ordering::Release);
                    self.print_messages(command);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return ExitCode::FAILURE,
            }
            let _ = self.data.call(|s, _| s.tick());
            self.print_rows(command);
        }
    }

    /// `topic`: one frame of the Topic Panel, then the rows not printed yet.
    fn print_rows(&mut self, command: &Command) {
        let (Command::Topic { count, .. }, Some(panel)) = (command, &mut self.topic) else { return };
        TopicPanelService::tick(panel);
        self.frame_changes = self.frame_changes.max(panel.take_changes());
        self.peak_bytes = self.peak_bytes.max(panel.service.bytes());
        let panel = &panel.service;
        let last = self.last_row.as_ref().map_or(0, |(number, _)| *number);
        for row in (0..panel.len()).filter_map(|i| panel.row(i)).filter(|r| r.number > last) {
            if count.is_some_and(|n| self.printed >= n) {
                return;
            }
            println!("{}", print::topic_row(row));
            self.printed += 1;
            self.last_row = Some((row.number, Arc::clone(&row.message)));
        }
    }

    fn print_messages(&mut self, command: &Command) {
        let Command::Echo { json, count, .. } = command else { return };
        for stream in &self.streams {
            for message in stream.drain().items {
                if count.is_some_and(|n| self.printed >= n) {
                    return;
                }
                if *json {
                    println!("{}", print::message_json(&message));
                } else {
                    print!("{}", print::message_text(&message, self.several));
                }
                self.printed += 1;
            }
        }
    }

    /// The exit code once the command is complete.
    fn done(&mut self, command: &Command) -> Option<ExitCode> {
        let connections = self.connections.call(|s, _| s.connections()).ok()?;
        if let Some(stuck) = connections.iter().find(|c| c.state.needs_user()) {
            let error = stuck.last_error.as_ref().map(ToString::to_string).unwrap_or_default();
            eprintln!("error: {}: {} ({error}); not retrying", stuck.source_id, stuck.state);
            return Some(ExitCode::FAILURE);
        }
        let all_live = connections.iter().all(|c| c.state == ConnectionState::Live);
        match command {
            Command::Sources if all_live && self.file_ops.iter().all(|(op, _)| self.finished.borrow().contains_key(op)) => {
                let mut failed = false;
                for (op, path) in &self.file_ops {
                    if let Some(Err(error)) = self.finished.borrow().get(op) {
                        eprintln!("error: {}: {error}", path.display());
                        failed = true;
                    }
                }
                for source in self.data.call(|s, _| s.sources()).ok()? {
                    print!("{}", print::source_text(&source));
                }
                Some(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
            }
            Command::Connect if all_live => {
                for c in &connections {
                    if let Some(w) = &c.welcome {
                        println!(
                            "{}: robot {}, ROS {} ({}), Agent {} (protocol {}), access {:?}",
                            c.source_id, w.robot_id, w.ros_distro, w.rmw, w.agent_version, w.protocol_version, w.permissions.access
                        );
                    }
                }
                Some(ExitCode::SUCCESS)
            }
            Command::Graph { tree: Some(view) } if all_live => self.print_graph_tree(*view, connections.len()),
            Command::Graph { tree: None } if all_live => {
                for c in &connections {
                    let graph = self.connections.call(|s, _| s.graph(&c.source_id)).ok().flatten().unwrap_or_default();
                    let robot = c.welcome.as_ref().map(|w| w.robot_id.to_string()).unwrap_or_default();
                    print!("{}", print::graph_text(c.source_id.as_str(), &robot, &graph));
                }
                Some(ExitCode::SUCCESS)
            }
            Command::Echo { count: Some(n), .. } if self.printed >= *n => Some(ExitCode::SUCCESS),
            Command::Topic { count: Some(n), tree, .. } if self.printed >= *n => {
                if *tree {
                    let mut view = Plain::new(ValueTree::new(16));
                    view.service.set_message(self.last_row.as_ref().map(|(_, m)| Arc::clone(&m.value)));
                    view.service.expand_all();
                    ValueTree::tick(&mut view);
                    print!("{}", print::value_tree(&view.service));
                }
                let status = self.topic.as_ref().map(|p| p.service.status().clone()).unwrap_or_default();
                eprintln!(
                    "topic: {} rows printed, {} received, dropped Agent {} Studio {}; at most {} list changes in a frame, {} bytes kept",
                    self.printed, status.received, status.agent_dropped, status.studio_dropped, self.frame_changes, self.peak_bytes
                );
                Some(ExitCode::SUCCESS)
            }
            Command::Topic { .. } => {
                let status = self.topic.as_ref().map(|p| p.service.status().clone()).unwrap_or_default();
                match status.error {
                    // Logged by the `connection.subscription_failed` listener.
                    Some(_) if !status.retrying => Some(ExitCode::FAILURE),
                    _ => None,
                }
            }
            Command::Echo { .. } if *self.refused.lock().unwrap_or_else(|e| e.into_inner()) == self.streams.len() => {
                Some(ExitCode::FAILURE)
            }
            _ => None,
        }
    }

    /// `graph --tree`: the Graph Panel fully expanded, once GraphService has every
    /// connection's Graph.
    fn print_graph_tree(&self, view: GraphView, connections: usize) -> Option<ExitCode> {
        let sources = self.graph.call(|g, _| g.sources()).ok()?;
        if sources.len() < connections || sources.iter().any(|s| s.state != ConnectionState::Live) {
            return None;
        }
        let mut panel = Plain::new(GraphPanelService::new(self.graph.clone()));
        panel.service.set_view(view);
        panel.service.expand_all();
        GraphPanelService::tick(&mut panel);
        print!("{}", print::graph_tree(&panel.service, self.several));
        Some(ExitCode::SUCCESS)
    }
}
