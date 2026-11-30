//! The parts of `cargo metadata --format-version 1` needed by the dependency check:
//! packages, workspace membership and the resolved dependency graph with edge kinds.

use std::collections::HashMap;

use crate::error::Error;
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Kinds {
    pub(crate) normal: bool,
    pub(crate) build: bool,
    pub(crate) dev: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Edge {
    /// Index into `Metadata::packages`.
    pub(crate) to: usize,
    pub(crate) kinds: Kinds,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Package {
    pub(crate) name: String,
    pub(crate) member: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Metadata {
    pub(crate) packages: Vec<Package>,
    /// `edges[i]`: resolved dependencies of `packages[i]`.
    pub(crate) edges: Vec<Vec<Edge>>,
}

impl Metadata {
    pub(crate) fn parse(text: &str) -> Result<Metadata, Error> {
        Self::from_value(&serde_json::from_str(text)?)
    }

    fn from_value(v: &Value) -> Result<Metadata, Error> {
        let raw = v.get("packages").and_then(Value::as_array).ok_or(Error::Metadata("missing `packages`"))?;
        let mut index = HashMap::new();
        let mut packages = Vec::with_capacity(raw.len());
        for p in raw {
            let name = p.get("name").and_then(Value::as_str).ok_or(Error::Metadata("package without `name`"))?;
            let id = p.get("id").and_then(Value::as_str).ok_or(Error::Metadata("package without `id`"))?;
            index.insert(id, packages.len());
            packages.push(Package { name: name.to_string(), member: false });
        }

        let members = v.get("workspace_members").and_then(Value::as_array).ok_or(Error::Metadata("missing `workspace_members`"))?;
        for m in members {
            let id = m.as_str().ok_or(Error::Metadata("non-string workspace member"))?;
            let &i = index.get(id).ok_or(Error::Metadata("workspace member not among packages"))?;
            packages[i].member = true;
        }

        let nodes = v
            .get("resolve")
            .and_then(|r| r.get("nodes"))
            .and_then(Value::as_array)
            .ok_or(Error::Metadata("missing `resolve.nodes` (was --no-deps used?)"))?;
        let mut edges = vec![Vec::new(); packages.len()];
        for node in nodes {
            let id = node.get("id").and_then(Value::as_str).ok_or(Error::Metadata("resolve node without `id`"))?;
            let &from = index.get(id).ok_or(Error::Metadata("resolve node not among packages"))?;
            let deps = node.get("deps").and_then(Value::as_array).ok_or(Error::Metadata("resolve node without `deps`"))?;
            for d in deps {
                let pkg = d.get("pkg").and_then(Value::as_str).ok_or(Error::Metadata("dependency without `pkg`"))?;
                let &to = index.get(pkg).ok_or(Error::Metadata("dependency not among packages"))?;
                let dep_kinds = d.get("dep_kinds").and_then(Value::as_array).ok_or(Error::Metadata("dependency without `dep_kinds`"))?;
                let mut kinds = Kinds::default();
                for k in dep_kinds {
                    match k.get("kind") {
                        Some(Value::Null) => kinds.normal = true,
                        Some(Value::String(s)) if s == "build" => kinds.build = true,
                        Some(Value::String(s)) if s == "dev" => kinds.dev = true,
                        _ => return Err(Error::Metadata("unknown dependency kind")),
                    }
                }
                edges[from].push(Edge { to, kinds });
            }
        }
        Ok(Metadata { packages, edges })
    }

    pub(crate) fn find(&self, name: &str) -> Option<usize> {
        self.packages.iter().position(|p| p.name == name)
    }
}

/// Builds `cargo metadata`-shaped JSON for tests.
#[cfg(test)]
pub(crate) mod fake {
    /// `packages`: (name, is_workspace_member); `deps`: (from, to, kind) with kind
    /// `"normal"`, `"build"` or `"dev"`.
    pub(crate) fn metadata(packages: &[(&str, bool)], deps: &[(&str, &str, &str)]) -> String {
        let id = |name: &str| format!("fake+file:///ws#{name}@0.1.0");
        let pkgs: Vec<String> =
            packages.iter().map(|(n, _)| format!(r#"{{"name":"{n}","id":"{}","source":null,"dependencies":[]}}"#, id(n))).collect();
        let members: Vec<String> = packages.iter().filter(|(_, m)| *m).map(|(n, _)| format!(r#""{}""#, id(n))).collect();
        let nodes: Vec<String> = packages
            .iter()
            .map(|(n, _)| {
                let ds: Vec<String> = deps
                    .iter()
                    .filter(|(from, _, _)| from == n)
                    .map(|(_, to, kind)| {
                        let k = if *kind == "normal" { "null".to_string() } else { format!(r#""{kind}""#) };
                        format!(r#"{{"name":"{to}","pkg":"{}","dep_kinds":[{{"kind":{k},"target":null}}]}}"#, id(to))
                    })
                    .collect();
                format!(r#"{{"id":"{}","deps":[{}],"features":[]}}"#, id(n), ds.join(","))
            })
            .collect();
        format!(
            r#"{{"packages":[{}],"workspace_members":[{}],"resolve":{{"nodes":[{}],"root":null}},"version":1}}"#,
            pkgs.join(","),
            members.join(","),
            nodes.join(",")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_packages_members_and_edge_kinds() {
        let text = fake::metadata(
            &[("a", true), ("b", true), ("ext", false)],
            &[("a", "b", "normal"), ("a", "ext", "dev"), ("b", "ext", "build")],
        );
        let m = Metadata::parse(&text).unwrap();
        let (a, b, ext) = (m.find("a").unwrap(), m.find("b").unwrap(), m.find("ext").unwrap());
        assert!(m.packages[a].member && m.packages[b].member && !m.packages[ext].member);
        assert_eq!(
            m.edges[a],
            vec![
                Edge { to: b, kinds: Kinds { normal: true, ..Kinds::default() } },
                Edge { to: ext, kinds: Kinds { dev: true, ..Kinds::default() } }
            ]
        );
        assert_eq!(m.edges[b], vec![Edge { to: ext, kinds: Kinds { build: true, ..Kinds::default() } }]);
    }

    #[test]
    fn rejects_metadata_without_resolve() {
        let err = Metadata::parse(r#"{"packages":[],"workspace_members":[],"resolve":null}"#).unwrap_err();
        assert!(matches!(err, Error::Metadata(_)), "{err}");
    }

    #[test]
    fn rejects_dangling_dependency() {
        let text = r#"{"packages":[{"name":"a","id":"a"}],"workspace_members":["a"],
            "resolve":{"nodes":[{"id":"a","deps":[{"pkg":"zzz","dep_kinds":[{"kind":null}]}]}]}}"#;
        assert!(matches!(Metadata::parse(text), Err(Error::Metadata("dependency not among packages"))));
    }
}
