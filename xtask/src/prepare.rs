//! `cargo xtask prepare`: builds the native dependencies of the desktop app (task P0-03).
//!
//! Modelled on tdesktop's `Telegram/build/prepare`: Qt is not taken from an installer or
//! the system but built from the official `qt5.git` tag (unpatched) with only the needed
//! submodules, and linked statically. Everything lands in the Libraries directory next to
//! the repository (`ROS2STUDIO_LIBRARIES` overrides it):
//!
//! ```text
//! Libraries/
//!   qt_6.12.0/   qt5.git checkout + build/, removed after install
//!   Qt-6.12.0/   install prefix: bin/qmake, lib/, plugins/, qml/
//! ```
//!
//! Each stage writes a stamp with the description of what it built; a stage whose stamp
//! matches is skipped. `--print-key` prints a hash of the Qt description for CI caches,
//! `--print-prefix` the install prefix. On Linux, builds only run inside the Rocky Linux 8
//! image (`--docker`), like tdesktop; on Windows inside an x64 MSVC developer environment.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::docker;
use crate::error::Error;
use crate::util::{fnv1a64, io, root, sh};

// ------------------------------------------------------------- single version definition

/// Qt built for CI and releases (spec §14.4: Qt 6.12 LTS); the same release as the Qt
/// installed for local development, so both behave alike.
pub(crate) const QT_VERSION: &str = "6.12.0";
const QT_REPO: &str = "https://github.com/qt/qt5.git";
/// Bump when the layout or the procedure changes without a version change (invalidates caches).
const FORMAT: u32 = 1;

/// Minimum macOS: Qt 6.12's own minimum (`QT_SUPPORTED_MIN_MACOS_VERSION`).
const MACOS_MIN: &str = "14.4";

/// What to build on one platform.
struct Recipe {
    /// Platform and, on Linux, the build environment (the image provides libraries Qt
    /// links statically, so a changed image must rebuild Qt).
    platform: String,
    /// `qt5.git` submodules to check out.
    modules: &'static [&'static str],
    /// `configure` arguments after `-prefix <dir>`.
    configure: Vec<String>,
}

/// Arguments shared by every platform; `extra` goes before the `--` CMake section.
fn configure_args(extra: &[&str], cmake: &[&str]) -> Vec<String> {
    let common = [
        "-release",
        "-static",
        "-opensource",
        "-confirm-license",
        "-nomake",
        "examples",
        "-nomake",
        "tests",
        // Qt's bundled copies, so they are linked into the binary.
        "-qt-libpng",
        "-qt-libjpeg",
        "-qt-harfbuzz",
        "-qt-pcre",
        "-no-icu",
        // Studio talks gRPC from Rust; Qt itself needs no OpenSSL.
        "-no-openssl",
    ];
    let mut args: Vec<String> = common.iter().chain(extra).map(|s| s.to_string()).collect();
    args.push("--".into());
    args.extend(cmake.iter().map(|s| s.to_string()));
    args
}

fn linux() -> Recipe {
    let extra = [
        "-qt-zlib",
        // fontconfig needs the system FreeType; both exist on every desktop distribution.
        "-system-freetype",
        "-fontconfig",
        "-dbus-runtime",
        "-no-feature-xcb-sm",
        "-no-feature-eglfs",
    ];
    Recipe {
        platform: format!("linux-x64 rocky8 image {}", docker::dockerfile_hash()),
        modules: &["qtbase", "qtdeclarative", "qtshadertools", "qtsvg", "qtimageformats", "qtwayland"],
        configure: configure_args(&extra, &["-DQT_QPA_PLATFORMS=xcb;wayland", "-DBUILD_WITH_PCH=OFF"]),
    }
}

/// One universal (x86_64 + arm64) build, so the app can be linked for either slice.
fn macos() -> Recipe {
    let target = format!("-DCMAKE_OSX_DEPLOYMENT_TARGET={MACOS_MIN}");
    Recipe {
        platform: "macos-universal".into(),
        modules: &["qtbase", "qtdeclarative", "qtshadertools", "qtsvg", "qtimageformats"],
        configure: configure_args(&["-no-framework"], &["-DCMAKE_OSX_ARCHITECTURES=x86_64;arm64", &target]),
    }
}

/// x64 MSVC with the static runtime (/MT): the app is linked with `+crt-static`.
/// No precompiled headers: MSVC writes a .pch of 100+ MB per target, which fills the
/// disk of a GitHub runner long before the build ends.
fn windows() -> Recipe {
    Recipe {
        platform: "windows-x64 msvc".into(),
        modules: &["qtbase", "qtdeclarative", "qtshadertools", "qtsvg", "qtimageformats"],
        configure: configure_args(&["-static-runtime", "-qt-zlib"], &["-DBUILD_WITH_PCH=OFF"]),
    }
}

fn recipe() -> Recipe {
    if cfg!(target_os = "macos") {
        macos()
    } else if cfg!(windows) {
        windows()
    } else {
        linux()
    }
}

/// Stamp text of the Qt stage: everything that changes the installed Qt.
fn describe(r: &Recipe) -> String {
    format!(
        "format {FORMAT}\nplatform {}\nqt {QT_VERSION} {QT_REPO}\nmodules {}\nconfigure {}\n",
        r.platform,
        r.modules.join(" "),
        r.configure.join(" ")
    )
}

// ------------------------------------------------------------- layout

/// `ROS2STUDIO_LIBRARIES`, else `Libraries/` next to the repository.
pub(crate) fn libraries_dir() -> PathBuf {
    if let Some(dir) = env::var_os("ROS2STUDIO_LIBRARIES") {
        return PathBuf::from(dir);
    }
    let root = root();
    root.parent().unwrap_or(&root).join("Libraries")
}

/// Install prefix of the prepared Qt (its `bin/qmake` is what `QMAKE` should point at).
pub(crate) fn qt_prefix(libs: &Path) -> PathBuf {
    libs.join(format!("Qt-{QT_VERSION}"))
}

const STAMP: &str = ".ros2studio-stamp";

fn stamp_matches(dir: &Path, text: &str) -> bool {
    fs::read_to_string(dir.join(STAMP)).is_ok_and(|s| s == text)
}

fn write_stamp(dir: &Path, text: &str) -> Result<(), Error> {
    let p = dir.join(STAMP);
    io(&p, fs::write(&p, text))
}

fn remove_dir(dir: &Path) -> Result<(), Error> {
    if dir.exists() {
        println!("removing {}", dir.display());
        io(dir, fs::remove_dir_all(dir))?;
    }
    Ok(())
}

/// git with settings for Qt's tree on Windows: no CRLF conversion (keeps sources as
/// released) and long paths (the tree is deep). `-c` is passed on to the git processes it
/// starts (submodules).
fn git() -> Command {
    let mut c = Command::new("git");
    c.args(["-c", "advice.detachedHead=false", "-c", "core.autocrlf=false", "-c", "core.longpaths=true"]);
    c
}

fn git_in(dir: &Path) -> Command {
    let mut c = git();
    c.arg("-C").arg(dir);
    c
}

// ------------------------------------------------------------- command

pub(crate) fn run(rest: &[String]) -> Result<(), Error> {
    let (mut use_docker, mut print_key, mut print_prefix) = (false, false, false);
    for a in rest {
        match a.as_str() {
            "--docker" => use_docker = true,
            "--print-key" => print_key = true,
            "--print-prefix" => print_prefix = true,
            other => return Err(Error::Usage(other.to_string())),
        }
    }
    let recipe = recipe();
    if print_key || print_prefix {
        if print_key {
            println!("{}", fnv1a64(describe(&recipe).as_bytes()));
        }
        if print_prefix {
            println!("{}", qt_prefix(&libraries_dir()).display());
        }
        return Ok(());
    }
    if use_docker {
        return docker::exec(&["cargo", "xtask", "prepare"]);
    }
    check_build_env()?;

    let libs = libraries_dir();
    io(&libs, fs::create_dir_all(&libs))?;
    println!("Libraries: {}", libs.display());
    prepare_qt(&libs, &recipe)?;
    let qmake = qt_prefix(&libs).join("bin").join(if cfg!(windows) { "qmake.exe" } else { "qmake" });
    println!("\nQt {QT_VERSION} ready: QMAKE={}", qmake.display());
    Ok(())
}

/// Refuses to build outside the environment the recipe is meant for.
fn check_build_env() -> Result<(), Error> {
    if cfg!(target_os = "linux") && env::var("ROS2STUDIO_BUILD_ENV").as_deref() != Ok("rocky8") {
        return Err(Error::BuildEnv(
            "on Linux the dependencies are built inside the Rocky Linux 8 image: run `cargo xtask prepare --docker`",
        ));
    }
    if cfg!(windows) && env::var("VSCMD_ARG_TGT_ARCH").as_deref() != Ok("x64") {
        return Err(Error::BuildEnv(
            "on Windows run `cargo xtask prepare` from an x64 MSVC developer environment (x64 Native Tools Command Prompt for VS)",
        ));
    }
    Ok(())
}

/// Stage `qt`: checkout (resumable), configure, build, install.
fn prepare_qt(libs: &Path, r: &Recipe) -> Result<(), Error> {
    let text = describe(r);
    let src = libs.join(format!("qt_{QT_VERSION}"));
    let prefix = qt_prefix(libs);
    if stamp_matches(&prefix, &text) {
        println!("[qt] Qt {QT_VERSION} up to date ({})", prefix.display());
        return Ok(());
    }
    remove_dir(&prefix)?;

    // The checkout is kept until the install succeeds, so an interrupted build resumes
    // instead of starting over.
    let source_text = format!("{QT_VERSION} {}\n", r.modules.join(" "));
    if !stamp_matches(&src, &source_text) {
        remove_dir(&src)?;
        println!("[qt] cloning {QT_REPO} v{QT_VERSION}");
        sh(git().args(["clone", "-q", "--depth=1", "-b", &format!("v{QT_VERSION}"), QT_REPO]).arg(&src))?;
        sh(git_in(&src).args(["submodule", "update", "--init", "--recursive", "--depth=1"]).args(r.modules))?;
        write_stamp(&src, &source_text)?;
    }

    let build = src.join("build");
    io(&build, fs::create_dir_all(&build))?;
    if !build.join("CMakeCache.txt").is_file() {
        println!("[qt] configuring");
        sh(Command::new(src.join(if cfg!(windows) { "configure.bat" } else { "configure" }))
            .current_dir(&build)
            .arg("-prefix")
            .arg(&prefix)
            .args(&r.configure))?;
    }
    println!("[qt] building (this takes a while)");
    sh(Command::new("cmake").current_dir(&build).args(["--build", ".", "--parallel"]))?;
    sh(Command::new("cmake").current_dir(&build).args(["--install", "."]))?;
    write_stamp(&prefix, &text)?;
    remove_dir(&src)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_changes_with_the_recipe() {
        let a = linux();
        let mut b = linux();
        b.configure.push("-debug".into());
        assert_ne!(fnv1a64(describe(&a).as_bytes()), fnv1a64(describe(&b).as_bytes()));
        assert!(describe(&a).contains("qt 6.12.0 "));
    }

    #[test]
    fn every_platform_has_its_own_recipe() {
        let keys: Vec<String> = [linux(), macos(), windows()].iter().map(|r| fnv1a64(describe(r).as_bytes())).collect();
        assert!(keys[0] != keys[1] && keys[1] != keys[2] && keys[0] != keys[2]);
    }

    #[test]
    fn macos_is_universal_with_qts_minimum() {
        let r = macos();
        assert!(r.configure.iter().any(|a| a == "-DCMAKE_OSX_ARCHITECTURES=x86_64;arm64"));
        assert!(r.configure.iter().any(|a| a == "-DCMAKE_OSX_DEPLOYMENT_TARGET=14.4"));
    }

    #[test]
    fn windows_uses_the_static_runtime() {
        assert!(windows().configure.iter().any(|a| a == "-static-runtime"));
    }

    #[test]
    fn windows_builds_without_precompiled_headers() {
        assert!(windows().configure.iter().any(|a| a == "-DBUILD_WITH_PCH=OFF"));
    }

    #[test]
    fn options_go_before_the_cmake_section() {
        let args = configure_args(&["-x"], &["-DY=1"]);
        let sep = args.iter().position(|a| a == "--").expect("--");
        assert!(args.iter().position(|a| a == "-x").expect("-x") < sep);
        assert_eq!(args.last().map(String::as_str), Some("-DY=1"));
    }
}
