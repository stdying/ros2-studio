//! ROS2 Studio CLI (spec §13.5): the same Core services as the desktop app, without Qt.

mod app;
mod error;
mod print;
mod view;

use std::path::PathBuf;
use std::process::ExitCode;

use error::CliError;
use ros2studio_application::services::panels::GraphView;

const USAGE: &str = "\
ros2studio-cli — ROS2 Studio command line

USAGE:
    ros2studio-cli [CONNECTIONS] <COMMAND>

CONNECTIONS (at least one; several connect at once, one data source each):
    --fake <script.json>    a fake Agent run from a script (see crates/fake-agent)
    --agent <address>       an Agent: http://host[:port] (port 50151 when none is given)
    --token <token>         the token for --agent (Agents accept tokens from P7-02 on)

FILES (data sources next to the connections; `sources` needs no connection):
    --file <path>           an MCAP file, or a rosbag2 bag (its directory, metadata.yaml
                            or .db3 file; MCAP or sqlite3 storage)

COMMANDS:
    sources                         print every data source once all are open: connections
                                    with their state, files with their topics, types,
                                    message counts, start and duration (as `ros2 bag info`)
    connect                         connect, print each Agent's Welcome once all are live
    graph [--tree [--view <view>]]  print the nodes and topics of each connection; --tree
                                    prints the Graph Panel instead: every relation, by
                                    `nodes` (default), `topics`, `services` or `actions`
    echo <topic> [--json] [--count <n>]
                                    print decoded messages; reconnects on its own
    topic <topic> [--source <id>] [--count <n>] [--tree]
                                    the Topic Panel: one row per message (number, time,
                                    summary) from one connection (default: the first;
                                    <id> is its source ID, or what follows `agent:` in
                                    it: the robot ID of a --fake, the address of an --agent);
                                    --tree prints the last row's value tree at the end

Connection state changes are printed to stderr. Exit status: 0 done, 1 a connection
needs the user (incompatible version, rejected token) or failed, 2 usage error.
";

pub(crate) enum Command {
    Sources,
    Connect,
    Graph { tree: Option<GraphView> },
    Echo { topic: String, json: bool, count: Option<usize> },
    Topic { topic: String, source: Option<String>, count: Option<usize>, tree: bool },
}

pub(crate) struct Args {
    fakes: Vec<PathBuf>,
    agents: Vec<String>,
    files: Vec<PathBuf>,
    token: Option<String>,
    command: Command,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Args, CliError> {
    // `graph` and `topic` take their options while they come; connection flags may follow.
    let mut args = args.peekable();
    let (mut fakes, mut agents, mut files, mut token, mut command) = (Vec::new(), Vec::new(), Vec::new(), None, None);
    let value = |args: &mut dyn Iterator<Item = String>, flag: &'static str| args.next().ok_or(CliError::MissingValue { flag });
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fake" => fakes.push(PathBuf::from(value(&mut args, "--fake")?)),
            "--agent" => agents.push(value(&mut args, "--agent")?),
            "--token" => token = Some(value(&mut args, "--token")?),
            "--file" => files.push(PathBuf::from(value(&mut args, "--file")?)),
            "sources" => command = Some(Command::Sources),
            "connect" => command = Some(Command::Connect),
            "graph" => {
                let mut tree = None;
                while let Some(option) = args.next_if(|a| a == "--tree" || a == "--view") {
                    match option.as_str() {
                        "--tree" => tree = tree.or(Some(GraphView::Nodes)),
                        "--view" => {
                            let text = value(&mut args, "--view")?;
                            tree = Some(match text.as_str() {
                                "nodes" => GraphView::Nodes,
                                "topics" => GraphView::Topics,
                                "services" => GraphView::Services,
                                "actions" => GraphView::Actions,
                                _ => return Err(CliError::InvalidView { value: text }),
                            });
                        }
                        // Only the options above are taken (`next_if`).
                        _ => {}
                    }
                }
                command = Some(Command::Graph { tree });
            }
            "echo" => {
                let topic = args.next().filter(|t| !t.starts_with('-')).ok_or(CliError::MissingTopic { command: "echo" })?;
                let (mut json, mut count) = (false, None);
                while let Some(option) = args.next() {
                    match option.as_str() {
                        "--json" => json = true,
                        "--count" => {
                            let text = value(&mut args, "--count")?;
                            count = Some(text.parse().map_err(|_| CliError::InvalidCount { value: text })?);
                        }
                        other => return Err(CliError::UnknownOption { command: "echo", option: other.to_owned() }),
                    }
                }
                command = Some(Command::Echo { topic, json, count });
            }
            "topic" => {
                let topic = args.next().filter(|t| !t.starts_with('-')).ok_or(CliError::MissingTopic { command: "topic" })?;
                let (mut source, mut count, mut tree) = (None, None, false);
                while let Some(option) = args.next_if(|a| matches!(a.as_str(), "--source" | "--count" | "--tree")) {
                    match option.as_str() {
                        "--source" => source = Some(value(&mut args, "--source")?),
                        "--count" => {
                            let text = value(&mut args, "--count")?;
                            count = Some(text.parse().map_err(|_| CliError::InvalidCount { value: text })?);
                        }
                        "--tree" => tree = true,
                        // Only the options above are taken (`next_if`).
                        _ => {}
                    }
                }
                command = Some(Command::Topic { topic, source, count, tree });
            }
            other => return Err(CliError::UnknownArgument(other.to_owned())),
        }
    }
    let command = command.ok_or(CliError::NoCommand)?;
    let sources_only = matches!(command, Command::Sources) && !files.is_empty();
    if fakes.is_empty() && agents.is_empty() && !sources_only {
        return Err(CliError::NoConnection);
    }
    Ok(Args { fakes, agents, files, token, command })
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1).peekable();
    match args.peek().map(String::as_str) {
        None | Some("help" | "-h" | "--help") => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some("--version" | "-V") => {
            println!("ros2studio-cli {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    match parse(args).and_then(app::run) {
        Ok(code) => code,
        Err(error) if error.is_usage() => {
            eprintln!("error: {error}\n\n{USAGE}");
            ExitCode::from(2)
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Result<Args, CliError> {
        parse(line.split_whitespace().map(str::to_owned))
    }

    /// The message of a usage error.
    fn usage(line: &str) -> String {
        let error = args(line).err().unwrap();
        assert!(error.is_usage());
        error.to_string()
    }

    #[test]
    fn arguments() {
        let a = args("--fake a.json --fake b.json echo /scan --json --count 3").unwrap();
        assert_eq!(a.fakes.len(), 2);
        assert!(matches!(a.command, Command::Echo { ref topic, json: true, count: Some(3) } if topic == "/scan"));
        assert!(matches!(args("--agent http://10.0.0.5:7600 --token t graph").unwrap().command, Command::Graph { tree: None }));
        assert!(matches!(args("--fake a.json graph --tree").unwrap().command, Command::Graph { tree: Some(GraphView::Nodes) }));
        assert!(matches!(args("--fake a.json graph --view topics").unwrap().command, Command::Graph { tree: Some(GraphView::Topics) }));
        assert_eq!(usage("--fake a.json graph --view edges"), "`--view` is one of nodes, topics, services, actions, not `edges`");
        let topic = args("--fake a.json topic /scan --source r1 --count 5 --tree").unwrap().command;
        assert!(
            matches!(topic, Command::Topic { ref topic, source: Some(ref s), count: Some(5), tree: true } if topic == "/scan" && s == "r1")
        );
        assert_eq!(usage("--fake a.json topic"), "`topic` needs a topic");
        // Connection flags may follow the command.
        let a = args("graph --tree --agent http://10.0.0.5 topic").err().unwrap();
        assert_eq!(a.to_string(), "`topic` needs a topic", "graph took only its own options");
        let a = args("topic /scan --count 2 --fake a.json").unwrap();
        assert_eq!(a.fakes, [PathBuf::from("a.json")]);
        assert_eq!(usage("--fake a.json topic /x --fast"), "unknown argument `--fast`");
        assert_eq!(usage("connect"), "no connection given (`--fake` or `--agent`)");
        assert_eq!(usage("--fake a.json echo"), "`echo` needs a topic");
        assert_eq!(usage("--fake a.json echo /x --count x"), "`--count` needs a number, not `x`");
        assert_eq!(usage("--fake a.json echo /x --fast"), "unknown option `--fast` for `echo`");
        assert_eq!(usage("--fake"), "`--fake` needs a value");
        assert_eq!(usage("--fake a.json"), "no command given");
        let a = args("--file a.mcap --file bag sources").unwrap();
        assert_eq!(a.files, [PathBuf::from("a.mcap"), PathBuf::from("bag")]);
        assert!(matches!(a.command, Command::Sources));
        assert!(args("--fake a.json --file b.mcap sources").is_ok());
        assert_eq!(usage("--file a.mcap echo /x"), "no connection given (`--fake` or `--agent`)", "files play back from P4-02 on");
        assert_eq!(usage("sources"), "no connection given (`--fake` or `--agent`)");
    }
}
