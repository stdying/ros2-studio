//! Assembly (spec §4.2, §7.2): the Broker, the services and their Port implementations,
//! living on the Qt (UI) thread; tokio and the decode pool run in the background.
//!
//! `main` builds the [`Studio`] before QML is loaded and [`install`]s it for the thread;
//! the adapter QObjects take the service references they need from [`current`]. Background
//! results come back through [`native::post`] and are handled here; the adapters see what
//! changed through Broker events and the service state at their next frame.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ros2studio_agent_client::AgentLink;
use ros2studio_application::broker::{Broker, BrokerError, BrokerMsg, Event, Interface, ServiceRef};
use ros2studio_application::clock::{Clock, SystemClock};
use ros2studio_application::error::{CodedError, ErrorCode};
use ros2studio_application::interfaces::connection::{
    ConnectionError, ConnectionMsg, ConnectionRemoved, ConnectionService, ConnectionTarget, LinkFactory,
};
use ros2studio_application::interfaces::data::{DataEngine, DataMsg};
use ros2studio_application::interfaces::graph::GraphService;
use ros2studio_application::model::{ListenerId, Principal, Secret, SourceId};
use ros2studio_application::pool::ThreadPool;
use ros2studio_application::port::{DataSource, RosLink, SourceError};
use ros2studio_application::services::connection::{self, ConnectionDeps, ConnectionServiceImpl};
use ros2studio_application::services::data::{self, DataDeps, DataEngineImpl, DataLimits, FileDeps};
use ros2studio_application::services::graph::{self, GraphServiceImpl};
use ros2studio_application::task::Poster;
use ros2studio_fake_agent::{FakeAgent, FakeError, Script};
use ros2studio_source_mcap::McapSource;
use ros2studio_source_rosbag2::{is_bag, Rosbag2Source};

use crate::native;

/// Decode pool threads.
const DECODE_THREADS: usize = 2;
/// File pool threads (opening and indexing files).
const FILE_THREADS: usize = 2;
/// tokio worker threads (Agent links, fake Agents' timelines).
const RUNTIME_THREADS: usize = 2;
/// How long quitting waits for background tasks to stop.
const SHUTDOWN: Duration = Duration::from_secs(1);

/// Messages from background work to the UI thread.
enum StudioMsg {
    Broker(BrokerMsg),
    Connection(ConnectionMsg),
    Data(DataMsg),
}

/// A rosbag2 bag or an MCAP file as a data source (the File sources' assembly).
fn open_file(path: &Path, id: SourceId) -> Result<Arc<dyn DataSource>, SourceError> {
    let open_mcap = |path: &Path| Ok(Box::new(McapSource::open(path, id.clone())?) as Box<dyn DataSource>);
    if is_bag(path) {
        Ok(Arc::new(Rosbag2Source::open(path, id.clone(), &open_mcap)?))
    } else {
        Ok(Arc::new(McapSource::open(path, id)?))
    }
}

thread_local! {
    static STUDIO: RefCell<Option<Rc<Studio>>> = const { RefCell::new(None) };
}

/// Makes `studio` the one the adapters of this (the UI) thread use.
pub(crate) fn install(studio: Rc<Studio>) {
    STUDIO.with(|s| *s.borrow_mut() = Some(studio));
}

/// Takes the studio back (quitting): background messages arriving later are dropped.
pub(crate) fn uninstall() -> Option<Rc<Studio>> {
    STUDIO.with(|s| s.borrow_mut().take())
}

/// The installed studio; `None` before `main` installed it or while quitting.
pub(crate) fn current() -> Option<Rc<Studio>> {
    STUDIO.with(|s| s.borrow().clone())
}

/// The Qt `Poster` (spec §7.2): the message is handled on the UI thread by the installed
/// studio.
fn poster<M: Send + 'static>(wrap: fn(M) -> StudioMsg) -> Poster<M> {
    Arc::new(move |m| {
        let msg = wrap(m);
        native::post(move || {
            if let Some(studio) = current() {
                studio.handle(msg);
            }
        });
    })
}

/// Why the studio could not start or a connection could not be added.
#[derive(Debug)]
pub(crate) enum StudioError {
    /// A file, a thread or the runtime: `what` could not be done.
    Io {
        what: String,
        kind: std::io::ErrorKind,
        message: String,
    },
    /// A fake Agent script (`path`) is not usable.
    Script {
        path: String,
        error: FakeError,
    },
    /// ConnectionService refused the connection to `address`.
    Connection {
        address: String,
        error: ConnectionError,
    },
    Broker(BrokerError),
    /// The studio is not running (before start or while quitting).
    NotRunning,
}

impl StudioError {
    fn io(what: impl Into<String>, error: &std::io::Error) -> StudioError {
        StudioError::Io { what: what.into(), kind: error.kind(), message: error.to_string() }
    }
}

impl fmt::Display for StudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StudioError::Io { what, message, .. } => write!(f, "{what}: {message}"),
            StudioError::Script { path, error } => write!(f, "{path}: {error}"),
            StudioError::Connection { address, error } => write!(f, "{address}: {error}"),
            StudioError::Broker(error) => write!(f, "{error}"),
            StudioError::NotRunning => f.write_str("the studio is not running"),
        }
    }
}

impl std::error::Error for StudioError {}

impl CodedError for StudioError {
    fn code(&self) -> ErrorCode {
        match self {
            StudioError::Io { kind, .. } => match kind {
                std::io::ErrorKind::NotFound => ErrorCode::NotFound,
                std::io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
                _ => ErrorCode::Internal,
            },
            StudioError::Script { error, .. } => error.code(),
            StudioError::Connection { error, .. } => error.code(),
            StudioError::Broker(error) => error.code(),
            StudioError::NotRunning => ErrorCode::Unavailable,
        }
    }

    fn retryable(&self) -> bool {
        match self {
            StudioError::Io { .. } | StudioError::NotRunning => true,
            StudioError::Script { error, .. } => error.retryable(),
            StudioError::Connection { error, .. } => error.retryable(),
            StudioError::Broker(error) => error.retryable(),
        }
    }
}

impl From<BrokerError> for StudioError {
    fn from(error: BrokerError) -> StudioError {
        StudioError::Broker(error)
    }
}

/// A fake Agent and the tasks of its script's timeline.
struct Fake {
    source: SourceId,
    agent: FakeAgent,
    timeline: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        for task in &self.timeline {
            task.abort();
        }
    }
}

/// Fake Agents by address (`fake:<script path>`); one per connection, removed with it.
type Fakes = Arc<Mutex<BTreeMap<String, Fake>>>;

pub(crate) struct Studio {
    broker: RefCell<Broker>,
    pub(crate) connections: ServiceRef<dyn ConnectionService>,
    pub(crate) data: ServiceRef<dyn DataEngine>,
    pub(crate) graph: ServiceRef<dyn GraphService>,
    fakes: Fakes,
    /// Taken when the studio is dropped, to shut it down with a bound.
    runtime: Option<tokio::runtime::Runtime>,
}

impl Studio {
    /// Builds the Broker and registers and starts the services. Call on the UI thread
    /// after the `QGuiApplication` exists (background results are posted to it).
    pub(crate) fn start() -> Result<Studio, StudioError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(RUNTIME_THREADS)
            .thread_name("tokio")
            .enable_all()
            .build()
            .map_err(|e| StudioError::io("tokio runtime", &e))?;
        let clock = Arc::new(SystemClock::new());
        let fakes: Fakes = Arc::default();
        let lookup = Arc::clone(&fakes);
        let link_clock: Arc<dyn Clock> = clock.clone();
        let links: LinkFactory =
            Arc::new(move |target: &ConnectionTarget| match lookup.lock().unwrap_or_else(|e| e.into_inner()).get(&target.address) {
                Some(fake) => Ok(Arc::new(fake.agent.clone()) as Arc<dyn RosLink>),
                None => Ok(Arc::new(AgentLink::new(&target.address, Arc::clone(&link_clock))?) as Arc<dyn RosLink>),
            });

        let mut broker = Broker::new(clock.clone(), poster(StudioMsg::Broker));
        let deps = ConnectionDeps {
            runtime: runtime.handle().clone(),
            clock: clock.clone(),
            post: poster(StudioMsg::Connection),
            links,
            client_id: format!("ros2studio/{}", env!("CARGO_PKG_VERSION")),
        };
        broker.register::<dyn ConnectionService>(connection::descriptor(), Box::new(ConnectionServiceImpl::new(deps)))?;
        let decode = ThreadPool::new("decode", DECODE_THREADS).map_err(|e| StudioError::io("decode pool", &e))?;
        let files = FileDeps {
            pool: Arc::new(ThreadPool::new("file", FILE_THREADS).map_err(|e| StudioError::io("file pool", &e))?),
            open: Arc::new(open_file),
            post: poster(StudioMsg::Data),
        };
        let data_deps = DataDeps { clock, decode: Arc::new(decode), limits: DataLimits::default(), files: Some(files) };
        broker.register::<dyn DataEngine>(data::descriptor(), Box::new(DataEngineImpl::new(data_deps)))?;
        broker.register::<dyn GraphService>(graph::descriptor(), Box::new(GraphServiceImpl::new()))?;
        broker.start_all();

        // A removed fake connection takes its Agent and the script's timeline with it.
        let owned = Arc::clone(&fakes);
        broker.subscribe("connection.removed", move |event| {
            if let Some(removed) = event.data::<ConnectionRemoved>() {
                owned.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, fake| fake.source != removed.source);
            }
        });

        let ui = Principal::Builtin("desktop".into());
        let connections = broker.get(&ui, &<dyn ConnectionService>::id())?;
        let data = broker.get(&ui, &<dyn DataEngine>::id())?;
        let graph = broker.get(&ui, &<dyn GraphService>::id())?;
        Ok(Studio { broker: RefCell::new(broker), connections, data, graph, fakes, runtime: Some(runtime) })
    }

    fn handle(&self, msg: StudioMsg) {
        match msg {
            StudioMsg::Broker(msg) => self.broker.borrow_mut().handle(msg),
            StudioMsg::Connection(msg) => {
                let _ = self.connections.call(|s, _| s.handle(msg));
            }
            StudioMsg::Data(msg) => {
                let _ = self.data.call(|s, _| s.handle(msg));
            }
        }
    }

    /// Once per frame (spec §7.2): the Data Engine's upkeep.
    pub(crate) fn tick(&self) {
        let _ = self.data.call(|s, _| s.tick());
    }

    /// Calls `handler` with every event matching `pattern` (on the UI thread, after the
    /// call that emitted it returned). The handler must not call into the studio.
    pub(crate) fn subscribe(&self, pattern: &str, handler: impl FnMut(&Event) + 'static) -> ListenerId {
        self.broker.borrow().subscribe(pattern, handler)
    }

    pub(crate) fn unsubscribe(&self, listener: ListenerId) {
        self.broker.borrow().unsubscribe(listener);
    }

    /// Connects an Agent at `address` (`http://host[:port]`); its source is `agent:<address>`.
    pub(crate) fn connect_agent(&self, address: &str, token: Option<String>) -> Result<SourceId, StudioError> {
        let address = address.trim();
        let source = SourceId::new(format!("agent:{address}"));
        let target = ConnectionTarget { source_id: source.clone(), address: address.to_owned(), token: token.map(Secret::new) };
        self.connections.call(|s, _| s.connect(target))?.map_err(|error| StudioError::Connection { address: address.to_owned(), error })?;
        Ok(source)
    }

    /// Connects a fake Agent run from a script (spec §14.3; `crates/fake-agent`); its
    /// source is `agent:<robot ID>`.
    pub(crate) fn connect_fake(&self, path: &Path) -> Result<SourceId, StudioError> {
        let script_error = |error| StudioError::Script { path: path.display().to_string(), error };
        let text = std::fs::read_to_string(path).map_err(|e| StudioError::io(path.display().to_string(), &e))?;
        let script = Script::parse(&text).map_err(script_error)?;
        let agent = script.build(FakeAgent::new(&script.robot_id)).map_err(script_error)?;
        let runtime = self.runtime.as_ref().ok_or(StudioError::NotRunning)?.handle().clone();
        let source = SourceId::new(format!("agent:{}", script.robot_id));
        let address = format!("fake:{}", path.display());
        // The timeline starts first: a script that cannot run adds no connection.
        let timeline = script.run(&agent, &runtime).map_err(script_error)?;
        let fake = Fake { source: source.clone(), agent, timeline };
        let target = ConnectionTarget { source_id: source.clone(), address: address.clone(), token: script.token.clone().map(Secret::new) };
        let previous = self.fakes.lock().unwrap_or_else(|e| e.into_inner()).insert(address.clone(), fake);
        let connected = self
            .connections
            .call(|s, _| s.connect(target))
            .map_err(StudioError::from)
            .and_then(|r| r.map_err(|error| StudioError::Connection { address: address.clone(), error }));
        if let Err(error) = connected {
            // The connection exists already (with `previous`, if it is a fake) or none was
            // made: put back what was there; the new timeline stops when dropped.
            let mut fakes = self.fakes.lock().unwrap_or_else(|e| e.into_inner());
            match previous {
                Some(previous) => fakes.insert(address, previous),
                None => fakes.remove(&address),
            };
            return Err(error);
        }
        Ok(source)
    }
}

impl Drop for Studio {
    fn drop(&mut self) {
        self.broker.get_mut().stop_all();
        if let Some(runtime) = self.runtime.take() {
            // Background tasks post to the application object: they stop before it goes.
            runtime.shutdown_timeout(SHUTDOWN);
        }
    }
}
