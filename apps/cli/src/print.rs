//! Output formats: messages as YAML-like text (as `ros2 topic echo`) or JSON lines, and the
//! Graph.

use std::fmt::Write;

use ros2studio_application::interfaces::data::DataSourceState;
use ros2studio_application::model::MessageEnvelope;
use ros2studio_application::port::GraphSnapshot;
use ros2studio_application::services::panels::{GraphPanelService, MessageRow, ValueTree};
use ros2studio_domain::cdr::json::to_json;
use serde_json::{json, Value};

/// Arrays longer than this are cut in text output.
const MAX_ITEMS: usize = 32;

/// One message as text; `header` adds a `# source topic` line (several sources).
pub(crate) fn message_text(message: &MessageEnvelope, header: bool) -> String {
    let mut out = String::new();
    if header {
        let _ = writeln!(out, "# {} {}", message.source_id, message.topic);
    }
    yaml(&to_json(&message.value), 0, &mut out);
    out.push_str("---\n");
    out
}

/// Seconds with nanoseconds, as `ros2 bag info` prints them.
fn seconds(ns: i64) -> String {
    format!("{}{}.{:09}", if ns < 0 { "-" } else { "" }, ns.unsigned_abs() / 1_000_000_000, ns.unsigned_abs() % 1_000_000_000)
}

/// A data source: a connection with its state, or a file with its topics.
pub(crate) fn source_text(source: &DataSourceState) -> String {
    let mut out = String::new();
    let info = &source.info;
    match (&source.connection, &source.file) {
        (_, Some(file)) => {
            let total: Option<u64> = file.channels.iter().map(|c| c.message_count).sum();
            let _ = write!(out, "{}: file", info.id);
            match file.time_range {
                // rosbag2's duration: last minus first.
                Some(range) => {
                    let duration = range.end_ns().saturating_sub(1).saturating_sub(range.start_ns());
                    let _ = write!(out, ", start {}, duration {} s", seconds(range.start_ns()), seconds(duration));
                }
                None => out.push_str(", no messages"),
            }
            match total {
                Some(n) => {
                    let _ = writeln!(out, ", {n} messages");
                }
                None => out.push('\n'),
            }
            for c in file.channels.iter() {
                let count = c.message_count.map_or("?".to_owned(), |n| n.to_string());
                let decodes = if c.definition.is_some() { "" } else { " (no definition: size only)" };
                let _ = writeln!(out, "  {} {} {count}{decodes}", c.topic, c.type_name);
            }
        }
        (Some(state), None) => {
            let robot = info.robot_id.as_ref().map(|r| format!(", robot {r}")).unwrap_or_default();
            let _ = writeln!(out, "{}: {:?} connection, {state}{robot}", info.id, info.kind);
        }
        (None, None) => {
            let _ = writeln!(out, "{}: {:?}", info.id, info.kind);
        }
    }
    out
}

/// One message as a JSON line.
pub(crate) fn message_json(message: &MessageEnvelope) -> String {
    json!({
        "source": message.source_id.as_str(),
        "topic": message.topic,
        "type": message.type_name,
        "log_time_ns": message.log_time_ns,
        "timeline_time_ns": message.timeline_time_ns,
        "header_time_ns": message.header_time_ns,
        "sequence": message.sequence,
        "message": to_json(&message.value),
    })
    .to_string()
}

fn yaml(value: &Value, indent: usize, out: &mut String) {
    let pad = " ".repeat(indent);
    match value {
        Value::Object(fields) if fields.is_empty() => {
            let _ = writeln!(out, "{pad}{{}}");
        }
        Value::Object(fields) => {
            for (name, value) in fields {
                if is_inline(value) {
                    let _ = writeln!(out, "{pad}{name}: {}", inline(value));
                } else {
                    let _ = writeln!(out, "{pad}{name}:");
                    // List items start at the key's indentation, as in `ros2 topic echo`.
                    yaml(value, if value.is_array() { indent } else { indent + 2 }, out);
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter().take(MAX_ITEMS) {
                // `- ` takes the place of the item's indentation on its first line.
                let mut nested = String::new();
                yaml(item, indent + 2, &mut nested);
                let _ = write!(out, "{pad}- {}", &nested[indent + 2..]);
            }
            if items.len() > MAX_ITEMS {
                let _ = writeln!(out, "{pad}- ... ({} in total)", items.len());
            }
        }
        scalar => {
            let _ = writeln!(out, "{pad}{}", inline(scalar));
        }
    }
}

fn is_inline(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.is_empty(),
        Value::Array(items) => items.iter().all(|v| !v.is_object() && !v.is_array()),
        _ => true,
    }
}

fn inline(value: &Value) -> String {
    match value {
        Value::String(s) => text(s),
        Value::Array(items) => {
            let mut parts: Vec<String> = items.iter().take(MAX_ITEMS).map(inline).collect();
            if items.len() > MAX_ITEMS {
                parts.push(format!("... ({} in total)", items.len()));
            }
            format!("[{}]", parts.join(", "))
        }
        Value::Object(_) => "{}".into(),
        other => other.to_string(),
    }
}

/// Plain when unambiguous, quoted otherwise: also strings that would read as another
/// scalar (`42`, `1e3`, `true`, `null`, `~`, `yes`, ...), as `ros2 topic echo` quotes them.
fn text(s: &str) -> String {
    let plain = !s.is_empty()
        && s.trim() == s
        && !reads_as_other_scalar(s)
        && !s.starts_with(['-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`'])
        && !s.contains(": ")
        && !s.contains(" #")
        && !s.chars().any(char::is_control);
    if plain {
        s.to_owned()
    } else {
        serde_json::to_string(s).unwrap_or_default()
    }
}

/// A YAML 1.1 / 1.2 scalar that is not a string: numbers (also `.5`, `+1`, `0x1f`,
/// `.inf`, `nan`), booleans and null.
fn reads_as_other_scalar(s: &str) -> bool {
    const KEYWORDS: [&str; 16] =
        ["true", "false", "null", "~", "yes", "no", "on", "off", "y", "n", ".inf", "-.inf", "+.inf", ".nan", "inf", "nan"];
    let lower = s.to_ascii_lowercase();
    KEYWORDS.contains(&lower.as_str()) || s.starts_with(|c: char| c.is_ascii_digit() || c == '+' || c == '.') || s.parse::<f64>().is_ok()
}

/// The Graph of one source.
pub(crate) fn graph_text(source: &str, robot: &str, graph: &GraphSnapshot) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{source} (robot {robot})");
    let _ = writeln!(out, "  nodes:");
    let mut nodes: Vec<_> = graph.nodes.iter().collect();
    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    for node in nodes {
        let extra = if node.instances > 1 { format!("  ({} instances)", node.instances) } else { String::new() };
        let _ = writeln!(out, "    {}{extra}", node.name);
    }
    let _ = writeln!(out, "  topics:");
    let mut topics: Vec<_> = graph.topics.iter().collect();
    topics.sort_by(|a, b| a.name.cmp(&b.name));
    for topic in topics {
        let _ = writeln!(
            out,
            "    {} [{}]  {} publisher(s), {} subscriber(s)",
            topic.name,
            topic.types.join(", "),
            topic.publishers.len(),
            topic.subscribers.len()
        );
    }
    out
}

/// A time in nanoseconds as `seconds.nanoseconds`.
pub(crate) fn time_text(ns: i64) -> String {
    format!("{}.{:09}", ns.div_euclid(1_000_000_000), ns.rem_euclid(1_000_000_000))
}

/// A Topic Panel row: number, timeline time, summary.
pub(crate) fn topic_row(row: &MessageRow) -> String {
    format!("#{} {} {}", row.number, time_text(row.message.timeline_time_ns), row.summary())
}

/// The rows of a value tree, indented by depth.
pub(crate) fn value_tree(tree: &ValueTree) -> String {
    let mut out = String::new();
    for row in tree.rows() {
        let data = &row.data;
        let value = if data.value.is_empty() { String::new() } else { format!(" {}", data.value) };
        let ty = if data.type_name.is_empty() { String::new() } else { format!("  ({})", data.type_name) };
        let _ = writeln!(out, "{}{}:{value}{ty}", "  ".repeat(row.depth()), data.name);
    }
    out
}

/// The rows of the Graph Panel, indented by depth; `robots` adds each root's robot.
pub(crate) fn graph_tree(panel: &GraphPanelService, robots: bool) -> String {
    let mut out = String::new();
    for row in panel.rows() {
        let data = &row.data;
        let mut line = format!("{}{}", "  ".repeat(row.depth()), data.label);
        if !data.detail.is_empty() {
            let _ = write!(line, "  {}", data.detail);
        }
        if robots && row.depth() == 0 {
            let _ = write!(line, "  [{}]", data.robot);
        }
        if data.conflict {
            line.push_str("  (conflict)");
        }
        if row.depth() == 0 && !data.connected {
            line.push_str("  (disconnected)");
        }
        let _ = writeln!(out, "{line}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(time_text(1_700_000_000_123_000_000), "1700000000.123000000");
        assert_eq!(time_text(-1), "-1.999999999");
    }

    #[test]
    fn yaml_like_text() {
        let value = json!({
            "header": {"stamp": {"sec": 1, "nanosec": 2}, "frame_id": ""},
            "names": ["a", "b c", ""],
            "points": [{"x": 1.5, "y": -2}, {"x": 0, "y": 0}],
            "data": (0..40).collect::<Vec<_>>(),
            "note": "key: value",
            "texts": ["42", "1e3", "true", "Null", "~", "yes", ".5", "2nd", "v1.0", "nan"],
            "empty": {}
        });
        let mut out = String::new();
        yaml(&value, 0, &mut out);
        let expected = "\
header:
  stamp:
    sec: 1
    nanosec: 2
  frame_id: \"\"
names: [a, b c, \"\"]
points:
- x: 1.5
  y: -2
- x: 0
  y: 0
data: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, ... (40 in total)]
note: \"key: value\"
texts: [\"42\", \"1e3\", \"true\", \"Null\", \"~\", \"yes\", \".5\", \"2nd\", v1.0, \"nan\"]
empty: {}
";
        assert_eq!(out, expected);
    }
}
