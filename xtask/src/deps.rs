//! Dependency-direction check (spec §4.2, §4.3; task P0-02), evaluated on `cargo metadata`.
//!
//! Rules:
//! - `layout`: the layered packages exist and are workspace members.
//! - `domain-isolation` (§4.3-1): `domain` has no workspace dependencies and does not reach
//!   Qt / cxx-qt, Protobuf, gRPC, async runtimes, networking or Wasmtime.
//! - `application-isolation` (§4.3-2): `application` depends only on `domain` inside the
//!   workspace and does not reach Qt / cxx-qt, Protobuf, gRPC or Wasmtime.
//! - `port-direction` (§4.2): Port implementation crates depend only on `application` and `domain`.
//! - `no-ros` (§4.3-6): no package anywhere in the graph is a ROS client library.
//!
//! Workspace-internal rules look at direct dependencies of every kind (dev-dependencies too:
//! a test-only shortcut from `application` to `fake-agent` still inverts the layering).
//! Forbidden third-party crates are searched transitively over normal and build edges;
//! dev-only tooling of a crate does not end up in what it ships.

use std::collections::VecDeque;
use std::fmt;

use crate::metadata::Metadata;

pub(crate) const DOMAIN: &str = "ros2studio_domain";
pub(crate) const APPLICATION: &str = "ros2studio_application";
pub(crate) const PORTS: [&str; 6] = [
    "ros2studio_agent_client",
    "ros2studio_foxglove_client",
    "ros2studio_fake_agent",
    "ros2studio_source_mcap",
    "ros2studio_source_rosbag2",
    "ros2studio_plugin_host",
];

/// A family of third-party crates identified by name.
struct Family {
    label: &'static str,
    prefixes: &'static [&'static str],
    exact: &'static [&'static str],
}

impl Family {
    fn matches(&self, name: &str) -> bool {
        self.exact.contains(&name) || self.prefixes.iter().any(|p| name.starts_with(p))
    }
}

const QT: Family = Family { label: "Qt / cxx-qt", prefixes: &["cxx", "qt-", "qt_"], exact: &[] };
const PROTOBUF: Family = Family { label: "Protobuf", prefixes: &["prost", "protobuf"], exact: &[] };
const GRPC: Family = Family { label: "gRPC", prefixes: &["tonic", "grpcio"], exact: &[] };
const WASMTIME: Family = Family { label: "Wasmtime", prefixes: &["wasmtime"], exact: &[] };
const ASYNC: Family = Family { label: "async runtime", prefixes: &["tokio", "async-std", "smol"], exact: &[] };
const NETWORK: Family = Family { label: "networking", prefixes: &["hyper", "reqwest", "quinn", "tungstenite"], exact: &["h2", "h3"] };

/// Names of ROS 2 client libraries (matched as substrings).
const ROS_MARKERS: [&str; 3] = ["rclrs", "r2r", "rclcpp"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Violation {
    pub(crate) rule: &'static str,
    pub(crate) krate: String,
    pub(crate) detail: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}: {}", self.rule, self.krate, self.detail)
    }
}

pub(crate) fn check(meta: &Metadata) -> Vec<Violation> {
    let mut out = Vec::new();

    let mut layered = vec![(DOMAIN, &[][..], "domain-isolation"), (APPLICATION, &[DOMAIN][..], "application-isolation")];
    layered.extend(PORTS.iter().map(|p| (*p, &[DOMAIN, APPLICATION][..], "port-direction")));

    for (name, allowed, rule) in layered {
        let Some(i) = meta.find(name).filter(|&i| meta.packages[i].member) else {
            out.push(Violation { rule: "layout", krate: name.to_string(), detail: "expected workspace member is missing".to_string() });
            continue;
        };
        for e in &meta.edges[i] {
            let dep = &meta.packages[e.to];
            if dep.member && !allowed.contains(&dep.name.as_str()) {
                let allowed_text = if allowed.is_empty() { "no workspace crates".to_string() } else { allowed.join(", ") };
                out.push(Violation {
                    rule,
                    krate: name.to_string(),
                    detail: format!(
                        "depends on workspace crate `{}`{}; allowed: {allowed_text}",
                        dep.name,
                        kind_note(e.kinds.dev, e.kinds.normal || e.kinds.build)
                    ),
                });
            }
        }
        let families: &[&Family] = match name {
            DOMAIN => &[&QT, &PROTOBUF, &GRPC, &WASMTIME, &ASYNC, &NETWORK],
            APPLICATION => &[&QT, &PROTOBUF, &GRPC, &WASMTIME],
            _ => &[],
        };
        for (path, family) in forbidden_paths(meta, i, families) {
            out.push(Violation {
                rule,
                krate: name.to_string(),
                detail: format!("must not depend on {}: {}", family.label, render(meta, &path)),
            });
        }
    }

    for (i, p) in meta.packages.iter().enumerate() {
        if ROS_MARKERS.iter().any(|m| p.name.contains(m)) {
            let via = meta
                .packages
                .iter()
                .enumerate()
                .filter(|(_, m)| m.member)
                .find_map(|(m, _)| path_to(meta, m, i))
                .map_or_else(|| "present in the dependency graph".to_string(), |path| render(meta, &path));
            out.push(Violation { rule: "no-ros", krate: p.name.clone(), detail: format!("ROS client library in the workspace: {via}") });
        }
    }
    out
}

fn kind_note(dev: bool, shipped: bool) -> &'static str {
    if dev && !shipped {
        " (dev-dependency)"
    } else {
        ""
    }
}

/// For each package reachable from `start` over normal/build edges that belongs to one of
/// `families`, the path to it. Matching packages are not expanded further, so a forbidden
/// crate is reported once rather than together with its own dependencies.
fn forbidden_paths<'f>(meta: &Metadata, start: usize, families: &[&'f Family]) -> Vec<(Vec<usize>, &'f Family)> {
    if families.is_empty() {
        return Vec::new();
    }
    let mut parent = vec![None; meta.packages.len()];
    let mut seen = vec![false; meta.packages.len()];
    let mut queue = VecDeque::from([start]);
    seen[start] = true;
    let mut found = Vec::new();
    while let Some(n) = queue.pop_front() {
        for e in meta.edges[n].iter().filter(|e| e.kinds.normal || e.kinds.build) {
            if seen[e.to] {
                continue;
            }
            seen[e.to] = true;
            parent[e.to] = Some(n);
            if let Some(f) = families.iter().find(|f| f.matches(&meta.packages[e.to].name)) {
                found.push((unwind(&parent, e.to), *f));
            } else {
                queue.push_back(e.to);
            }
        }
    }
    found
}

/// Shortest path from `from` to `to` over edges of every kind.
fn path_to(meta: &Metadata, from: usize, to: usize) -> Option<Vec<usize>> {
    let mut parent = vec![None; meta.packages.len()];
    let mut seen = vec![false; meta.packages.len()];
    let mut queue = VecDeque::from([from]);
    seen[from] = true;
    while let Some(n) = queue.pop_front() {
        if n == to {
            return Some(unwind(&parent, to));
        }
        for e in &meta.edges[n] {
            if !seen[e.to] {
                seen[e.to] = true;
                parent[e.to] = Some(n);
                queue.push_back(e.to);
            }
        }
    }
    None
}

fn unwind(parent: &[Option<usize>], mut n: usize) -> Vec<usize> {
    let mut path = vec![n];
    while let Some(p) = parent[n] {
        path.push(p);
        n = p;
    }
    path.reverse();
    path
}

fn render(meta: &Metadata, path: &[usize]) -> String {
    path.iter().map(|&i| meta.packages[i].name.as_str()).collect::<Vec<_>>().join(" -> ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::fake;

    const APPS: [&str; 3] = ["ros2studio_cli", "ros2studio_desktop", "xtask"];

    /// (name, is_workspace_member)
    type Pkgs = Vec<(&'static str, bool)>;
    /// (from, to, kind)
    type Deps = Vec<(&'static str, &'static str, &'static str)>;

    /// The real layout: every layered crate plus the apps, with the allowed edges.
    fn layout() -> (Pkgs, Deps) {
        let mut pkgs: Vec<(&str, bool)> = [DOMAIN, APPLICATION].iter().chain(PORTS.iter()).chain(APPS.iter()).map(|n| (*n, true)).collect();
        pkgs.extend([("cxx-qt", false), ("cxx", false), ("tokio", false), ("tokio-macros", false), ("tonic", false), ("prost", false)]);
        let mut deps = vec![(APPLICATION, DOMAIN, "normal")];
        for p in PORTS {
            deps.extend([(p, APPLICATION, "normal"), (p, DOMAIN, "normal")]);
        }
        for app in ["ros2studio_cli", "ros2studio_desktop"] {
            deps.extend([(app, APPLICATION, "normal"), (app, DOMAIN, "normal")]);
            deps.extend(PORTS.iter().map(|p| (app, *p, "normal")));
        }
        // Allowed third-party use: Qt in the desktop app, gRPC in agent-client, tokio in application.
        deps.extend([
            ("ros2studio_desktop", "cxx-qt", "normal"),
            ("cxx-qt", "cxx", "normal"),
            ("ros2studio_agent_client", "tonic", "normal"),
            ("tonic", "prost", "normal"),
            ("tonic", "tokio", "normal"),
            ("ros2studio_application", "tokio", "normal"),
            ("tokio", "tokio-macros", "normal"),
        ]);
        (pkgs, deps)
    }

    fn run(extra_pkgs: &[(&'static str, bool)], extra_deps: &[(&'static str, &'static str, &'static str)]) -> Vec<Violation> {
        let (mut pkgs, mut deps) = layout();
        pkgs.extend_from_slice(extra_pkgs);
        deps.extend_from_slice(extra_deps);
        check(&Metadata::parse(&fake::metadata(&pkgs, &deps)).unwrap())
    }

    fn rules(v: &[Violation]) -> Vec<&'static str> {
        v.iter().map(|v| v.rule).collect()
    }

    #[test]
    fn real_layout_is_clean() {
        assert_eq!(run(&[], &[]), vec![]);
    }

    #[test]
    fn application_with_wasmtime_fails_and_names_the_rule() {
        let v = run(&[("wasmtime", false)], &[(APPLICATION, "wasmtime", "normal")]);
        assert_eq!(rules(&v), ["application-isolation"]);
        assert_eq!(v[0].krate, APPLICATION);
        assert_eq!(v[0].detail, "must not depend on Wasmtime: ros2studio_application -> wasmtime");
        assert!(v[0].to_string().starts_with("[application-isolation] ros2studio_application:"));
    }

    #[test]
    fn transitive_forbidden_dependency_reports_the_path() {
        let v = run(
            &[("some-helper", false), ("prost-types", false)],
            &[(APPLICATION, "some-helper", "normal"), ("some-helper", "prost-types", "normal")],
        );
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].detail, "must not depend on Protobuf: ros2studio_application -> some-helper -> prost-types");
    }

    #[test]
    fn build_dependencies_count_but_dev_dependencies_of_externals_do_not() {
        let v = run(&[("qt-build-utils", false)], &[(APPLICATION, "qt-build-utils", "build")]);
        assert_eq!(rules(&v), ["application-isolation"]);
        assert!(run(&[("wasmtime", false)], &[(APPLICATION, "wasmtime", "dev")]).is_empty());
    }

    #[test]
    fn domain_must_not_reach_async_runtime_or_workspace_crates() {
        let v = run(&[], &[(DOMAIN, "tokio", "normal"), (DOMAIN, APPLICATION, "normal")]);
        assert_eq!(v.len(), 2);
        assert!(v.iter().any(|v| v.detail.contains("workspace crate `ros2studio_application`")));
        // The matched crate is reported once, not again for tokio-macros behind it.
        assert!(v.iter().any(|v| v.detail == "must not depend on async runtime: ros2studio_domain -> tokio"));
    }

    #[test]
    fn application_must_not_use_port_crates_even_for_tests() {
        let v = run(&[], &[(APPLICATION, "ros2studio_fake_agent", "dev")]);
        assert_eq!(rules(&v), ["application-isolation"]);
        assert!(v[0].detail.contains("`ros2studio_fake_agent` (dev-dependency)"));
    }

    #[test]
    fn port_crates_must_not_depend_on_each_other_or_apps() {
        let v = run(
            &[],
            &[("ros2studio_agent_client", "ros2studio_fake_agent", "normal"), ("ros2studio_source_mcap", "ros2studio_cli", "normal")],
        );
        assert_eq!(rules(&v), ["port-direction", "port-direction"]);
    }

    #[test]
    fn ros_client_library_anywhere_fails() {
        for ros in ["rclrs", "r2r", "ros2_rclcpp_sys"] {
            let v = run(&[(ros, false)], &[("ros2studio_cli", ros, "dev")]);
            assert_eq!(rules(&v), ["no-ros"], "{ros}");
            assert_eq!(v[0].detail, format!("ROS client library in the workspace: ros2studio_cli -> {ros}"));
        }
    }

    #[test]
    fn missing_layer_is_reported() {
        let (pkgs, deps) = layout();
        let pkgs: Vec<_> = pkgs.into_iter().filter(|(n, _)| *n != DOMAIN).collect();
        let deps: Vec<_> = deps.into_iter().filter(|(a, b, _)| *a != DOMAIN && *b != DOMAIN).collect();
        let v = check(&Metadata::parse(&fake::metadata(&pkgs, &deps)).unwrap());
        assert_eq!(rules(&v), ["layout"]);
        assert_eq!(v[0].krate, DOMAIN);
    }
}
