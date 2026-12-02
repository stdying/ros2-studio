//! Development and CI tasks (spec §14.4); needs neither Qt nor ROS.
//!
//! ```text
//! cargo xtask doctor            check the toolchain
//! cargo xtask check [--desktop] [--release]
//!                               rustfmt + clippy -D warnings + dependency-direction check
//! cargo xtask test              all tests that need neither Qt nor ROS
//! cargo xtask prepare [--docker] build the static Qt for CI and releases
//! cargo xtask docker [CMD...]   run a command in the Linux build image
//! cargo xtask proto | wit | plugins | run | dist | agent   (placeholders, see `help`)
//! ```

mod deps;
mod docker;
mod error;
mod metadata;
mod prepare;
mod qt;
mod util;

use std::env;
use std::path::Path;
use std::process::ExitCode;

use error::Error;
use metadata::Metadata;
use util::{capture, cargo, probe, sh, version_triple, which};

/// The only package that needs Qt; everything else builds and tests without it.
const DESKTOP_PACKAGE: &str = "ros2studio_desktop";
/// Minimum supported Rust version (spec §14.4; `rust-version` in Cargo.toml).
const MSRV: (u32, u32, u32) = (1, 87, 0);
const WASM_TARGET: &str = "wasm32-wasip2";

const USAGE: &str = "\
USAGE:
    cargo xtask <COMMAND>

COMMANDS:
    doctor            check Rust, wasm32-wasip2, Qt >= 6.12, C++ compiler, packaging tools, ROS
    check [--desktop] [--release]
                      rustfmt --check + clippy -D warnings + dependency-direction check
                      (--desktop also lints the Qt desktop app; needs Qt 6.12;
                      --release lints with the release profile, so a following
                      `cargo build --release` reuses the build-script outputs, e.g. the
                      C++ of cxx-qt, instead of compiling them a second time for debug)
    test              all tests that need neither Qt nor ROS
    prepare [--docker] [--print-key] [--print-prefix]
                      build Qt 6.12.0 from the official sources (static) into
                      ../Libraries; on Linux only inside the build image (--docker),
                      on Windows in an x64 MSVC developer environment, on macOS as a
                      universal x86_64 + arm64 build (macOS 14.4+);
                      --print-key / --print-prefix print the cache key / install prefix
    docker [CMD...]   run CMD (default: bash) in the Linux build image (Rocky Linux 8),
                      e.g. `cargo xtask docker cargo build -p ros2studio_desktop`
    proto             generate and check the Agent protocol        (not implemented yet: P0-04)
    wit               generate and check WIT compatibility        (not implemented yet: P0-04)
    plugins           build the example plugins                    (not implemented yet: P9-04)
    run               run the desktop app                          (not implemented yet: P3-03)
    agent             build and test the Agent with colcon         (not implemented yet: P2-01)
    dist              package the desktop app                      (not implemented yet: P10-05)

ENVIRONMENT:
    QMAKE             qmake of the Qt to use (selects the Qt version)
    ROS2STUDIO_LIBRARIES
                      where `prepare` puts its builds (default: ../Libraries)
    ROS2STUDIO_DOCKER_REGISTRY, ROS2STUDIO_DOCKER_PUSH
                      registry to pull the build image from (e.g. ghcr.io/<owner>);
                      PUSH=1 pushes an image built locally (CI)
";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or_default();
    let result = match args.first().map(String::as_str) {
        None | Some("help" | "-h" | "--help") => {
            print!("{USAGE}");
            Ok(())
        }
        Some("doctor") => no_args(rest).and_then(|()| doctor()),
        Some("check") => check(rest),
        Some("test") => no_args(rest).and_then(|()| test()),
        Some("prepare") => prepare::run(rest),
        Some("docker") => docker::run(rest),
        Some("proto") => Err(Error::NotImplemented { command: "proto", task: "P0-04" }),
        Some("wit") => Err(Error::NotImplemented { command: "wit", task: "P0-04" }),
        Some("plugins") => Err(Error::NotImplemented { command: "plugins", task: "P9-04" }),
        Some("run") => Err(Error::NotImplemented { command: "run", task: "P3-03" }),
        Some("agent") => Err(Error::NotImplemented { command: "agent", task: "P2-01" }),
        Some("dist") => Err(Error::NotImplemented { command: "dist", task: "P10-05" }),
        Some(other) => Err(Error::Usage(other.to_string())),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("\nerror: {e}");
            ExitCode::FAILURE
        }
    }
}

fn no_args(rest: &[String]) -> Result<(), Error> {
    match rest.first() {
        Some(arg) => Err(Error::Usage(arg.clone())),
        None => Ok(()),
    }
}

// ============================================================================ check / test

/// Runs `cargo metadata` and evaluates the dependency-direction rules (spec §4.3 rule 7).
fn check_dependencies() -> Result<(), Error> {
    println!("$ cargo metadata --format-version 1 --all-features  (dependency-direction check)");
    let text = capture(cargo().args(["metadata", "--format-version", "1", "--all-features"]))?;
    let violations = deps::check(&Metadata::parse(&text)?);
    if violations.is_empty() {
        println!("dependency directions OK");
        Ok(())
    } else {
        Err(Error::DependencyRules(violations))
    }
}

fn check(rest: &[String]) -> Result<(), Error> {
    let (mut desktop, mut release) = (false, false);
    for a in rest {
        match a.as_str() {
            "--desktop" => desktop = true,
            "--release" => release = true,
            other => return Err(Error::Usage(other.to_string())),
        }
    }
    check_dependencies()?;
    sh(cargo().args(["fmt", "--all", "--check"]))?;
    sh(cargo().args(clippy_args(&["--workspace", "--exclude", DESKTOP_PACKAGE], release)))?;
    if desktop {
        let qt = qt::require()?;
        sh(cargo().args(clippy_args(&["-p", DESKTOP_PACKAGE], release)).env("QMAKE", &qt.qmake))?;
    }
    Ok(())
}

/// `cargo clippy` over `packages`, all targets, warnings denied.
fn clippy_args<'a>(packages: &[&'a str], release: bool) -> Vec<&'a str> {
    let mut args = vec!["clippy"];
    args.extend_from_slice(packages);
    if release {
        args.push("--release");
    }
    args.extend(["--all-targets", "--", "-D", "warnings"]);
    args
}

fn test() -> Result<(), Error> {
    sh(cargo().args(["test", "--workspace", "--exclude", DESKTOP_PACKAGE]))
}

// ============================================================================ doctor

fn mark(ok: bool) -> &'static str {
    if ok {
        "✔"
    } else {
        "✘"
    }
}

/// Prints the state of every tool; fails only when the Rust toolchain itself is unusable,
/// since Qt, packaging tools and ROS are each needed by only some commands.
fn doctor() -> Result<(), Error> {
    println!("ROS2 Studio {} — environment check\n", env!("CARGO_PKG_VERSION"));
    let mut rust_ok = true;

    let cargo_v = probe(Path::new("cargo"), &["--version"]);
    println!("{} cargo        {}", mark(cargo_v.is_some()), cargo_v.as_deref().unwrap_or("not found"));
    rust_ok &= cargo_v.is_some();

    let rustc_v = probe(Path::new("rustc"), &["--version"]);
    let rustc_ok = rustc_v.as_deref().and_then(version_triple).is_some_and(|v| v >= MSRV);
    let hint = if rustc_ok { String::new() } else { format!("  <- needs {}.{}+", MSRV.0, MSRV.1) };
    println!("{} rustc        {}{hint}", mark(rustc_ok), rustc_v.as_deref().unwrap_or("not found"));
    rust_ok &= rustc_ok;

    let wasm =
        probe(Path::new("rustc"), &["--print", "sysroot"]).is_some_and(|s| Path::new(&s).join("lib/rustlib").join(WASM_TARGET).is_dir());
    let wasm_hint = if wasm { "installed" } else { "missing (rustup target add wasm32-wasip2; needed for example plugins)" };
    println!("{} {WASM_TARGET} {wasm_hint}", mark(wasm));
    rust_ok &= wasm;

    println!("\nDesktop app (cargo xtask run / dist, check --desktop):");
    let qt = qt::find();
    match &qt {
        Ok(qt) => {
            let good = qt.version_tuple() >= qt::MIN_QT;
            let hint = if good { String::new() } else { format!("  <- needs {}.{}+", qt::MIN_QT.0, qt::MIN_QT.1) };
            println!("{} Qt           {} ({}){hint}", mark(good), qt.version, qt.qmake.display());
        }
        Err(e) => println!("✘ Qt           {e}"),
    }
    let cxx = if cfg!(windows) { "cl" } else { "c++" };
    let cc = which(cxx).or_else(|| which("clang++")).or_else(|| which("g++"));
    println!("{} C++          {}", mark(cc.is_some()), cc.map_or_else(|| "no C++ compiler found".to_string(), |p| p.display().to_string()));
    if cfg!(target_os = "windows") || cfg!(target_os = "macos") {
        let name = if cfg!(windows) { "windeployqt" } else { "macdeployqt" };
        let tool = qt.as_ref().ok().and_then(|q| q.tool(&[name, &format!("{name}6")]));
        println!(
            "{} {name:<12} {}",
            mark(tool.is_some()),
            tool.map_or_else(|| "not found (ships with Qt)".to_string(), |p| p.display().to_string())
        );
    } else {
        let ld: Option<std::path::PathBuf> = env::var_os("LINUXDEPLOY").map(Into::into).or_else(|| which("linuxdeploy"));
        match ld {
            Some(p) => println!("✔ linuxdeploy  {}", p.display()),
            None => println!("- linuxdeploy  not found (optional: without it dist produces a tar.gz instead of an AppImage)"),
        }
    }

    println!("\nROS Agent (cargo xtask agent; Studio itself never needs ROS):");
    match env::var("ROS_DISTRO") {
        Ok(d) => println!("✔ ROS_DISTRO   {d}"),
        Err(_) => println!("- ROS_DISTRO   not set (source /opt/ros/<distro>/setup.bash to build the Agent)"),
    }
    for tool in ["ros2", "colcon"] {
        match which(tool) {
            Some(p) => println!("✔ {tool:<12} {}", p.display()),
            None => println!("- {tool:<12} not found"),
        }
    }

    if rust_ok {
        println!("\nRust toolchain OK: cargo xtask check / test need neither Qt nor ROS.");
        Ok(())
    } else {
        Err(Error::ToolchainIncomplete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clippy_release_goes_before_the_lint_options() {
        let args = clippy_args(&["-p", DESKTOP_PACKAGE], true);
        assert_eq!(args, ["clippy", "-p", DESKTOP_PACKAGE, "--release", "--all-targets", "--", "-D", "warnings"]);
        assert!(!clippy_args(&["--workspace"], false).contains(&"--release"));
    }
}
