//! ROS2 Studio CLI (spec §13.5): the same Core services as the desktop app, without Qt.

mod app;
mod error;
mod print;

use std::path::PathBuf;
use std::process::ExitCode;

use error::CliError;

const USAGE: &str = "\
ros2studio-cli — ROS2 Studio command line

USAGE:
    ros2studio-cli [CONNECTIONS] <COMMAND>

CONNECTIONS (at least one; several connect at once, one data source each):
    --fake <script.json>    a fake Agent run from a script (see crates/fake-agent)
    --agent <address>       an Agent: http://host[:port] (port 50151 when none is given)
    --token <token>         the token for --agent (Agents accept tokens from P7-02 on)

COMMANDS:
    connect                         connect, print each Agent's Welcome once all are live
    graph                           print the nodes and topics of each connection
    echo <topic> [--json] [--count <n>]
                                    print decoded messages; reconnects on its own

Connection state changes are printed to stderr. Exit status: 0 done, 1 a connection
needs the user (incompatible version, rejected token) or failed, 2 usage error.
";

pub(crate) enum Command {
    Connect,
    Graph,
    Echo { topic: String, json: bool, count: Option<usize> },
}

pub(crate) struct Args {
    fakes: Vec<PathBuf>,
    agents: Vec<String>,
    token: Option<String>,
    command: Command,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, CliError> {
    let (mut fakes, mut agents, mut token, mut command) = (Vec::new(), Vec::new(), None, None);
    let value = |args: &mut dyn Iterator<Item = String>, flag: &'static str| args.next().ok_or(CliError::MissingValue { flag });
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fake" => fakes.push(PathBuf::from(value(&mut args, "--fake")?)),
            "--agent" => agents.push(value(&mut args, "--agent")?),
            "--token" => token = Some(value(&mut args, "--token")?),
            "connect" => command = Some(Command::Connect),
            "graph" => command = Some(Command::Graph),
            "echo" => {
                let topic = args.next().filter(|t| !t.starts_with('-')).ok_or(CliError::MissingTopic)?;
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
            other => return Err(CliError::UnknownArgument(other.to_owned())),
        }
    }
    let command = command.ok_or(CliError::NoCommand)?;
    if fakes.is_empty() && agents.is_empty() {
        return Err(CliError::NoConnection);
    }
    Ok(Args { fakes, agents, token, command })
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
        assert!(matches!(args("--agent http://10.0.0.5:7600 --token t graph").unwrap().command, Command::Graph));
        assert_eq!(usage("connect"), "no connection given (`--fake` or `--agent`)");
        assert_eq!(usage("--fake a.json echo"), "`echo` needs a topic");
        assert_eq!(usage("--fake a.json echo /x --count x"), "`--count` needs a number, not `x`");
        assert_eq!(usage("--fake a.json echo /x --fast"), "unknown option `--fast` for `echo`");
        assert_eq!(usage("--fake"), "`--fake` needs a value");
        assert_eq!(usage("--fake a.json"), "no command given");
    }
}
