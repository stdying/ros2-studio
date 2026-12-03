//! Callers, capabilities and secrets (spec §5.4, §14.2).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::ids::{PanelInstanceId, PluginId};

/// Who is calling through the Service Broker (spec §5.4).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Principal {
    /// A built-in module, by name (`"data_engine"`, `"cli"`, ...).
    Builtin(String),
    Panel(PanelInstanceId),
    Plugin(PluginId),
}

impl fmt::Display for Principal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Principal::Builtin(name) => write!(f, "builtin:{name}"),
            Principal::Panel(id) => write!(f, "{id}"),
            Principal::Plugin(id) => write!(f, "plugin:{id}"),
        }
    }
}

/// A capability (spec §5.4). Patterns use `*` for any sequence of characters, `/`
/// included: `data.read(/robot1/*)`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Capability {
    /// Subscribe to and query topics matching the pattern.
    DataRead(String),
    /// Provide data to the Data Engine as a source.
    DataSource,
    EditParameters,
    EditPublish,
    EditService,
    /// Start / stop recordings, download files.
    RecordControl,
    /// Register diagnostics rules and raise alerts.
    MonitorRule,
    FsRead(String),
    FsWrite(String),
    /// Network access (not granted in V1).
    Net,
}

impl Capability {
    /// Whether holding `self` allows what `needed` asks for. `needed` names a concrete
    /// topic or path (`data.read(/scan)`); `self` may be a pattern.
    pub fn allows(&self, needed: &Capability) -> bool {
        match (self, needed) {
            (Capability::DataRead(pattern), Capability::DataRead(topic)) => glob_match(pattern, topic),
            (Capability::FsRead(pattern), Capability::FsRead(path)) | (Capability::FsWrite(pattern), Capability::FsWrite(path)) => {
                glob_match(pattern, path)
            }
            _ => self == needed,
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Capability::DataRead(p) => write!(f, "data.read({p})"),
            Capability::DataSource => f.write_str("data.source"),
            Capability::EditParameters => f.write_str("edit.parameters"),
            Capability::EditPublish => f.write_str("edit.publish"),
            Capability::EditService => f.write_str("edit.service"),
            Capability::RecordControl => f.write_str("record.control"),
            Capability::MonitorRule => f.write_str("monitor.rule"),
            Capability::FsRead(p) => write!(f, "fs.read({p})"),
            Capability::FsWrite(p) => write!(f, "fs.write({p})"),
            Capability::Net => f.write_str("net"),
        }
    }
}

/// A capability string that is not one of spec §5.4's forms.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct InvalidCapability(pub String);

impl fmt::Display for InvalidCapability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid capability `{}`", self.0)
    }
}

impl std::error::Error for InvalidCapability {}

impl FromStr for Capability {
    type Err = InvalidCapability;

    fn from_str(s: &str) -> Result<Capability, InvalidCapability> {
        let invalid = || InvalidCapability(s.to_owned());
        let with_argument = |prefix: &str| {
            s.strip_prefix(prefix)
                .and_then(|rest| rest.strip_prefix('('))
                .and_then(|rest| rest.strip_suffix(')'))
                .filter(|arg| !arg.is_empty())
        };
        Ok(match s {
            "data.source" => Capability::DataSource,
            "edit.parameters" => Capability::EditParameters,
            "edit.publish" => Capability::EditPublish,
            "edit.service" => Capability::EditService,
            "record.control" => Capability::RecordControl,
            "monitor.rule" => Capability::MonitorRule,
            "net" => Capability::Net,
            _ => {
                if let Some(arg) = with_argument("data.read") {
                    Capability::DataRead(arg.to_owned())
                } else if let Some(arg) = with_argument("fs.read") {
                    Capability::FsRead(arg.to_owned())
                } else if let Some(arg) = with_argument("fs.write") {
                    Capability::FsWrite(arg.to_owned())
                } else {
                    return Err(invalid());
                }
            }
        })
    }
}

/// Capabilities are stored as their spec strings (plugin manifests, workspaces).
impl Serialize for Capability {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Capability {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Capability, D::Error> {
        String::deserialize(deserializer)?.parse().map_err(serde::de::Error::custom)
    }
}

/// `*` matches any sequence of characters; everything else matches itself.
fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0, 0);
    // Position after the last `*` and the text position it was tried at.
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some((pi + 1, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((after_star, tried)) = star {
            // Let the last `*` swallow one more character.
            pi = after_star;
            ti = tried + 1;
            star = Some((after_star, tried + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// A secret such as an Agent token. Never printed: `Debug` and `Display` are redacted
/// (spec §14.2: tokens stay out of logs, workspaces and diagnostics).
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(secret: impl Into<String>) -> Secret {
        Secret(secret.into())
    }

    /// The secret itself, for the one place that sends it (the Agent handshake).
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// Where a secret is kept in the system keychain; this, not the secret, is what a
/// workspace stores (spec §13.1).
#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretRef(String);

impl SecretRef {
    pub fn new(key: impl Into<String>) -> SecretRef {
        SecretRef(key.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_round_trip_through_their_spec_strings() {
        for text in [
            "data.read(/robot1/*)",
            "data.source",
            "edit.parameters",
            "edit.publish",
            "edit.service",
            "record.control",
            "monitor.rule",
            "fs.read(/data/*.mcap)",
            "fs.write(/tmp/out)",
            "net",
        ] {
            let capability: Capability = text.parse().unwrap();
            assert_eq!(capability.to_string(), text);
            assert_eq!(serde_json::to_string(&capability).unwrap(), format!("\"{text}\""));
        }
        for bad in ["data.read", "data.read()", "edit", "fs.read(x", "Net"] {
            assert!(bad.parse::<Capability>().is_err(), "{bad}");
        }
    }

    #[test]
    fn patterns_allow_matching_topics_and_paths() {
        let read = Capability::DataRead("/robot1/*".into());
        assert!(read.allows(&Capability::DataRead("/robot1/scan".into())));
        assert!(read.allows(&Capability::DataRead("/robot1/camera/image".into())));
        assert!(!read.allows(&Capability::DataRead("/robot2/scan".into())));
        assert!(!read.allows(&Capability::FsRead("/robot1/x".into())));
        assert!(Capability::DataRead("*".into()).allows(&Capability::DataRead("/anything".into())));
        assert!(Capability::DataRead("/a*b*c".into()).allows(&Capability::DataRead("/aXXbYbZc".into())));
        assert!(!Capability::DataRead("/a*b*c".into()).allows(&Capability::DataRead("/aXXbYbZcd".into())));
        assert!(Capability::FsWrite("/tmp/*.mcap".into()).allows(&Capability::FsWrite("/tmp/run.mcap".into())));
        assert!(Capability::EditPublish.allows(&Capability::EditPublish));
        assert!(!Capability::EditPublish.allows(&Capability::EditService));
    }

    #[test]
    fn secrets_are_never_printed() {
        let token = Secret::new("hunter2");
        assert_eq!(format!("{token:?}"), "Secret(***)");
        assert_eq!(token.expose(), "hunter2");
    }
}
