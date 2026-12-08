//! `cargo xtask check --mobile`: `cargo check` of the Core crates for mobile targets, so a
//! dependency that cannot build there is noticed when it is added (spec §1.4: the Core
//! library MAY be compiled for iOS / Android, compile check only).
//!
//! The Core crates are the workspace minus the apps, the test fake and xtask; new crates
//! are covered automatically. The targets are those the host can build:
//!
//! - Linux: `aarch64-linux-android`, with the C compiler of the Android NDK (wasmtime
//!   compiles C code); the NDK comes from `ANDROID_NDK_HOME`, `ANDROID_NDK_ROOT`,
//!   `ANDROID_NDK_LATEST_HOME`, or the newest `ndk/<version>` of the Android SDK
//!   (`ANDROID_HOME`, `ANDROID_SDK_ROOT`, `~/Android/Sdk`).
//! - macOS: `aarch64-apple-ios`, with Xcode.
//! - Windows: none.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::Error;
use crate::util::{cargo, probe, sh, version_triple};
use crate::DESKTOP_PACKAGE;

pub(crate) const ANDROID: &str = "aarch64-linux-android";
pub(crate) const IOS: &str = "aarch64-apple-ios";
/// Android API level of the NDK compiler (Android 8.0).
const ANDROID_API: u32 = 26;
/// Not part of the Core library: UI apps, the test fake, development tooling.
const NOT_CORE: &[&str] = &[DESKTOP_PACKAGE, "ros2studio_cli", "ros2studio_fake_agent", "xtask"];

/// The mobile targets this host checks.
pub(crate) fn host_targets() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &[IOS]
    } else if cfg!(target_os = "linux") {
        &[ANDROID]
    } else {
        &[]
    }
}

/// Whether the Rust standard library of `target` is installed.
pub(crate) fn target_installed(target: &str) -> bool {
    probe(Path::new("rustc"), &["--print", "sysroot"]).is_some_and(|s| Path::new(&s).join("lib/rustlib").join(target).is_dir())
}

/// Root of the Android NDK, if one is installed.
pub(crate) fn android_ndk() -> Option<PathBuf> {
    for var in ["ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "ANDROID_NDK_LATEST_HOME"] {
        if let Some(dir) = env::var_os(var).map(PathBuf::from).filter(|d| d.is_dir()) {
            return Some(dir);
        }
    }
    let home = env::var_os("HOME").map(|h| PathBuf::from(h).join("Android/Sdk"));
    let sdks = ["ANDROID_HOME", "ANDROID_SDK_ROOT"].iter().filter_map(|v| env::var_os(v).map(PathBuf::from)).chain(home);
    sdks.filter_map(|sdk| newest_version_dir(&sdk.join("ndk"))).next()
}

/// The subdirectory of `dir` with the highest `x.y.z` name.
fn newest_version_dir(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter_map(|p| Some((version_triple(&p.file_name()?.to_string_lossy())?, p)))
        .max_by_key(|(v, _)| *v)
        .map(|(_, p)| p)
}

/// clang and llvm-ar of the NDK for the Android target.
fn ndk_tools(ndk: &Path) -> Result<(PathBuf, PathBuf), Error> {
    let host = if cfg!(target_os = "macos") { "darwin-x86_64" } else { "linux-x86_64" };
    let bin = ndk.join("toolchains/llvm/prebuilt").join(host).join("bin");
    let clang = bin.join(format!("{ANDROID}{ANDROID_API}-clang"));
    let ar = bin.join("llvm-ar");
    if clang.is_file() && ar.is_file() {
        Ok((clang, ar))
    } else {
        Err(Error::MissingTool(format!("the Android NDK at {} has no {}", ndk.display(), clang.display())))
    }
}

/// `cargo check` arguments for the Core crates on `target`.
fn check_args(target: &str) -> Vec<&str> {
    let mut args = vec!["check", "--workspace"];
    for p in NOT_CORE {
        args.extend(["--exclude", p]);
    }
    args.extend(["--target", target]);
    args
}

pub(crate) fn check() -> Result<(), Error> {
    let targets = host_targets();
    if targets.is_empty() {
        println!("no mobile target is checked on this host (Android: Linux, iOS: macOS)");
    }
    for &target in targets {
        if !target_installed(target) {
            return Err(Error::MissingTool(format!("Rust target {target} is not installed: rustup target add {target}")));
        }
        let mut cmd = cargo();
        cmd.args(check_args(target));
        if target == ANDROID {
            let ndk = android_ndk().ok_or_else(|| {
                Error::MissingTool("no Android NDK found: set ANDROID_NDK_HOME (needed for the C code of wasmtime)".to_string())
            })?;
            let (clang, ar) = ndk_tools(&ndk)?;
            cmd.env("CC_aarch64_linux_android", clang).env("AR_aarch64_linux_android", ar);
        }
        sh(&mut cmd)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_every_crate_but_the_non_core_ones() {
        let args = check_args(ANDROID);
        assert_eq!(args[..2], ["check", "--workspace"]);
        for p in NOT_CORE {
            assert!(args.windows(2).any(|w| w == ["--exclude", *p]), "{p} not excluded");
        }
        assert_eq!(args[args.len() - 2..], ["--target", ANDROID]);
    }

    #[test]
    fn picks_the_newest_ndk() {
        let dir = env::temp_dir().join(format!("xtask-ndk-{}", std::process::id()));
        for v in ["25.2.9519653", "27.2.12479018", "26.1.10909125", "not-a-version"] {
            fs::create_dir_all(dir.join(v)).unwrap();
        }
        assert_eq!(newest_version_dir(&dir), Some(dir.join("27.2.12479018")));
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(newest_version_dir(&dir), None);
    }
}
