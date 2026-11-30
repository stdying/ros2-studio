//! `cargo xtask <command>` (spec §14.4). Skeleton only: commands are implemented in P0-02.

use std::process::ExitCode;

const COMMANDS: [(&str, &str); 9] = [
    ("doctor", "check the toolchain (Rust, wasm32-wasip2, Qt >= 6.12, C++ compiler, ROS)"),
    ("check", "rustfmt + clippy -D warnings + dependency-direction check"),
    ("test", "all tests that need neither Qt nor ROS"),
    ("proto", "generate and check the Agent protocol"),
    ("wit", "generate and check WIT compatibility"),
    ("plugins", "build the example plugins"),
    ("run", "run the desktop app (needs Qt 6.12; QMAKE points to it)"),
    ("agent", "build and test the Agent in a sourced ROS environment"),
    ("dist", "package the desktop app"),
];

fn usage() -> String {
    let mut s = String::from("USAGE:\n    cargo xtask <COMMAND>\n\nCOMMANDS (not implemented yet):\n");
    for (name, help) in COMMANDS {
        s.push_str(&format!("    {name:<8} {help}\n"));
    }
    s
}

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None | Some("help" | "-h" | "--help") => {
            print!("{}", usage());
            ExitCode::SUCCESS
        }
        Some(cmd) => {
            eprintln!("error: `cargo xtask {cmd}` is not implemented yet\n\n{}", usage());
            ExitCode::from(2)
        }
    }
}
