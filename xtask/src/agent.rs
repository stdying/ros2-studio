//! `cargo xtask agent [--container [DISTRO]] [--deps]`: builds and tests the ROS Agent with
//! colcon (task P2-01).
//!
//! - Without `--container` it runs in the current, already sourced ROS environment
//!   (`ROS_DISTRO` set); `--deps` first installs the package dependencies with rosdep
//!   (needs root, e.g. inside a ROS container).
//! - `--container [DISTRO]` (default `jazzy`) runs the same steps in the official image
//!   `ros:<DISTRO>-ros-base`, extended once by the rosdep dependencies of
//!   `agent/package.xml` (the image tag carries a hash of it). The container runs as the
//!   host user with the repository mounted, so nothing root-owned is left behind.
//!
//! Both first make sure the git submodule `third_party/grpc` and the nested submodules the
//! build needs are checked out, then build gRPC (with protobuf, abseil, c-ares, re2; system
//! OpenSSL and zlib) from it as static libraries into `target/agent/<env>/grpc-<key>/`.
//! The key hashes the submodule commit and the build options, so gRPC is rebuilt only when
//! either changes (CI caches that directory). colcon then builds the Agent against it
//! (`-DROS2STUDIO_GRPC_PREFIX`).
//!
//! colcon's build, install and log directories live under `target/agent/<env>/`, so the
//! repository stays clean and native and container builds do not mix.

use std::env;
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

use crate::error::Error;
use crate::util::{capture, fnv1a64, io, root, sh};

const DEFAULT_DISTRO: &str = "jazzy";
const REPO: &str = "/work/ros2-studio";
/// ament skips cppcheck 2.13 (Jazzy) for its speed on large code bases; the Agent is small.
const CPPCHECK_ENV: (&str, &str) = ("AMENT_CPPCHECK_ALLOW_SLOW_VERSIONS", "1");
const GRPC_DIR: &str = "third_party/grpc";
/// Nested submodules of gRPC the build uses: the C++ dependencies, and the repositories
/// whose .proto files gRPC's CMake copies at configure time even when nothing uses them.
/// Not checked out: tests, benchmarks, other languages, BoringSSL and zlib (from the system).
const GRPC_SUBMODULES: &[&str] = &[
    "third_party/abseil-cpp",
    "third_party/protobuf",
    "third_party/cares/cares",
    "third_party/re2",
    "third_party/grpc-proto",
    "third_party/envoy-api",
    "third_party/xds",
    "third_party/googleapis",
    "third_party/cel-spec",
    "third_party/protoc-gen-validate",
];
/// CMake options of the gRPC build: static, C++17, only the C++ code generator.
const GRPC_OPTIONS: &[&str] = &[
    "-DCMAKE_BUILD_TYPE=Release",
    "-DCMAKE_INSTALL_LIBDIR=lib",
    "-DCMAKE_CXX_STANDARD=17",
    "-DCMAKE_POSITION_INDEPENDENT_CODE=ON",
    "-DBUILD_SHARED_LIBS=OFF",
    "-DABSL_PROPAGATE_CXX_STD=ON",
    "-DgRPC_INSTALL=ON",
    "-DgRPC_BUILD_TESTS=OFF",
    "-DgRPC_DOWNLOAD_ARCHIVES=OFF",
    "-DgRPC_SSL_PROVIDER=package",
    "-DgRPC_ZLIB_PROVIDER=package",
    "-DgRPC_BUILD_CSHARP_EXT=OFF",
    "-DgRPC_BUILD_GRPC_CSHARP_PLUGIN=OFF",
    "-DgRPC_BUILD_GRPC_NODE_PLUGIN=OFF",
    "-DgRPC_BUILD_GRPC_OBJECTIVE_C_PLUGIN=OFF",
    "-DgRPC_BUILD_GRPC_PHP_PLUGIN=OFF",
    "-DgRPC_BUILD_GRPC_PYTHON_PLUGIN=OFF",
    "-DgRPC_BUILD_GRPC_RUBY_PLUGIN=OFF",
    "-Dprotobuf_BUILD_TESTS=OFF",
    "-DRE2_BUILD_TESTING=OFF",
    "-DCARES_BUILD_TOOLS=OFF",
];

#[derive(Debug, PartialEq)]
struct Options {
    /// `Some(distro)`: run in the ROS container of that Distribution.
    container: Option<String>,
    /// Install rosdep dependencies first (native mode).
    deps: bool,
}

fn parse(rest: &[String]) -> Result<Options, Error> {
    let mut options = Options { container: None, deps: false };
    let mut it = rest.iter().peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--container" => {
                let distro = it.next_if(|a| !a.starts_with('-')).cloned();
                options.container = Some(distro.unwrap_or_else(|| DEFAULT_DISTRO.to_string()));
            }
            "--deps" => options.deps = true,
            other => return Err(Error::Usage(other.to_string())),
        }
    }
    if options.deps && options.container.is_some() {
        // The container image already carries the dependencies.
        return Err(Error::Usage("--deps".to_string()));
    }
    Ok(options)
}

pub(crate) fn run(rest: &[String]) -> Result<(), Error> {
    let options = parse(rest)?;
    let grpc_key = grpc_sources()?;
    match options.container {
        Some(distro) => container(&distro, &grpc_key),
        None => native(options.deps, &grpc_key),
    }
}

/// Checks out the gRPC submodules the build needs (shallow) and returns the key of the gRPC
/// build: a hash of the submodule commit and GRPC_OPTIONS.
fn grpc_sources() -> Result<String, Error> {
    let root = root();
    let grpc = root.join(GRPC_DIR);
    if !checked_out(&grpc) {
        sh(Command::new("git").current_dir(&root).args(["submodule", "update", "--init", "--depth", "1", GRPC_DIR]))?;
    }
    let missing: Vec<&str> = GRPC_SUBMODULES.iter().copied().filter(|m| !checked_out(&grpc.join(m))).collect();
    if !missing.is_empty() {
        sh(Command::new("git").current_dir(&grpc).args(["submodule", "update", "--init", "--depth", "1"]).args(&missing))?;
    }
    let commit = capture(Command::new("git").current_dir(&grpc).args(["rev-parse", "HEAD"]))?;
    Ok(grpc_key(commit.trim()))
}

/// A submodule is checked out when its directory is not empty.
fn checked_out(dir: &std::path::Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

fn grpc_key(commit: &str) -> String {
    fnv1a64(format!("{commit}\n{}", GRPC_OPTIONS.join("\n")).as_bytes())[..12].to_string()
}

/// The bash script that builds gRPC (when `<base>/grpc-<key>` is missing) and builds and
/// tests the Agent. It runs in the repository root, whose absolute path is `repo`; `base`
/// (relative) holds the build directories.
fn script(repo: &str, base: &str, grpc_key: &str, jobs: usize) -> String {
    let prefix = format!("{repo}/{base}/grpc-{grpc_key}");
    let grpc_build = format!("{base}/grpc-build");
    let mut lines = vec!["set -e".to_string()];
    lines.push(format!("if [ ! -f {prefix}/.complete ]; then"));
    lines.push(format!("  echo 'building gRPC from {GRPC_DIR} into {prefix} (once per commit and options)'"));
    lines.push(format!("  rm -rf {grpc_build} {base}/grpc-*"));
    lines.push(format!("  cmake -S {GRPC_DIR} -B {grpc_build} -DCMAKE_INSTALL_PREFIX={prefix} {}", GRPC_OPTIONS.join(" ")));
    lines.push(format!("  cmake --build {grpc_build} --target install --parallel {jobs}"));
    lines.push(format!("  touch {prefix}/.complete"));
    lines.push(format!("  rm -rf {grpc_build}"));
    lines.push("fi".to_string());

    let colcon = |verb: &str| {
        format!(
            "colcon --log-base {base}/log {verb} --base-paths agent --build-base {base}/build --install-base {base}/install --event-handlers console_cohesion+"
        )
    };
    lines.push(format!("{} --cmake-args -DCMAKE_BUILD_TYPE=RelWithDebInfo -DROS2STUDIO_GRPC_PREFIX={prefix}", colcon("build")));
    lines.push(format!("{} --return-code-on-test-failure", colcon("test")));
    lines.push(format!("colcon test-result --test-result-base {base}/build --verbose"));
    lines.join("\n") + "\n"
}

fn jobs() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

fn native(deps: bool, grpc_key: &str) -> Result<(), Error> {
    let distro = env::var("ROS_DISTRO")
        .ok()
        .filter(|d| !d.is_empty())
        .ok_or(Error::BuildEnv("ROS_DISTRO is not set: source /opt/ros/<distro>/setup.bash, or use --container"))?;
    let root = root();
    if deps {
        sh(Command::new("rosdep").current_dir(&root).args([
            "install",
            "--from-paths",
            "agent",
            "--ignore-src",
            "-y",
            "--rosdistro",
            &distro,
        ]))?;
    }
    let repo = root.display().to_string();
    if repo.contains(|c: char| c.is_whitespace() || "'\"$`\\".contains(c)) {
        return Err(Error::BuildEnv("the repository path must not contain spaces or shell quoting characters"));
    }
    let script = script(&repo, &format!("target/agent/{distro}"), grpc_key, jobs());
    sh(Command::new("bash").args(["-c", &script]).current_dir(&root).env(CPPCHECK_ENV.0, CPPCHECK_ENV.1))
}

/// Dockerfile of the build image: the official ROS image plus the Agent's dependencies.
/// The official image ships a rosdep cache, used when `rosdep update` cannot reach GitHub.
fn dockerfile(distro: &str) -> String {
    format!(
        "FROM ros:{distro}-ros-base\n\
         COPY package.xml /tmp/ros2studio_agent/package.xml\n\
         RUN apt-get update \\\n \
         && (rosdep update --rosdistro {distro} || rosdep update --rosdistro {distro} \\\n \
         || echo 'rosdep update failed: using the rosdep cache of the image') \\\n \
         && rosdep install --from-paths /tmp/ros2studio_agent --ignore-src -y --rosdistro {distro} \\\n \
         && rm -rf /var/lib/apt/lists/* /tmp/ros2studio_agent\n"
    )
}

fn image_tag(distro: &str, dockerfile: &str, package_xml: &str) -> String {
    format!("ros2studio-agent:{distro}-{}", &fnv1a64(format!("{dockerfile}\n{package_xml}").as_bytes())[..12])
}

fn image(distro: &str) -> Result<String, Error> {
    let agent_dir = root().join("agent");
    let package_xml = agent_dir.join("package.xml");
    let text = io(&package_xml, fs::read_to_string(&package_xml))?;
    let dockerfile = dockerfile(distro);
    let tag = image_tag(distro, &dockerfile, &text);
    let exists = Command::new("docker").args(["image", "inspect", &tag]).output().is_ok_and(|o| o.status.success());
    if exists {
        return Ok(tag);
    }
    let command = format!("docker build -t {tag} -f - {}", agent_dir.display());
    println!("$ {command}\n{dockerfile}");
    let mut child = Command::new("docker")
        .args(["build", "-t", &tag, "-f", "-"])
        .arg(&agent_dir)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|source| Error::Spawn { command: command.clone(), source })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(dockerfile.as_bytes()).map_err(|source| Error::Spawn { command: command.clone(), source })?;
    }
    let status = child.wait().map_err(|source| Error::Spawn { command: command.clone(), source })?;
    if !status.success() {
        return Err(Error::Failed { command, status });
    }
    Ok(tag)
}

fn container(distro: &str, grpc_key: &str) -> Result<(), Error> {
    if !cfg!(target_os = "linux") {
        return Err(Error::BuildEnv("the ROS containers are for Linux hosts"));
    }
    let tag = image(distro)?;
    let id = |flag: &str| crate::util::capture(Command::new("id").arg(flag)).map(|s| s.trim().to_string());
    let mut c = Command::new("docker");
    c.args(["run", "--rm", "--init"])
        .args(["-u", &format!("{}:{}", id("-u")?, id("-g")?)])
        .args(["-v", &format!("{}:{REPO}", root().display()), "-w", REPO])
        .args(["-e", "HOME=/tmp", "-e", "ROS_LOG_DIR=/tmp/ros_log"])
        .args(["-e", &format!("{}={}", CPPCHECK_ENV.0, CPPCHECK_ENV.1)])
        .args([
            &tag,
            "bash",
            "-c",
            &format!(
                "source /opt/ros/{distro}/setup.bash\n{}",
                script(REPO, &format!("target/agent/{distro}-container"), grpc_key, jobs())
            ),
        ]);
    sh(&mut c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_the_options() {
        assert_eq!(parse(&[]).unwrap(), Options { container: None, deps: false });
        assert_eq!(parse(&args(&["--deps"])).unwrap(), Options { container: None, deps: true });
        assert_eq!(parse(&args(&["--container"])).unwrap().container.as_deref(), Some("jazzy"));
        assert_eq!(parse(&args(&["--container", "kilted"])).unwrap().container.as_deref(), Some("kilted"));
        assert!(parse(&args(&["--container", "--deps"])).is_err());
        assert!(parse(&args(&["--bogus"])).is_err());
    }

    #[test]
    fn script_builds_grpc_once_then_the_agent() {
        let text = script("/repo", "target/agent/jazzy", "abc", 8);
        assert!(text.contains("if [ ! -f /repo/target/agent/jazzy/grpc-abc/.complete ]; then"));
        assert!(text.contains(
            "cmake -S third_party/grpc -B target/agent/jazzy/grpc-build -DCMAKE_INSTALL_PREFIX=/repo/target/agent/jazzy/grpc-abc"
        ));
        assert!(text.contains("--parallel 8"));
        assert!(text.contains("colcon --log-base target/agent/jazzy/log build --base-paths agent"));
        assert!(text.contains("-DROS2STUDIO_GRPC_PREFIX=/repo/target/agent/jazzy/grpc-abc"));
        assert!(text.contains("--return-code-on-test-failure"));
        assert!(text.contains("colcon test-result --test-result-base target/agent/jazzy/build"));
    }

    #[test]
    fn grpc_key_follows_the_commit() {
        assert_eq!(grpc_key("a").len(), 12);
        assert_ne!(grpc_key("a"), grpc_key("b"));
    }

    #[test]
    fn image_tag_follows_package_xml() {
        let d = dockerfile("jazzy");
        assert!(d.starts_with("FROM ros:jazzy-ros-base\n"));
        let tag = image_tag("jazzy", &d, "<package/>");
        assert!(tag.starts_with("ros2studio-agent:jazzy-"));
        assert_ne!(tag, image_tag("jazzy", &d, "<package></package>"));
    }
}
