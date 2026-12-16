// No console window on Windows release builds
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod connection_controller;
mod graph_models;
mod list_model;
mod native;
mod panel_models;
mod studio;

use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use cxx_qt_lib::{QGuiApplication, QQmlApplicationEngine, QUrl};
use ros2studio_application::error::{CodedError, ErrorCode};

const USAGE: &str = "\
USAGE:
    ros2studio [--agent <address>]... [--token <token>] [--fake <script.json>]...

    --agent <address>   connect an Agent at start: http://host[:port] (port 50151 when none)
    --token <token>     the token for the --agent connections
    --fake <script>     connect a fake Agent run from a script (see crates/fake-agent)

Other arguments are left to Qt (e.g. -platform, -style).";

/// Connections to make at start.
#[derive(Default)]
struct Args {
    agents: Vec<String>,
    token: Option<String>,
    fakes: Vec<PathBuf>,
}

/// A wrong command line.
#[derive(Debug, PartialEq, Eq)]
enum ArgError {
    /// The option has no value.
    MissingValue(String),
}

impl CodedError for ArgError {
    fn code(&self) -> ErrorCode {
        ErrorCode::InvalidArgument
    }

    fn retryable(&self) -> bool {
        false
    }
}

impl std::error::Error for ArgError {}

impl std::fmt::Display for ArgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArgError::MissingValue(option) => write!(f, "`{option}` needs a value"),
        }
    }
}

/// Our options; anything else is Qt's.
fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Args, ArgError> {
    let mut parsed = Args::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| ArgError::MissingValue(arg.clone()));
        match arg.as_str() {
            "--agent" => parsed.agents.push(value()?),
            "--token" => parsed.token = Some(value()?),
            "--fake" => parsed.fakes.push(PathBuf::from(value()?)),
            _ => {}
        }
    }
    Ok(parsed)
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    // Default to the Fusion style (consistent across platforms, fully customizable);
    // respect QT_QUICK_CONTROLS_STYLE when the user has set it.
    if std::env::var_os("QT_QUICK_CONTROLS_STYLE").is_none() {
        // No threads exist yet (needs an `unsafe` block when migrating to edition 2024).
        std::env::set_var("QT_QUICK_CONTROLS_STYLE", "Fusion");
    }

    let mut app = QGuiApplication::new();

    // The Broker and the services, before any QML object needs them.
    let studio = match studio::Studio::start() {
        Ok(studio) => Rc::new(studio),
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    studio::install(Rc::clone(&studio));

    // Hand-written C++ Components (import Ros2Studio.Native) are registered before loading QML.
    native::register_native_types();

    let mut engine = QQmlApplicationEngine::new();
    if let Some(engine) = engine.as_mut() {
        engine.load(&QUrl::from("qrc:/qt/qml/Ros2Studio/qml/Main.qml"));
    }

    // Connections after QML: the adapters are subscribed to their first events.
    for address in &args.agents {
        if let Err(e) = studio.connect_agent(address, args.token.clone()) {
            eprintln!("error: {e}");
        }
    }
    for script in &args.fakes {
        if let Err(e) = studio.connect_fake(script) {
            eprintln!("error: {e}");
        }
    }
    drop(studio);

    if let Some(app) = app.as_mut() {
        app.exec();
    }

    // The QML objects go first (they hold service references), then the services and the
    // background threads, then the application object they post to.
    drop(engine);
    drop(studio::uninstall());
    native::stop_posting();
    drop(app);
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Result<Args, ArgError> {
        parse_args(line.split_whitespace().map(String::from))
    }

    #[test]
    fn our_options_are_taken_and_qt_options_left() {
        let a = args("--agent http://10.0.0.5 -platform offscreen --fake a.json --token t --fake b.json").unwrap();
        assert_eq!(a.agents, ["http://10.0.0.5"]);
        assert_eq!(a.fakes, [PathBuf::from("a.json"), PathBuf::from("b.json")]);
        assert_eq!(a.token.as_deref(), Some("t"));
        assert_eq!(args("--fake").err().unwrap().to_string(), "`--fake` needs a value");
    }
}
