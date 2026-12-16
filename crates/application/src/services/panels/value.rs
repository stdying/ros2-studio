//! Message values for the Topic Panel (spec §11.3): a one-line summary per message row, the
//! value tree of one message, and what a message weighs.
//!
//! Large arrays never expand fully: a summary shows their first few items and the length;
//! the tree shows the first [`ValueTree::new`]`(array_items)` items and one row for the rest.

use std::sync::Arc;

use ros2studio_domain::cdr::{DecodedMessage, DecodedValue};
use ros2studio_domain::msgdef::{FieldType, MessageType};

use crate::list::tree::{self, FlatTree, TreeRow};
use crate::list::ListOps;

/// Characters of a row summary.
pub const SUMMARY_CHARS: usize = 160;

/// Array items a summary shows.
const SUMMARY_ITEMS: usize = 3;

/// Characters of a string in a summary / in the tree.
const SUMMARY_TEXT_CHARS: usize = 40;
const TREE_TEXT_CHARS: usize = 1024;

/// Rows a value tree shows at most (nested arrays multiply); the rest is one row saying so.
/// Below [`MAX_EXPANDED`](crate::list::tree::MAX_EXPANDED), so every shown row can stay
/// expanded.
pub const MAX_TREE_ROWS: usize = 4000;

/// Bytes counted for a message besides its values (the envelope, the topic and type names).
const ENVELOPE_BYTES: u64 = 256;

/// What `message` holds in memory, roughly: its values, strings and byte arrays (sliced
/// arrays count their bytes, which they may share with the received buffer).
pub fn approx_bytes(message: &DecodedMessage) -> u64 {
    ENVELOPE_BYTES + message.fields().iter().map(value_bytes).sum::<u64>()
}

fn value_bytes(value: &DecodedValue) -> u64 {
    let own = std::mem::size_of::<DecodedValue>() as u64;
    own + match value {
        DecodedValue::String(s) => s.len() as u64,
        DecodedValue::Message(items) | DecodedValue::Array(items) => items.iter().map(value_bytes).sum(),
        DecodedValue::Primitives(items) => items.bytes().len() as u64,
        DecodedValue::Bool(_) | DecodedValue::Int(_) | DecodedValue::UInt(_) | DecodedValue::Float(_) => 0,
    }
}

/// The message on one line, at most `max_chars` characters (cut with `…`): `name: value`
/// for each field, nested messages in braces, arrays as their first items and length.
pub fn summary(message: &DecodedMessage, max_chars: usize) -> String {
    let mut line = Line { out: String::new(), chars: 0, max: max_chars, full: false };
    line.fields(message.message_type(), message.fields());
    line.out
}

/// A summary being written; stops (`false`) once full.
struct Line {
    out: String,
    chars: usize,
    max: usize,
    full: bool,
}

impl Line {
    fn push(&mut self, text: &str) -> bool {
        for c in text.chars() {
            if self.full {
                return false;
            }
            if self.chars == self.max {
                self.full = true;
                self.out.push('…');
                return false;
            }
            self.out.push(c);
            self.chars += 1;
        }
        !self.full
    }

    fn fields(&mut self, ty: &MessageType, values: &[DecodedValue]) -> bool {
        for (i, (field, value)) in ty.fields.iter().zip(values).enumerate() {
            let ok = (i == 0 || self.push(", ")) && self.push(&field.name) && self.push(": ") && self.value(&field.ty, value);
            if !ok {
                return false;
            }
        }
        true
    }

    fn value(&mut self, ty: &FieldType, value: &DecodedValue) -> bool {
        match value {
            DecodedValue::Message(fields) => match ty.message() {
                Some(m) => self.push("{") && self.fields(m, fields) && self.push("}"),
                None => self.push("{…}"),
            },
            DecodedValue::Array(items) => self.items(&ty.element_type(), items.len(), items.iter().cloned()),
            DecodedValue::Primitives(items) => self.items(&ty.element_type(), items.len(), items.iter()),
            scalar => self.push(&scalar_text(scalar, SUMMARY_TEXT_CHARS)),
        }
    }

    fn items(&mut self, element: &FieldType, len: usize, items: impl Iterator<Item = DecodedValue>) -> bool {
        if !self.push("[") {
            return false;
        }
        for (i, item) in items.take(SUMMARY_ITEMS).enumerate() {
            if !((i == 0 || self.push(", ")) && self.value(element, &item)) {
                return false;
            }
        }
        if len > SUMMARY_ITEMS && !self.push(&format!(", … ({len})")) {
            return false;
        }
        self.push("]")
    }
}

/// A scalar as text; strings quoted and escaped, cut after `max_chars` characters.
fn scalar_text(value: &DecodedValue, max_chars: usize) -> String {
    match value {
        DecodedValue::Bool(b) => b.to_string(),
        DecodedValue::Int(i) => i.to_string(),
        DecodedValue::UInt(u) => u.to_string(),
        // `{:?}` keeps a fraction (`1.0`) and switches to exponents for tiny and huge values.
        DecodedValue::Float(f) => format!("{f:?}"),
        DecodedValue::String(s) => match s.char_indices().nth(max_chars) {
            Some((cut, _)) => format!("{:?}…", &s[..cut]),
            None => format!("{s:?}"),
        },
        DecodedValue::Message(_) | DecodedValue::Array(_) | DecodedValue::Primitives(_) => String::new(),
    }
}

/// One row of a value tree.
#[derive(Clone, PartialEq, Debug)]
pub struct ValueRow {
    /// The field name, `[i]` for an array item, `…` for the items not shown.
    pub name: String,
    /// Scalars: the value; arrays: `[length]`; the row for the rest: how many there are.
    pub value: String,
    /// The field or item type (`float64`, `uint8[]`, `geometry_msgs/Point`).
    pub type_name: String,
}

/// The value tree of one message, as a flat list (keys: field and item indices). A new
/// message of the same type keeps what is expanded and changes only the rows whose value
/// changed; another type starts collapsed.
pub struct ValueTree {
    message: Option<Arc<DecodedMessage>>,
    tree: FlatTree<u32, ValueRow>,
    array_items: usize,
    /// The message changed since the rows were built.
    stale: bool,
    /// The next update replaces every row.
    reset: bool,
}

impl ValueTree {
    /// A tree showing at most `array_items` (at least 1) items of each array.
    pub fn new(array_items: usize) -> ValueTree {
        ValueTree { message: None, tree: FlatTree::new(), array_items: array_items.max(1), stale: false, reset: false }
    }

    pub fn message(&self) -> Option<&Arc<DecodedMessage>> {
        self.message.as_ref()
    }

    /// Shows `message` from the next [`tick`](Self::tick) on.
    pub fn set_message(&mut self, message: Option<Arc<DecodedMessage>>) {
        let same = match (&self.message, &message) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        let same_type = match (&self.message, &message) {
            (Some(a), Some(b)) => a.message_type().name == b.message_type().name,
            _ => false,
        };
        if !same_type {
            self.tree.collapse_all();
            self.reset = true;
        }
        self.message = message;
        self.stale = true;
    }

    pub fn rows(&self) -> &[TreeRow<u32, ValueRow>] {
        self.tree.rows()
    }

    pub fn len(&self) -> usize {
        self.tree.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tree.is_empty()
    }

    pub fn row(&self, index: usize) -> Option<&TreeRow<u32, ValueRow>> {
        self.tree.row(index)
    }

    /// Expands or collapses row `index` at the next tick.
    pub fn toggle(&mut self, index: usize) -> bool {
        self.tree.toggle(index)
    }

    pub fn expand_all(&mut self) {
        self.tree.expand_all();
    }

    pub fn collapse_all(&mut self) {
        self.tree.collapse_all();
    }

    /// Once per frame: shows the current message and expansion in one go.
    pub fn tick(ops: &mut impl ListOps<ValueTree>) {
        let s = ops.service();
        if !s.stale && !s.tree.is_dirty() {
            return;
        }
        let mut rows = Vec::new();
        if let Some(message) = &s.message {
            s.fields(message.message_type(), message.fields(), &[], &mut rows);
        }
        // The builder stops one row past the limit: depth-first, so the first rows stay.
        if rows.len() > MAX_TREE_ROWS {
            rows.truncate(MAX_TREE_ROWS);
            let data =
                ValueRow { name: "…".into(), value: format!("only the first {MAX_TREE_ROWS} rows are shown"), type_name: String::new() };
            rows.push(TreeRow { key: vec![u32::MAX], expandable: false, expanded: false, data });
        }
        let plan = s.tree.plan(rows, s.reset);
        tree::apply(ops, plan, |s| &mut s.tree);
        ops.mutate(&mut |s| {
            s.stale = false;
            s.reset = false;
        });
    }

    fn fields(&self, ty: &MessageType, values: &[DecodedValue], prefix: &[u32], out: &mut Vec<TreeRow<u32, ValueRow>>) {
        for (i, (field, value)) in ty.fields.iter().zip(values).enumerate() {
            self.add(field.name.clone(), &field.ty, value, child(prefix, i), out);
        }
    }

    /// The row of `value` and, if expanded, the rows below it.
    fn add(&self, name: String, ty: &FieldType, value: &DecodedValue, key: Vec<u32>, out: &mut Vec<TreeRow<u32, ValueRow>>) {
        if out.len() > MAX_TREE_ROWS {
            return;
        }
        let (text, expandable) = match value {
            DecodedValue::Message(fields) => (String::new(), !fields.is_empty() && ty.message().is_some()),
            DecodedValue::Array(items) => (format!("[{}]", items.len()), !items.is_empty()),
            DecodedValue::Primitives(items) => (format!("[{}]", items.len()), !items.is_empty()),
            scalar => (scalar_text(scalar, TREE_TEXT_CHARS), false),
        };
        let expanded = expandable && self.tree.is_expanded(&key);
        out.push(TreeRow { key: key.clone(), expandable, expanded, data: ValueRow { name, value: text, type_name: ty.to_string() } });
        if !expanded {
            return;
        }
        match value {
            DecodedValue::Message(fields) => {
                if let Some(m) = ty.message() {
                    self.fields(m, fields, &key, out);
                }
            }
            DecodedValue::Array(items) => self.items(&ty.element_type(), items.len(), items.iter().cloned(), &key, out),
            DecodedValue::Primitives(items) => self.items(&ty.element_type(), items.len(), items.iter(), &key, out),
            _ => {}
        }
    }

    fn items(
        &self,
        element: &FieldType,
        len: usize,
        items: impl Iterator<Item = DecodedValue>,
        prefix: &[u32],
        out: &mut Vec<TreeRow<u32, ValueRow>>,
    ) {
        for (i, item) in items.take(self.array_items).enumerate() {
            self.add(format!("[{i}]"), element, &item, child(prefix, i), out);
        }
        if len > self.array_items {
            let data = ValueRow { name: "…".into(), value: format!("{} more", len - self.array_items), type_name: String::new() };
            out.push(TreeRow { key: child(prefix, self.array_items), expandable: false, expanded: false, data });
        }
    }
}

fn child(prefix: &[u32], index: usize) -> Vec<u32> {
    let mut key = Vec::with_capacity(prefix.len() + 1);
    key.extend_from_slice(prefix);
    key.push(u32::try_from(index).unwrap_or(u32::MAX));
    key
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use ros2studio_domain::cdr::{decode, encode};
    use ros2studio_domain::msgdef::TypeRegistry;

    use super::*;
    use crate::testing::StrictList;

    const SAMPLE: &str = "string name\ngeometry_msgs/Point position\ngeometry_msgs/Point[] path\nuint8[] data\nbool ok\n\
                          ================\nMSG: geometry_msgs/Point\nfloat64 x\nfloat64 y\nfloat64 z\n";

    /// A `test_msgs/Sample` with `points` path points and `bytes` data bytes, through CDR
    /// (as messages arrive).
    fn sample(name: &str, x: f64, points: usize, bytes: usize) -> Arc<DecodedMessage> {
        let ty = TypeRegistry::new().add_message("test_msgs/msg/Sample", SAMPLE).unwrap();
        let point = |x: f64| DecodedValue::Message(vec![DecodedValue::Float(x), DecodedValue::Float(0.5), DecodedValue::Float(0.0)]);
        let message = DecodedMessage::new(
            Arc::clone(&ty),
            vec![
                DecodedValue::String(name.into()),
                point(x),
                DecodedValue::Array((0..points).map(|i| point(i as f64)).collect()),
                DecodedValue::Array((0..bytes).map(|i| DecodedValue::UInt(i as u64 % 256)).collect()),
                DecodedValue::Bool(true),
            ],
        );
        let cdr = Bytes::from(encode(&message).unwrap());
        Arc::new(decode(&ty, &cdr).unwrap())
    }

    #[test]
    fn summaries_are_one_bounded_line() {
        let message = sample("robot \"one\"", 1.0, 5, 640);
        assert_eq!(
            summary(&message, 400),
            "name: \"robot \\\"one\\\"\", position: {x: 1.0, y: 0.5, z: 0.0}, path: [{x: 0.0, y: 0.5, z: 0.0}, \
             {x: 1.0, y: 0.5, z: 0.0}, {x: 2.0, y: 0.5, z: 0.0}, … (5)], data: [0, 1, 2, … (640)], ok: true"
        );
        let short = summary(&message, 20);
        assert_eq!(short, "name: \"robot \\\"one\\\"…");
        assert_eq!(short.chars().count(), 21);
    }

    fn rows(list: &StrictList<ValueTree>) -> Vec<String> {
        list.svc
            .rows()
            .iter()
            .map(|r| {
                let mark = if !r.expandable {
                    " "
                } else if r.expanded {
                    "-"
                } else {
                    "+"
                };
                format!("{}{mark}{} {} ({})", " ".repeat(r.depth() * 2), r.data.name, r.data.value, r.data.type_name)
            })
            .collect()
    }

    fn tick(list: &mut StrictList<ValueTree>) -> Vec<String> {
        list.log.clear();
        ValueTree::tick(list);
        std::mem::take(&mut list.log)
    }

    #[test]
    fn the_tree_shows_large_arrays_as_their_length_and_first_items() {
        let mut list = StrictList::new(ValueTree::new(2), |t| t.len() as u64);
        list.svc.set_message(Some(sample("a", 1.0, 3, 100_000)));
        assert_eq!(tick(&mut list), ["reset"]);
        assert_eq!(
            rows(&list),
            [
                " name \"a\" (string)",
                "+position  (geometry_msgs/Point)",
                "+path [3] (geometry_msgs/Point[])",
                "+data [100000] (uint8[])",
                " ok true (bool)"
            ]
        );
        // Expand `path` and `data`, then the first point.
        list.svc.toggle(2);
        list.svc.toggle(3);
        tick(&mut list);
        list.svc.toggle(3);
        tick(&mut list);
        assert_eq!(
            rows(&list),
            [
                " name \"a\" (string)",
                "+position  (geometry_msgs/Point)",
                "-path [3] (geometry_msgs/Point[])",
                "  -[0]  (geometry_msgs/Point)",
                "     x 0.0 (float64)",
                "     y 0.5 (float64)",
                "     z 0.0 (float64)",
                "  +[1]  (geometry_msgs/Point)",
                "   … 1 more ()",
                "-data [100000] (uint8[])",
                "   [0] 0 (uint8)",
                "   [1] 1 (uint8)",
                "   … 99998 more ()",
                " ok true (bool)"
            ]
        );
        // The same type again: the expansion stays, only changed values are announced.
        list.svc.set_message(Some(sample("b", 1.0, 3, 100_000)));
        assert_eq!(tick(&mut list), ["~0..0"]);
        // Fewer path points: the rows of the missing ones go.
        list.svc.set_message(Some(sample("b", 1.0, 1, 100_000)));
        assert_eq!(tick(&mut list), ["-7..8", "~2..2"]);
        assert_eq!(rows(&list)[2], "-path [1] (geometry_msgs/Point[])");
        // Nothing to show.
        list.svc.set_message(None);
        assert_eq!(tick(&mut list), ["reset"]);
        assert!(list.svc.is_empty());
    }

    #[test]
    fn expand_all_is_bounded_by_the_array_items() {
        let mut list = StrictList::new(ValueTree::new(4), |t| t.len() as u64);
        list.svc.set_message(Some(sample("a", 1.0, 1000, 1 << 20)));
        list.svc.expand_all();
        tick(&mut list);
        // 5 fields, position (3), path: 4 points of 4 rows + the rest, data: 4 + the rest.
        assert_eq!(list.svc.len(), 5 + 3 + (4 * 4 + 1) + (4 + 1));
    }

    #[test]
    fn the_tree_has_a_row_limit() {
        // 5000 path points, all shown: far beyond the limit.
        let mut list = StrictList::new(ValueTree::new(10_000), |t| t.len() as u64);
        list.svc.set_message(Some(sample("a", 1.0, 5000, 0)));
        list.svc.expand_all();
        tick(&mut list);
        assert_eq!(list.svc.len(), MAX_TREE_ROWS + 1);
        let last = list.svc.row(MAX_TREE_ROWS).unwrap();
        assert_eq!((last.depth(), last.data.value.as_str()), (0, "only the first 4000 rows are shown"));
        // Collapsing `position` in expand-all mode keeps every other shown row expanded.
        assert!(list.svc.toggle(1));
        tick(&mut list);
        assert!(!list.svc.row(1).unwrap().expanded);
        // `path` and its first points were shown: they stay expanded (rows that come into view
        // from beyond the old limit were never shown, and start collapsed).
        let path: Vec<(String, bool)> = list.svc.rows()[2..5].iter().map(|r| (r.data.name.clone(), r.expanded)).collect();
        assert_eq!(path, [("path".to_owned(), true), ("[0]".to_owned(), true), ("x".to_owned(), false)]);
    }

    #[test]
    fn a_message_weighs_its_values_and_bytes() {
        let small = approx_bytes(&sample("a", 1.0, 0, 0));
        let large = approx_bytes(&sample("a", 1.0, 0, 1 << 20));
        assert!(small < 1024, "{small}");
        assert!(large - small >= 1 << 20, "{large}");
    }
}
