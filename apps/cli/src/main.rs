//! ROS2 Studio CLI (spec §13.5): the same Core services as the desktop app, without Qt.

mod app;
mod print;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
ros2studio-cli — ROS2 Studio command line

USAGE:
    ros2studio-cli [CONNECTIONS] <COMMAND>

CONNECTIONS (at least one; several connect at once, one data source each):
    --fake <script.json>    a fake Agent run from a script (see crates/fake-agent)
    --agent <address>       an Agent (not available yet: P2-04)
    --token <token>         the token for --agent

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

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let (mut fakes, mut agents, mut token, mut command) = (Vec::new(), Vec::new(), None, None);
    let value = |args: &mut dyn Iterator<Item = String>, flag: &str| args.next().ok_or_else(|| format!("`{flag}` needs a value"));
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fake" => fakes.push(PathBuf::from(value(&mut args, "--fake")?)),
            "--agent" => agents.push(value(&mut args, "--agent")?),
            "--token" => token = Some(value(&mut args, "--token")?),
            "connect" => command = Some(Command::Connect),
            "graph" => command = Some(Command::Graph),
            "echo" => {
                let topic = args.next().filter(|t| !t.starts_with('-')).ok_or("`echo` needs a topic")?;
                let (mut json, mut count) = (false, None);
                while let Some(option) = args.next() {
                    match option.as_str() {
                        "--json" => json = true,
                        "--count" => count = Some(value(&mut args, "--count")?.parse().map_err(|_| "`--count` needs a number")?),
                        other => return Err(format!("unknown option `{other}` for `echo`")),
                    }
                }
                command = Some(Command::Echo { topic, json, count });
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    let command = command.ok_or("no command given")?;
    if fakes.is_empty() && agents.is_empty() {
        return Err("no connection given (`--fake` or `--agent`)".into());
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
    let args = match parse(args) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("error: {error}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match app::run(args) {
        Ok(code) => code,
        Err(app::Fatal(error)) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Result<Args, String> {
        parse(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn arguments() {
        let a = args("--fake a.json --fake b.json echo /scan --json --count 3").unwrap();
        assert_eq!(a.fakes.len(), 2);
        assert!(matches!(a.command, Command::Echo { ref topic, json: true, count: Some(3) } if topic == "/scan"));
        assert!(matches!(args("--agent 10.0.0.5:7600 --token t graph").unwrap().command, Command::Graph));
        assert_eq!(args("connect").err().unwrap(), "no connection given (`--fake` or `--agent`)");
        assert_eq!(args("--fake a.json echo").err().unwrap(), "`echo` needs a topic");
        assert_eq!(args("--fake a.json echo /x --count x").err().unwrap(), "`--count` needs a number");
        assert_eq!(args("--fake a.json").err().unwrap(), "no command given");
    }
}
