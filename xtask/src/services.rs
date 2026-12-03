//! Service-isolation check (spec §5, §16.3: services work together only through the
//! Service Broker; task P1-05).
//!
//! Layout in `crates/application/src/`: service implementations live in
//! `services/<name>.rs` or `services/<name>/`; the traits other services call them
//! through live in `interfaces/`. Rule `service-isolation`: a service's files never name
//! another service's module (`crate::services::<other>`, `services::<other>`, or
//! `super::<other>` from the service's top file). They reach other services only through
//! an interface trait and a `ServiceRef` obtained from the Broker.
//!
//! A text scan, not a compiler pass: it covers `use` paths and qualified paths, which is
//! how one module reaches into another; `//` comments are ignored.

use std::fs;
use std::path::{Path, PathBuf};

use crate::deps::{Violation, APPLICATION};

const RULE: &str = "service-isolation";

/// Scans `<root>/crates/application/src/services` (absent: nothing to check).
pub(crate) fn check(root: &Path) -> Vec<Violation> {
    let dir = root.join("crates/application/src/services");
    let mut files = Vec::new();
    collect(&dir, &dir, &mut files);
    files.sort();
    scan(&files)
}

fn collect(base: &Path, dir: &Path, out: &mut Vec<(PathBuf, String)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(base, &path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            if let (Ok(text), Ok(rel)) = (fs::read_to_string(&path), path.strip_prefix(base)) {
                out.push((rel.to_path_buf(), text));
            }
        }
    }
}

/// The service a file belongs to and whether it is the service's top file
/// (`x.rs`, `x/mod.rs`); `None` for `services/mod.rs`.
fn owner(rel: &Path) -> Option<(String, bool)> {
    let parts: Vec<String> = rel.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    match parts.as_slice() {
        [file] if file == "mod.rs" => None,
        [file] => Some((file.trim_end_matches(".rs").to_owned(), true)),
        [dir, file] => Some((dir.clone(), file == "mod.rs")),
        [dir, ..] => Some((dir.clone(), false)),
        [] => None,
    }
}

/// `services/<rel>` files with their text.
pub(crate) fn scan(files: &[(PathBuf, String)]) -> Vec<Violation> {
    let services: Vec<String> = files.iter().filter_map(|(rel, _)| owner(rel)).map(|(name, _)| name).collect();
    let mut out = Vec::new();
    for (rel, text) in files {
        let Some((me, top)) = owner(rel) else { continue };
        for (line_no, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            for other in referenced(code, top) {
                if other != me && services.contains(&other) {
                    out.push(Violation {
                        rule: RULE,
                        krate: APPLICATION.to_owned(),
                        detail: format!(
                            "services/{}:{}: service `{me}` refers to service `{other}`; use its interface through the Broker",
                            rel.display(),
                            line_no + 1
                        ),
                    });
                }
            }
        }
    }
    out.dedup_by(|a, b| a.detail == b.detail);
    out
}

/// Module names a line reaches through `services::<name>` (also `services::{a, b}`), and
/// through `super::<name>` when `top` (the parent of a top file is `services`).
fn referenced(code: &str, top: bool) -> Vec<String> {
    let mut names = Vec::new();
    let mut prefixes = vec!["services::"];
    if top {
        prefixes.push("super::");
    }
    for prefix in prefixes {
        let mut rest = code;
        while let Some(at) = rest.find(prefix) {
            let after = &rest[at + prefix.len()..];
            if let Some(group) = after.strip_prefix('{') {
                let group = group.split('}').next().unwrap_or("");
                names.extend(group.split(',').map(|item| first_ident(item.trim())));
            } else {
                names.push(first_ident(after));
            }
            rest = after;
        }
    }
    names.retain(|n| !n.is_empty() && n != "self" && n != "super");
    names
}

fn first_ident(s: &str) -> String {
    s.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> Vec<(PathBuf, String)> {
        list.iter().map(|(p, t)| (PathBuf::from(p), (*t).to_owned())).collect()
    }

    #[test]
    fn services_may_use_interfaces_and_their_own_modules() {
        let ok = files(&[
            ("mod.rs", "pub mod graph;\npub mod monitor;"),
            ("graph/mod.rs", "mod list;\nuse self::list::Rows;\nuse crate::interfaces::connection::ConnectionService;"),
            ("graph/list.rs", "use super::GraphImpl;\nuse crate::services::graph::State;"),
            ("monitor.rs", "use crate::interfaces::graph::GraphService; // not crate::services::graph\nuse crate::broker::ServiceRef;"),
        ]);
        assert!(scan(&ok).is_empty(), "{:?}", scan(&ok).iter().map(ToString::to_string).collect::<Vec<_>>());
    }

    #[test]
    fn reaching_into_another_service_is_reported() {
        let bad = files(&[
            ("graph/mod.rs", "use crate::services::monitor::MonitorImpl;"),
            ("monitor.rs", "use super::{graph, recorder::Recorder};\nfn f() { crate::services::graph::GraphImpl::new(); }"),
            ("recorder/mod.rs", ""),
            ("recorder/inner.rs", "use super::helper; // own module"),
        ]);
        let found: Vec<String> = scan(&bad).iter().map(|v| v.detail.clone()).collect();
        assert_eq!(
            found,
            [
                "services/graph/mod.rs:1: service `graph` refers to service `monitor`; use its interface through the Broker",
                "services/monitor.rs:1: service `monitor` refers to service `graph`; use its interface through the Broker",
                "services/monitor.rs:1: service `monitor` refers to service `recorder`; use its interface through the Broker",
                "services/monitor.rs:2: service `monitor` refers to service `graph`; use its interface through the Broker",
            ]
        );
    }

    #[test]
    fn the_repository_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert!(check(&root).is_empty());
    }
}
