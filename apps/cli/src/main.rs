//! ROS2 Studio CLI (spec §13.5).
//!
//! Skeleton only: the commands are implemented by later tasks (P1-06 onwards) on top of
//! the same Core services as the desktop app, which proves Core does not depend on Qt.

use std::process::ExitCode;

const USAGE: &str = "\
ros2studio-cli — ROS2 Studio command line (skeleton)

USAGE:
    ros2studio-cli <COMMAND>

COMMANDS (not implemented yet):
    connect, graph, echo, param, pub, call, record, query, monitor, plugin
";

fn main() -> ExitCode {
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        None | Some("help" | "-h" | "--help") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("--version" | "-V") => {
            println!("ros2studio-cli {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("error: command `{other}` is not implemented yet\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
