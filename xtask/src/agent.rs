//! `cargo xtask agent [--container [DISTRO] [--arch arm64]] [--deps] [--e2e]`: builds and tests the
//! ROS Agent with colcon (task P2-01).
//!
//! - Without `--container` it runs in the current, already sourced ROS environment
//!   (`ROS_DISTRO` set); `--deps` first installs the package dependencies with rosdep
//!   (needs root, e.g. inside a ROS container).
//! - `--container [DISTRO]` (default `jazzy`) runs the same steps in the official image
//!   `ros:<DISTRO>-ros-base`, extended once by the rosdep dependencies of the colcon
//!   packages (`agent/` and `agent/test_msgs`; the image tag carries a hash of their
//!   package.xml files). The container runs as the
//!   host user with the repository mounted, so nothing root-owned is left behind.
//! - `--container [DISTRO] --arch arm64` cross compiles for arm64 on an x86_64 host. The
//!   cross image adds `g++-aarch64-linux-gnu`, `qemu-user` and, as `/sysroot`, the file
//!   system of the arm64 `ros:<DISTRO>-ros-base` (pulled by digest, so the local tag keeps
//!   pointing at the host architecture) plus the arm64 OpenSSL and zlib packages. gRPC is
//!   built twice: for the host (code generators) and for arm64 (libraries). colcon builds
//!   with `agent/cmake/aarch64-linux-gnu.cmake`; the test executables run under
//!   `qemu-aarch64`, except those needing DDS discovery between participants, which
//!   qemu-user cannot do (the ament linters run in the native build only). The result is in
//!   `target/agent/<DISTRO>-arm64-cross/install`.
//!
//! - `--e2e` (native or container) builds the CLI on the host and the Agent, then runs
//!   `agent/tools/e2e.sh` instead of the colcon tests: Agent + ROS publishers + CLI (task
//!   P2-04). The container runs the host-built CLI, so host and image must share the glibc
//!   generation (CI: ubuntu-24.04 runners and the Jazzy image, both Ubuntu 24.04).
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

/// Target architectures of `--arch` (cross compilation from x86_64).
const ARCHES: &[&str] = &["arm64"];
const TOOLCHAIN_FILE: &str = "agent/cmake/aarch64-linux-gnu.cmake";
/// Extra options of the arm64 gRPC build: libraries only, no systemd probing.
const CROSS_GRPC_OPTIONS: &[&str] = &["-DgRPC_BUILD_CODEGEN=OFF", "-Dprotobuf_BUILD_PROTOC_BINARIES=OFF", "-DgRPC_USE_SYSTEMD=OFF"];
/// arm64 packages unpacked into the sysroot on top of ros-base (headers and libraries).
const SYSROOT_PACKAGES: &[&str] = &["libssl-dev", "libssl3t64", "zlib1g-dev", "zlib1g"];

/// The colcon packages: the Agent and the message types only its tests use. rosdep and colcon
/// do not look for packages inside a package, so each is named.
const PACKAGES: &[(&str, &str)] = &[("agent", "ros2studio_agent"), ("agent/test_msgs", "ros2studio_agent_test_msgs")];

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
    /// Cross compile for this architecture (container mode).
    arch: Option<String>,
    /// The Agent + CLI end-to-end test instead of the colcon tests.
    e2e: bool,
}

fn parse(rest: &[String]) -> Result<Options, Error> {
    let mut options = Options { container: None, deps: false, arch: None, e2e: false };
    let mut it = rest.iter().peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--container" => {
                let distro = it.next_if(|a| !a.starts_with('-')).cloned();
                options.container = Some(distro.unwrap_or_else(|| DEFAULT_DISTRO.to_string()));
            }
            "--deps" => options.deps = true,
            "--e2e" => options.e2e = true,
            "--arch" => match it.next() {
                Some(a) if ARCHES.contains(&a.as_str()) => options.arch = Some(a.clone()),
                Some(a) => return Err(Error::Usage(a.clone())),
                None => return Err(Error::Usage("--arch needs one of: arm64".to_string())),
            },
            other => return Err(Error::Usage(other.to_string())),
        }
    }
    if options.deps && options.container.is_some() {
        // The container image already carries the dependencies.
        return Err(Error::Usage("--deps".to_string()));
    }
    if options.e2e && options.arch.is_some() {
        // The CLI is built for the host; qemu-user cannot run DDS discovery anyway.
        return Err(Error::Usage("--e2e (not with --arch)".to_string()));
    }
    if options.arch.is_some() && options.container.is_none() {
        // Cross compilation needs the sysroot of the cross image.
        return Err(Error::Usage("--arch (needs --container)".to_string()));
    }
    Ok(options)
}

pub(crate) fn run(rest: &[String]) -> Result<(), Error> {
    let options = parse(rest)?;
    let commit = grpc_sources()?;
    let then = if options.e2e { Then::E2e { cli: build_cli()? } } else { Then::Test };
    match (options.container, options.arch) {
        (Some(distro), Some(_arm64)) => cross(&distro, &commit),
        (Some(distro), None) => container(&distro, &grpc_key(&commit, ""), &then),
        (None, _) => native(options.deps, &grpc_key(&commit, ""), &then),
    }
}

/// What follows the colcon build.
enum Then {
    /// The Agent's unit tests and linters.
    Test,
    /// `agent/tools/e2e.sh` with this CLI (a path relative to the repository).
    E2e { cli: String },
}

/// Builds the CLI for the end-to-end test; returns its path relative to the repository root,
/// which the container mounts.
fn build_cli() -> Result<String, Error> {
    // Cargo reports where the executable went (target dir and triple as configured).
    let out = capture(crate::util::cargo().args([
        "build",
        "--locked",
        "-p",
        "ros2studio_cli",
        "--bin",
        "ros2studio-cli",
        "--message-format=json-render-diagnostics",
    ]))?;
    let cli = cli_executable(&out).ok_or(Error::BuildEnv("cargo did not report the ros2studio-cli executable"))?;
    let cli = fs::canonicalize(&cli).unwrap_or(cli);
    let root = fs::canonicalize(root()).unwrap_or_else(|_| root());
    let relative = cli
        .strip_prefix(&root)
        .map_err(|_| Error::BuildEnv("--e2e needs the cargo target directory inside the repository (the container mounts only it)"))?;
    Ok(relative.display().to_string())
}

/// The `executable` of the `ros2studio-cli` artifact in cargo's JSON messages.
fn cli_executable(messages: &str) -> Option<std::path::PathBuf> {
    messages.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok()).find_map(|m| {
        (m["reason"] == "compiler-artifact" && m["target"]["name"] == "ros2studio-cli")
            .then(|| m["executable"].as_str().map(std::path::PathBuf::from))
            .flatten()
    })
}

/// Checks out the gRPC submodules the build needs (shallow) and returns the gRPC commit.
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
    Ok(commit.trim().to_string())
}

/// A submodule is checked out when its directory is not empty.
fn checked_out(dir: &std::path::Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

/// Key of a gRPC build: hash of the commit, GRPC_OPTIONS and `extra` (whatever else
/// shapes the build, e.g. the cross options and toolchain file).
fn grpc_key(commit: &str, extra: &str) -> String {
    fnv1a64(format!("{commit}\n{}{extra}", GRPC_OPTIONS.join("\n")).as_bytes())[..12].to_string()
}

/// Script lines that build gRPC into `prefix` unless it is complete. `base` (relative)
/// holds the temporary build directory; older `grpc-*` builds there are removed.
fn grpc_lines(prefix: &str, base: &str, extra_options: &str, jobs: usize) -> Vec<String> {
    let grpc_build = format!("{base}/grpc-build");
    vec![
        format!("if [ ! -f {prefix}/.complete ]; then"),
        format!("  echo 'building gRPC from {GRPC_DIR} into {prefix} (once per commit and options)'"),
        format!("  rm -rf {grpc_build} {base}/grpc-*"),
        format!("  cmake -S {GRPC_DIR} -B {grpc_build} -DCMAKE_INSTALL_PREFIX={prefix} {}{extra_options}", GRPC_OPTIONS.join(" ")),
        format!("  cmake --build {grpc_build} --target install --parallel {jobs}"),
        format!("  touch {prefix}/.complete"),
        format!("  rm -rf {grpc_build}"),
        "fi".to_string(),
    ]
}

fn colcon(base: &str, verb: &str) -> String {
    let paths: Vec<&str> = PACKAGES.iter().map(|(path, _)| *path).collect();
    format!(
        "colcon --log-base {base}/log {verb} --base-paths {} --build-base {base}/build --install-base {base}/install --event-handlers console_cohesion+",
        paths.join(" ")
    )
}

/// The bash script that builds gRPC (when `<base>/grpc-<key>` is missing) and builds and
/// tests the Agent. It runs in the repository root, whose absolute path is `repo`; `base`
/// (relative) holds the build directories.
fn script(repo: &str, base: &str, grpc_key: &str, jobs: usize, then: &Then) -> String {
    let prefix = format!("{repo}/{base}/grpc-{grpc_key}");
    let mut lines = vec!["set -e".to_string()];
    lines.extend(grpc_lines(&prefix, base, "", jobs));
    lines.push(format!("{} --cmake-args -DCMAKE_BUILD_TYPE=RelWithDebInfo -DROS2STUDIO_GRPC_PREFIX={prefix}", colcon(base, "build")));
    match then {
        Then::Test => {
            lines.push(format!("{} --return-code-on-test-failure", colcon(base, "test")));
            lines.push(format!("colcon test-result --test-result-base {base}/build --verbose"));
        }
        Then::E2e { cli } => lines.push(format!("agent/tools/e2e.sh {cli} {base}/install")),
    }
    lines.join("\n") + "\n"
}

/// Tests left out under qemu: DDS discovery between participants (peers in their own
/// contexts) does not work in qemu-user. The native arm64 build runs them.
const QEMU_GTEST_FILTER: &str = "-*WithPeers.*";

/// The cross script (in the cross image, `ROS2STUDIO_SYSROOT` set): host gRPC for the code
/// generators (shared with the native container build), arm64 gRPC, the Agent, then the
/// test executables under qemu.
fn cross_script(repo: &str, distro: &str, host_key: &str, target_key: &str, jobs: usize) -> String {
    let host_base = format!("target/agent/{distro}-container");
    let base = format!("target/agent/{distro}-arm64-cross");
    let host_prefix = format!("{repo}/{host_base}/grpc-{host_key}");
    let prefix = format!("{repo}/{base}/grpc-{target_key}");
    let toolchain = format!("{repo}/{TOOLCHAIN_FILE}");
    let mut lines = vec!["set -e".to_string()];
    lines.extend(grpc_lines(&host_prefix, &host_base, "", jobs));
    // gRPC looks up protoc and grpc_cpp_plugin in PATH when cross compiling.
    let cross_options = format!(" -DCMAKE_TOOLCHAIN_FILE={toolchain} {}", CROSS_GRPC_OPTIONS.join(" "));
    lines.push(format!("export PATH={host_prefix}/bin:$PATH"));
    lines.extend(grpc_lines(&prefix, &base, &cross_options, jobs));
    lines.push(format!(
        "{} --cmake-args -DCMAKE_BUILD_TYPE=RelWithDebInfo -DCMAKE_TOOLCHAIN_FILE={toolchain} -DROS2STUDIO_GRPC_PREFIX={prefix} -DROS2STUDIO_GRPC_HOST_PREFIX={host_prefix}",
        colcon(&base, "build")
    ));
    // ctest cannot start arm64 executables; run the gtest binaries under qemu directly.
    // qemu resolves absolute paths (/opt/ros/..., the dynamic loader) in the sysroot first.
    // The install space provides the test message package (ament index, libraries).
    lines.push(format!("source {base}/install/local_setup.bash"));
    lines.push("status=0".to_string());
    lines.push(format!("for t in {base}/build/ros2studio_agent/test_*; do"));
    lines.push("  [ -x \"$t\" ] && [ -f \"$t\" ] || continue".to_string());
    lines.push("  echo \"== $t (qemu-aarch64)\"".to_string());
    lines.push(format!("  qemu-aarch64 -L \"$ROS2STUDIO_SYSROOT\" \"$t\" --gtest_filter='{QEMU_GTEST_FILTER}' || status=1"));
    lines.push("done".to_string());
    lines.push("exit $status".to_string());
    lines.join("\n") + "\n"
}

fn jobs() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

fn native(deps: bool, grpc_key: &str, then: &Then) -> Result<(), Error> {
    let distro = env::var("ROS_DISTRO")
        .ok()
        .filter(|d| !d.is_empty())
        .ok_or(Error::BuildEnv("ROS_DISTRO is not set: source /opt/ros/<distro>/setup.bash, or use --container"))?;
    let root = root();
    if deps {
        let mut rosdep = Command::new("rosdep");
        rosdep.current_dir(&root).args(["install", "--from-paths"]);
        rosdep.args(PACKAGES.iter().map(|(path, _)| *path));
        sh(rosdep.args(["--ignore-src", "-y", "--rosdistro", &distro]))?;
    }
    let repo = root.display().to_string();
    if repo.contains(|c: char| c.is_whitespace() || "'\"$`\\".contains(c)) {
        return Err(Error::BuildEnv("the repository path must not contain spaces or shell quoting characters"));
    }
    let script = script(&repo, &format!("target/agent/{distro}"), grpc_key, jobs(), then);
    sh(Command::new("bash").args(["-c", &script]).current_dir(&root).env(CPPCHECK_ENV.0, CPPCHECK_ENV.1))
}

/// Dockerfile of the build image: the official ROS image plus the dependencies of the
/// packages. Its context is `agent/`. The official image ships a rosdep cache, used when
/// `rosdep update` cannot reach GitHub.
fn dockerfile(distro: &str) -> Result<String, Error> {
    let mut copies = String::new();
    for (path, name) in PACKAGES {
        // The build context is agent/: every package must be inside it. Dockerfile paths use
        // `/` on every host (Path would write `\` on Windows).
        let rest = path
            .strip_prefix("agent")
            .filter(|rest| rest.is_empty() || rest.starts_with('/'))
            .ok_or(Error::BuildEnv("a colcon package of xtask/src/agent.rs PACKAGES is outside agent/"))?;
        let source = format!("{}/package.xml", rest.trim_start_matches('/'));
        copies.push_str(&format!("COPY {} /tmp/src/{name}/package.xml\n", source.trim_start_matches('/')));
    }
    Ok(format!(
        "FROM ros:{distro}-ros-base\n\
         {copies}\
         RUN apt-get update \\\n \
         && (rosdep update --rosdistro {distro} || rosdep update --rosdistro {distro} \\\n \
         || echo 'rosdep update failed: using the rosdep cache of the image') \\\n \
         && rosdep install --from-paths /tmp/src --ignore-src -y --rosdistro {distro} \\\n \
         && rm -rf /var/lib/apt/lists/* /tmp/src\n"
    ))
}

fn image_tag(distro: &str, dockerfile: &str, package_xmls: &str) -> String {
    format!("ros2studio-agent:{distro}-{}", &fnv1a64(format!("{dockerfile}\n{package_xmls}").as_bytes())[..12])
}

fn image(distro: &str) -> Result<String, Error> {
    let agent_dir = root().join("agent");
    let mut text = String::new();
    for (path, _) in PACKAGES {
        let package_xml = root().join(path).join("package.xml");
        let content = io(&package_xml, fs::read_to_string(&package_xml))?;
        // Path and length first: moving text from one file to the next changes the tag.
        text.push_str(&format!("{path} {}\n{content}", content.len()));
    }
    let dockerfile = dockerfile(distro)?;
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

fn container(distro: &str, grpc_key: &str, then: &Then) -> Result<(), Error> {
    if !cfg!(target_os = "linux") {
        return Err(Error::BuildEnv("the ROS containers are for Linux hosts"));
    }
    let tag = image(distro)?;
    let mut c = Command::new("docker");
    c.args(["run", "--rm", "--init"])
        .args(["-u", &host_user()?])
        .args(["-v", &format!("{}:{REPO}", root().display()), "-w", REPO])
        .args(["-e", "HOME=/tmp", "-e", "ROS_LOG_DIR=/tmp/ros_log"])
        .args(["-e", &format!("{}={}", CPPCHECK_ENV.0, CPPCHECK_ENV.1)])
        .args([
            &tag,
            "bash",
            "-c",
            &format!(
                "source /opt/ros/{distro}/setup.bash\n{}",
                script(REPO, &format!("target/agent/{distro}-container"), grpc_key, jobs(), then)
            ),
        ]);
    sh(&mut c)
}

/// Digest of the arm64 variant of `ros:<distro>-ros-base`.
fn arm64_digest(distro: &str) -> Result<String, Error> {
    let image = format!("ros:{distro}-ros-base");
    let text = capture(Command::new("docker").args(["manifest", "inspect", &image]))?;
    let json: serde_json::Value = serde_json::from_str(&text)?;
    json["manifests"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|m| m["platform"]["architecture"] == "arm64" && m["platform"]["os"] == "linux")
        .and_then(|m| m["digest"].as_str())
        .map(str::to_string)
        .ok_or_else(|| Error::MissingTool(format!("{image} has no linux/arm64 image")))
}

/// Dockerfile of the cross image: the build image plus the cross compiler, qemu and the
/// sysroot (`sysroot.tar` in the build context).
fn cross_dockerfile(base_tag: &str) -> String {
    format!(
        "FROM {base_tag}\n\
         ADD sysroot.tar /sysroot/\n\
         RUN sed -i 's/^Types: deb$/Types: deb\\nArchitectures: amd64/' /etc/apt/sources.list.d/ubuntu.sources \\\n \
         && . /etc/os-release \\\n \
         && printf 'Types: deb\\nURIs: http://ports.ubuntu.com/ubuntu-ports\\nSuites: %s %s-updates %s-security\\nComponents: main universe\\nArchitectures: arm64\\nSigned-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\\n' \
         $VERSION_CODENAME $VERSION_CODENAME $VERSION_CODENAME > /etc/apt/sources.list.d/ubuntu-ports.sources \\\n \
         && dpkg --add-architecture arm64 && apt-get update \\\n \
         && apt-get install -y --no-install-recommends g++-aarch64-linux-gnu qemu-user \\\n \
         && mkdir /tmp/debs && cd /tmp/debs && apt-get download {} \\\n \
         && for d in *.deb; do dpkg -x \"$d\" /sysroot; done \\\n \
         && rm -rf /tmp/debs /var/lib/apt/lists/*\n",
        SYSROOT_PACKAGES.iter().map(|p| format!("{p}:arm64")).collect::<Vec<_>>().join(" ")
    )
}

/// The cross image, built when missing. Its tag hashes the build image, the arm64 digest
/// and the Dockerfile.
fn cross_image(distro: &str) -> Result<String, Error> {
    let base_tag = image(distro)?;
    let digest = arm64_digest(distro)?;
    let dockerfile = cross_dockerfile(&base_tag);
    let tag = format!("ros2studio-agent-cross:{distro}-arm64-{}", &fnv1a64(format!("{base_tag}\n{digest}\n{dockerfile}").as_bytes())[..12]);
    let docker_ok = |args: &[&str]| Command::new("docker").args(args).output().is_ok_and(|o| o.status.success());
    if docker_ok(&["image", "inspect", &tag]) {
        return Ok(tag);
    }
    // By digest: pulling the tag with --platform would retag the host image.
    let source = format!("ros@{digest}");
    if !docker_ok(&["image", "inspect", &source]) {
        let pulled = (0..3).any(|_| sh(Command::new("docker").args(["pull", &source])).is_ok());
        if !pulled {
            return Err(Error::MissingTool(format!("cannot pull {source} (arm64 ros:{distro}-ros-base)")));
        }
    }
    let context = root().join("target/agent/cross-context");
    if context.exists() {
        io(&context, fs::remove_dir_all(&context))?;
    }
    io(&context, fs::create_dir_all(&context))?;
    let created = capture(Command::new("docker").args(["create", "--platform", "linux/arm64", &source, "/bin/true"]))?;
    let id = created.trim().to_string();
    let exported = sh(Command::new("docker").args(["export", &id, "-o"]).arg(context.join("sysroot.tar")));
    let _ = Command::new("docker").args(["rm", &id]).output();
    exported?;
    io(&context.join("Dockerfile"), fs::write(context.join("Dockerfile"), &dockerfile))?;
    println!("{dockerfile}");
    let built = sh(Command::new("docker").args(["build", "-t", &tag]).arg(&context));
    io(&context, fs::remove_dir_all(&context))?;
    built?;
    Ok(tag)
}

fn cross(distro: &str, commit: &str) -> Result<(), Error> {
    if !(cfg!(target_os = "linux") && cfg!(target_arch = "x86_64")) {
        return Err(Error::BuildEnv("cross compilation runs on x86_64 Linux hosts"));
    }
    let toolchain_path = root().join(TOOLCHAIN_FILE);
    let toolchain = io(&toolchain_path, fs::read_to_string(&toolchain_path))?;
    let target_key = grpc_key(commit, &format!("\narm64\n{}\n{toolchain}", CROSS_GRPC_OPTIONS.join("\n")));
    let tag = cross_image(distro)?;
    let script = cross_script(REPO, distro, &grpc_key(commit, ""), &target_key, jobs());
    let mut c = Command::new("docker");
    c.args(["run", "--rm", "--init"])
        .args(["-u", &host_user()?])
        .args(["-v", &format!("{}:{REPO}", root().display()), "-w", REPO])
        .args(["-e", "HOME=/tmp", "-e", "ROS_LOG_DIR=/tmp/ros_log", "-e", "ROS2STUDIO_SYSROOT=/sysroot"])
        .args([&tag, "bash", "-c", &format!("source /opt/ros/{distro}/setup.bash\n{script}")]);
    sh(&mut c)
}

fn host_user() -> Result<String, Error> {
    let id = |flag: &str| capture(Command::new("id").arg(flag)).map(|s| s.trim().to_string());
    Ok(format!("{}:{}", id("-u")?, id("-g")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_the_options() {
        assert_eq!(parse(&[]).unwrap(), Options { container: None, deps: false, arch: None, e2e: false });
        assert_eq!(parse(&args(&["--deps"])).unwrap(), Options { container: None, deps: true, arch: None, e2e: false });
        assert!(parse(&args(&["--container", "--e2e"])).unwrap().e2e);
        assert!(parse(&args(&["--container", "--e2e", "--arch", "arm64"])).is_err());
        assert_eq!(parse(&args(&["--container", "--arch", "arm64"])).unwrap().arch.as_deref(), Some("arm64"));
        assert!(parse(&args(&["--arch", "arm64"])).is_err());
        assert!(parse(&args(&["--container", "--arch", "riscv64"])).is_err());
        assert_eq!(parse(&args(&["--container"])).unwrap().container.as_deref(), Some("jazzy"));
        assert_eq!(parse(&args(&["--container", "kilted"])).unwrap().container.as_deref(), Some("kilted"));
        assert!(parse(&args(&["--container", "--deps"])).is_err());
        assert!(parse(&args(&["--bogus"])).is_err());
    }

    #[test]
    fn script_builds_grpc_once_then_the_agent() {
        let text = script("/repo", "target/agent/jazzy", "abc", 8, &Then::Test);
        assert!(text.contains("if [ ! -f /repo/target/agent/jazzy/grpc-abc/.complete ]; then"));
        assert!(text.contains(
            "cmake -S third_party/grpc -B target/agent/jazzy/grpc-build -DCMAKE_INSTALL_PREFIX=/repo/target/agent/jazzy/grpc-abc"
        ));
        assert!(text.contains("--parallel 8"));
        assert!(text.contains("colcon --log-base target/agent/jazzy/log build --base-paths agent agent/test_msgs --build-base"));
        assert!(text.contains("-DROS2STUDIO_GRPC_PREFIX=/repo/target/agent/jazzy/grpc-abc"));
        assert!(text.contains("--return-code-on-test-failure"));
        assert!(text.contains("colcon test-result --test-result-base target/agent/jazzy/build"));
        let e2e = script("/repo", "target/agent/jazzy", "abc", 8, &Then::E2e { cli: "target/debug/ros2studio-cli".into() });
        assert!(!e2e.contains("colcon test"));
        assert!(e2e.ends_with("\nagent/tools/e2e.sh target/debug/ros2studio-cli target/agent/jazzy/install\n"));
    }

    #[test]
    fn the_cli_path_comes_from_cargo() {
        let messages = concat!(
            r#"{"reason":"compiler-artifact","target":{"name":"ros2studio_domain"},"executable":null}"#,
            "\n",
            r#"{"reason":"compiler-artifact","target":{"name":"ros2studio-cli"},"executable":"/r/target/x86_64-unknown-linux-gnu/debug/ros2studio-cli"}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
        );
        assert_eq!(cli_executable(messages), Some(std::path::PathBuf::from("/r/target/x86_64-unknown-linux-gnu/debug/ros2studio-cli")));
        assert_eq!(cli_executable(r#"{"reason":"build-finished"}"#), None);
    }

    #[test]
    fn grpc_key_follows_the_commit_and_the_build() {
        assert_eq!(grpc_key("a", "").len(), 12);
        assert_ne!(grpc_key("a", ""), grpc_key("b", ""));
        assert_ne!(grpc_key("a", ""), grpc_key("a", "arm64"));
    }

    #[test]
    fn cross_script_uses_host_generators_and_qemu() {
        let text = cross_script("/repo", "jazzy", "host", "arm", 8);
        // The host build is shared with the native container build.
        assert!(text.contains("if [ ! -f /repo/target/agent/jazzy-container/grpc-host/.complete ]; then"));
        assert!(text.contains("export PATH=/repo/target/agent/jazzy-container/grpc-host/bin:$PATH"));
        assert!(text.contains("-DCMAKE_INSTALL_PREFIX=/repo/target/agent/jazzy-arm64-cross/grpc-arm"));
        assert!(text.contains("-DCMAKE_TOOLCHAIN_FILE=/repo/agent/cmake/aarch64-linux-gnu.cmake -DgRPC_BUILD_CODEGEN=OFF"));
        assert!(text.contains("-DROS2STUDIO_GRPC_HOST_PREFIX=/repo/target/agent/jazzy-container/grpc-host"));
        assert!(text.contains("source target/agent/jazzy-arm64-cross/install/local_setup.bash\nstatus=0"));
        assert!(text.contains("qemu-aarch64 -L \"$ROS2STUDIO_SYSROOT\" \"$t\" --gtest_filter='-*WithPeers.*'"));
        assert!(text.ends_with("exit $status\n"));
    }

    #[test]
    fn cross_dockerfile_unpacks_arm64_packages_into_the_sysroot() {
        let d = cross_dockerfile("base:tag");
        assert!(d.starts_with("FROM base:tag\nADD sysroot.tar /sysroot/\n"));
        assert!(d.contains("apt-get download libssl-dev:arm64 libssl3t64:arm64 zlib1g-dev:arm64 zlib1g:arm64"));
        assert!(d.contains("g++-aarch64-linux-gnu qemu-user"));
    }

    #[test]
    fn image_tag_follows_package_xml() {
        let d = dockerfile("jazzy").unwrap();
        assert!(d.starts_with(
            "FROM ros:jazzy-ros-base\n\
             COPY package.xml /tmp/src/ros2studio_agent/package.xml\n\
             COPY test_msgs/package.xml /tmp/src/ros2studio_agent_test_msgs/package.xml\n"
        ));
        assert!(d.contains("rosdep install --from-paths /tmp/src --ignore-src"));
        let tag = image_tag("jazzy", &d, "<package/>");
        assert!(tag.starts_with("ros2studio-agent:jazzy-"));
        assert_ne!(tag, image_tag("jazzy", &d, "<package></package>"));
    }
}
