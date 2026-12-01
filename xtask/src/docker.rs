//! `cargo xtask docker [CMD...]`: runs a command in the Linux build image (task P0-03).
//!
//! The image (`xtask/docker/linux.Dockerfile`) is built on first use; its tag carries a
//! hash of the Dockerfile and rust-toolchain.toml, so edits rebuild it. The container runs
//! as the host user with:
//!
//! ```text
//! <repo>                 -> /work/ros2-studio    (working directory)
//! <Libraries>            -> /work/Libraries      (ROS2STUDIO_LIBRARIES; QMAKE points at its Qt)
//! <Libraries>/.cargo-rocky8 -> /work/cargo-home  (CARGO_HOME: registry cache)
//! target/rocky8                                  (CARGO_TARGET_DIR, separate from host builds)
//! ```
//!
//! CI shares the image through a registry: with `ROS2STUDIO_DOCKER_REGISTRY` (e.g.
//! `ghcr.io/<owner>`) a missing image is pulled from there first, and with
//! `ROS2STUDIO_DOCKER_PUSH=1` an image built here is pushed back.

use std::env;
use std::fs;
use std::io::IsTerminal;
use std::path::Path;
use std::process::Command;

use crate::error::Error;
use crate::prepare::{libraries_dir, qt_prefix};
use crate::util::{capture, fnv1a64, io, root, sh};

const DOCKERFILE: &str = "xtask/docker/linux.Dockerfile";
const REPO: &str = "/work/ros2-studio";
const LIBS: &str = "/work/Libraries";

/// `channel = "..."` of rust-toolchain.toml.
fn toolchain_channel(text: &str) -> Option<&str> {
    text.lines().find_map(|l| {
        let v = l.trim().strip_prefix("channel")?.trim_start().strip_prefix('=')?.trim();
        v.strip_prefix('"')?.strip_suffix('"')
    })
}

/// Hash of the Dockerfile alone: identifies the libraries the image provides (Qt's cache
/// key includes it; the toolchain does not matter there). Empty when it cannot be read.
pub(crate) fn dockerfile_hash() -> String {
    let text = fs::read_to_string(root().join(DOCKERFILE)).unwrap_or_default();
    fnv1a64(text.as_bytes())[..12].to_string()
}

/// Name of the build image, building (or pulling) it when it does not exist yet.
fn image() -> Result<String, Error> {
    let root = root();
    let dockerfile = root.join(DOCKERFILE);
    let text = io(&dockerfile, fs::read_to_string(&dockerfile))?;
    let toolchain_file = root.join("rust-toolchain.toml");
    let toolchain_text = io(&toolchain_file, fs::read_to_string(&toolchain_file))?;
    let toolchain = toolchain_channel(&toolchain_text).ok_or(Error::BuildEnv("rust-toolchain.toml has no `channel`"))?;
    let registry = env::var("ROS2STUDIO_DOCKER_REGISTRY").ok().filter(|r| !r.is_empty());
    let tag = image_name(registry.as_deref(), &text, &toolchain_text);

    let docker_ok = |args: &[&str]| Command::new("docker").args(args).output().is_ok_and(|o| o.status.success());
    if docker_ok(&["image", "inspect", &tag]) {
        return Ok(tag);
    }
    if registry.is_some() {
        println!("pulling {tag}");
        if docker_ok(&["pull", &tag]) {
            return Ok(tag);
        }
        println!("{tag} is not in the registry yet, building it");
    }
    sh(Command::new("docker")
        .current_dir(&root)
        .args(["build", "--build-arg", &format!("RUST_TOOLCHAIN={toolchain}"), "-t", &tag, "-f", DOCKERFILE])
        .arg(dockerfile.parent().unwrap_or(&root)))?;
    if registry.is_some() && env::var("ROS2STUDIO_DOCKER_PUSH").as_deref() == Ok("1") {
        sh(Command::new("docker").args(["push", &tag]))?;
    }
    Ok(tag)
}

/// `[<registry>/]ros2studio-build:rocky8-<hash of the Dockerfile and rust-toolchain.toml>`.
fn image_name(registry: Option<&str>, dockerfile: &str, toolchain_file: &str) -> String {
    let tag = format!("ros2studio-build:rocky8-{}", &fnv1a64(format!("{dockerfile}\n{toolchain_file}").as_bytes())[..12]);
    match registry {
        Some(r) => format!("{}/{tag}", r.trim_end_matches('/')),
        None => tag,
    }
}

fn id(flag: &str) -> Result<String, Error> {
    Ok(capture(Command::new("id").arg(flag))?.trim().to_string())
}

fn mount(host: &Path, container: &str) -> String {
    format!("{}:{container}", host.display())
}

/// Runs `cmd` in the build image (an interactive shell when empty).
pub(crate) fn exec(cmd: &[&str]) -> Result<(), Error> {
    if !cfg!(target_os = "linux") {
        return Err(Error::BuildEnv("the Docker build environment is for Linux builds"));
    }
    let tag = image()?;
    let libs = libraries_dir();
    let cargo_home = libs.join(".cargo-rocky8");
    io(&cargo_home, fs::create_dir_all(&cargo_home))?;
    let qmake = qt_prefix(Path::new(LIBS)).join("bin/qmake");

    let mut c = Command::new("docker");
    c.args(["run", "--rm", "--init"]);
    if std::io::stdin().is_terminal() {
        c.arg("-it");
    }
    c.args(["-u", &format!("{}:{}", id("-u")?, id("-g")?)])
        .args(["-v", &mount(&root(), REPO), "-v", &mount(&libs, LIBS), "-v", &mount(&cargo_home, "/work/cargo-home")])
        .args(["-w", REPO])
        .args(["-e", "CARGO_HOME=/work/cargo-home", "-e", &format!("CARGO_TARGET_DIR={REPO}/target/rocky8")])
        .args(["-e", &format!("ROS2STUDIO_LIBRARIES={LIBS}"), "-e", &format!("QMAKE={}", qmake.display())])
        .arg(&tag);
    if cmd.is_empty() {
        c.arg("bash");
    } else {
        c.args(cmd);
    }
    sh(&mut c)
}

pub(crate) fn run(rest: &[String]) -> Result<(), Error> {
    let args: Vec<&str> = rest.iter().map(String::as_str).skip_while(|a| *a == "--").collect();
    exec(&args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_toolchain_channel() {
        assert_eq!(toolchain_channel("[toolchain]\nchannel = \"1.99.1\"\ncomponents = []\n"), Some("1.99.1"));
        assert_eq!(toolchain_channel("[toolchain]\n"), None);
    }

    #[test]
    fn image_name_carries_the_registry_and_a_content_hash() {
        let local = image_name(None, "FROM x", "1.99.1");
        assert!(local.starts_with("ros2studio-build:rocky8-"));
        assert_eq!(image_name(Some("ghcr.io/o/"), "FROM x", "1.99.1"), format!("ghcr.io/o/{local}"));
        assert_ne!(local, image_name(None, "FROM y", "1.99.1"));
        assert_ne!(local, image_name(None, "FROM x", "1.99.2"));
    }
}
