//! `cargo xtask run [--release] [ARGS...]`: builds and runs the desktop app with the Qt that
//! `QMAKE` selects, its libraries on the loader path. ARGS go to the app (`--agent <address>`,
//! `--token <token>`, `--fake <script.json>`, Qt's own options).

use std::env;
use std::ffi::OsString;
use std::path::PathBuf;

use crate::error::Error;
use crate::util::{cargo, sh};
use crate::{qt, DESKTOP_PACKAGE};

/// The variable the dynamic loader searches for Qt's libraries on this OS.
fn loader_variable() -> &'static str {
    if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_FRAMEWORK_PATH"
    } else {
        "LD_LIBRARY_PATH"
    }
}

/// `dir` in front of the current value of `variable`.
fn prepend(variable: &str, dir: PathBuf) -> Result<OsString, Error> {
    let mut dirs = vec![dir];
    dirs.extend(env::var_os(variable).map(|v| env::split_paths(&v).collect::<Vec<_>>()).unwrap_or_default());
    env::join_paths(dirs).map_err(|e| Error::Usage(format!("{variable}: {e}")))
}

pub(crate) fn run(rest: &[String]) -> Result<(), Error> {
    let release = rest.first().is_some_and(|a| a == "--release");
    let app_args = &rest[usize::from(release)..];
    let qt = qt::require()?;
    // Windows finds DLLs next to the executable or on PATH: Qt's DLLs are in its bin.
    let libs = if cfg!(windows) { qt.get("QT_INSTALL_BINS") } else { qt.get("QT_INSTALL_LIBS") };
    let mut command = cargo();
    command.args(["run", "-p", DESKTOP_PACKAGE]);
    if release {
        command.arg("--release");
    }
    command.arg("--").args(app_args).env("QMAKE", &qt.qmake);
    if let Some(libs) = libs {
        let variable = loader_variable();
        command.env(variable, prepend(variable, libs)?);
    }
    sh(&mut command)
}
