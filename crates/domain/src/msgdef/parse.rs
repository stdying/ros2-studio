//! Line-level parsing of msg/srv text into unresolved definitions.
//!
//! The grammar follows `rosidl_adapter`: one field (`type name [default]`) or constant
//! (`type NAME=value`) per line, `#` starts a comment, `---` separates the request and
//! response of a service. A full definition text (MCAP `ros2msg`, rosbag2, the Agent's
//! `GetTypeDefinition`) is the root definition followed by its dependencies, each after
//! a line of `=` and a `MSG: package/Type` header.

use std::collections::HashSet;

use super::error::{DefinitionError, SyntaxError};
use super::types::{is_identifier, Array, Constant, DefaultValue, ElementType, Primitive, TypeName, Value};

/// A line of text and its 1-based number in the whole text.
pub(crate) type Line<'a> = (usize, &'a str);

/// One definition of a full text: the root (`name` is `None`) or a dependency.
pub(crate) struct Segment<'a> {
    pub(crate) name: Option<TypeName>,
    /// The `MSG:` header line (1 for the root).
    pub(crate) line: usize,
    pub(crate) lines: Vec<Line<'a>>,
}

/// The element type of a field before nested messages are resolved.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum ParsedElement {
    Primitive(Primitive),
    String { wide: bool, bound: Option<u32> },
    Named(TypeName),
}

pub(crate) struct ParsedField {
    pub(crate) line: usize,
    pub(crate) name: String,
    pub(crate) element: ParsedElement,
    pub(crate) array: Option<Array>,
    pub(crate) default: Option<DefaultValue>,
}

/// A message definition whose nested types are still names.
pub(crate) struct ParsedMessage {
    pub(crate) name: TypeName,
    pub(crate) line: usize,
    pub(crate) fields: Vec<ParsedField>,
    pub(crate) constants: Vec<Constant>,
}

/// Splits a full definition text into the root definition and its dependencies.
pub(crate) fn split_segments(text: &str) -> Result<Vec<Segment<'_>>, DefinitionError> {
    let mut segments = vec![Segment { name: None, line: 1, lines: Vec::new() }];
    // Line number of a `====` line whose header has not been seen yet.
    let mut pending: Option<usize> = None;
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let trimmed = line.trim();
        if is_delimiter(trimmed) {
            if let Some(at) = pending {
                return Err(syntax(at, SyntaxError::MissingHeader));
            }
            pending = Some(number);
        } else if pending.is_some() {
            if trimmed.is_empty() {
                continue;
            }
            pending = None;
            let (format, rest) = trimmed.split_once(':').ok_or_else(|| syntax(number, SyntaxError::MissingHeader))?;
            match format.trim() {
                "MSG" => {}
                "IDL" | "SRV" | "ACTION" => return Err(DefinitionError::Unsupported { line: number, format: format.trim().to_owned() }),
                _ => return Err(syntax(number, SyntaxError::MissingHeader)),
            }
            let name = TypeName::parse(rest.trim()).ok_or_else(|| syntax(number, SyntaxError::InvalidType(rest.trim().to_owned())))?;
            segments.push(Segment { name: Some(name), line: number, lines: Vec::new() });
        } else if let Some(segment) = segments.last_mut() {
            segment.lines.push((number, line));
        }
    }
    match pending {
        Some(at) => Err(syntax(at, SyntaxError::MissingHeader)),
        None => Ok(segments),
    }
}

/// A line of only `=` (rosbag2 writes 80 of them).
fn is_delimiter(trimmed: &str) -> bool {
    trimmed.len() >= 10 && trimmed.bytes().all(|b| b == b'=')
}

/// Whether a line is the `---` service separator.
pub(crate) fn is_separator(line: &str) -> bool {
    strip_comment(line).trim() == "---"
}

/// Parses the lines of one message definition. Unqualified type names refer to `name`'s
/// package.
pub(crate) fn parse_message(name: TypeName, line: usize, lines: &[Line<'_>]) -> Result<ParsedMessage, DefinitionError> {
    let mut message = ParsedMessage { name, line, fields: Vec::new(), constants: Vec::new() };
    let mut names = HashSet::new();
    for &(number, text) in lines {
        let content = strip_comment(text).trim();
        if content.is_empty() {
            continue;
        }
        if content == "---" {
            return Err(syntax(number, SyntaxError::UnexpectedSeparator));
        }
        let item_name = parse_line(content, number, &mut message).map_err(|e| syntax(number, e))?;
        if !names.insert(item_name.clone()) {
            return Err(syntax(number, SyntaxError::DuplicateName(item_name)));
        }
    }
    Ok(message)
}

/// Parses one field or constant into `message`; returns its name.
fn parse_line(content: &str, number: usize, message: &mut ParsedMessage) -> Result<String, SyntaxError> {
    let (type_token, rest) = split_token(content);
    let rest = rest.trim_start();
    if rest.is_empty() {
        return Err(SyntaxError::MissingName);
    }
    let (element, array) = parse_type(type_token, message.name.package())?;

    // `TYPE NAME=value` (spaces around `=` allowed) is a constant; anything else a field.
    if let Some((name, value)) = rest.split_once('=').filter(|(name, _)| is_identifier(name.trim_end())) {
        let name = name.trim_end();
        let ty = match (element, array) {
            (ParsedElement::Primitive(p), None) => ElementType::Primitive(p),
            (ParsedElement::String { wide, bound }, None) => ElementType::String { wide, bound },
            _ => return Err(SyntaxError::InvalidConstantType(type_token.to_owned())),
        };
        let value = parse_scalar(&ty, value.trim(), type_token)?;
        message.constants.push(Constant { name: name.to_owned(), ty, value });
        return Ok(name.to_owned());
    }

    let (name, default) = split_token(rest);
    if !is_identifier(name) {
        return Err(SyntaxError::InvalidName(name.to_owned()));
    }
    let default = match default.trim() {
        "" => None,
        text => Some(parse_default(&element, array, text, type_token)?),
    };
    message.fields.push(ParsedField { line: number, name: name.to_owned(), element, array, default });
    Ok(name.to_owned())
}

/// Parses a type token: `float64`, `string<=10`, `Point`, `geometry_msgs/Point`, with an
/// optional `[]`, `[N]` or `[<=N]` suffix.
fn parse_type(token: &str, package: &str) -> Result<(ParsedElement, Option<Array>), SyntaxError> {
    let invalid = || SyntaxError::InvalidType(token.to_owned());
    let (base, array) = match token.strip_suffix(']') {
        Some(stripped) => {
            let open = stripped.rfind('[').ok_or_else(invalid)?;
            let size = &stripped[open + 1..];
            let array = if size.is_empty() {
                Array::Unbounded
            } else if let Some(bound) = size.strip_prefix("<=") {
                Array::Bounded(parse_size(bound).ok_or_else(|| SyntaxError::InvalidBound(token.to_owned()))?)
            } else {
                Array::Fixed(parse_size(size).ok_or_else(|| SyntaxError::InvalidBound(token.to_owned()))?)
            };
            (&stripped[..open], Some(array))
        }
        None => (token, None),
    };

    if let Some(p) = Primitive::from_name(base) {
        return Ok((ParsedElement::Primitive(p), array));
    }
    for (prefix, wide) in [("wstring", true), ("string", false)] {
        if let Some(bound) = base.strip_prefix(prefix) {
            let bound = match bound {
                "" => None,
                _ => Some(bound.strip_prefix("<=").and_then(parse_size).ok_or_else(|| SyntaxError::InvalidBound(token.to_owned()))?),
            };
            return Ok((ParsedElement::String { wide, bound }, array));
        }
    }
    let name = if base.contains('/') { TypeName::parse(base) } else { TypeName::new(package, base) };
    Ok((ParsedElement::Named(name.ok_or_else(invalid)?), array))
}

/// A positive decimal size that fits in `u32`.
fn parse_size(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&n| n > 0)
}

fn parse_default(element: &ParsedElement, array: Option<Array>, text: &str, token: &str) -> Result<DefaultValue, SyntaxError> {
    let ty = match element {
        ParsedElement::Primitive(p) => ElementType::Primitive(*p),
        ParsedElement::String { wide, bound } => ElementType::String { wide: *wide, bound: *bound },
        ParsedElement::Named(_) => return Err(SyntaxError::MessageDefault(token.to_owned())),
    };
    let Some(array) = array else {
        return Ok(DefaultValue::Scalar(parse_scalar(&ty, text, token)?));
    };
    let items = split_array(text).ok_or_else(|| SyntaxError::InvalidValue { ty: token.to_owned(), value: text.to_owned() })?;
    let fits = match array {
        Array::Fixed(n) => items.len() == n as usize,
        Array::Bounded(n) => items.len() <= n as usize,
        Array::Unbounded => true,
    };
    if !fits {
        return Err(SyntaxError::ArrayLength { ty: token.to_owned(), len: items.len() });
    }
    let values = items.into_iter().map(|item| parse_scalar(&ty, item, token)).collect::<Result<_, _>>()?;
    Ok(DefaultValue::Array(values))
}

/// Parses a constant or one default value of a primitive or string type.
fn parse_scalar(ty: &ElementType, text: &str, token: &str) -> Result<Value, SyntaxError> {
    let invalid = || SyntaxError::InvalidValue { ty: token.to_owned(), value: text.to_owned() };
    let p = match ty {
        ElementType::Primitive(p) => *p,
        ElementType::String { wide, bound } => {
            let value = unquote(text);
            // As CDR counts them: UTF-8 bytes, or UTF-16 code units for wstring.
            let len = if *wide { value.encode_utf16().count() } else { value.len() };
            return match bound {
                Some(bound) if len > *bound as usize => Err(SyntaxError::StringTooLong { bound: *bound, len }),
                _ => Ok(Value::String(value)),
            };
        }
        ElementType::Message(_) => return Err(SyntaxError::MessageDefault(token.to_owned())),
    };
    match p {
        Primitive::Bool => match text.to_ascii_lowercase().as_str() {
            "true" | "1" => Ok(Value::Bool(true)),
            "false" | "0" => Ok(Value::Bool(false)),
            _ => Err(invalid()),
        },
        Primitive::Float32 | Primitive::Float64 => {
            let v: f64 = text.parse().map_err(|_| invalid())?;
            let in_range = p == Primitive::Float64 || !v.is_finite() || v.abs() <= f64::from(f32::MAX);
            if in_range {
                Ok(Value::Float(v))
            } else {
                Err(invalid())
            }
        }
        Primitive::Int8 | Primitive::Int16 | Primitive::Int32 | Primitive::Int64 => {
            let v: i64 = text.parse().map_err(|_| invalid())?;
            let bits = 8 * p.size() as u32;
            let max = i64::MAX >> (64 - bits);
            if (-max - 1..=max).contains(&v) {
                Ok(Value::Int(v))
            } else {
                Err(invalid())
            }
        }
        Primitive::Byte | Primitive::Char | Primitive::UInt8 | Primitive::UInt16 | Primitive::UInt32 | Primitive::UInt64 => {
            let v: u64 = text.parse().map_err(|_| invalid())?;
            let bits = 8 * p.size() as u32;
            if v <= u64::MAX >> (64 - bits) {
                Ok(Value::UInt(v))
            } else {
                Err(invalid())
            }
        }
    }
}

/// Removes matching surrounding quotes and unescapes `\"`, `\'` and `\\`; unquoted text is
/// taken as is.
fn unquote(text: &str) -> String {
    let quoted = text.len() >= 2 && (text.starts_with('"') && text.ends_with('"') || text.starts_with('\'') && text.ends_with('\''));
    if !quoted {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text[1..text.len() - 1].chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(next @ ('"' | '\'' | '\\')) => out.push(next),
                Some(next) => {
                    out.push('\\');
                    out.push(next);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Splits `[a, "b,c", d]` into its items; `None` if not a well-formed array literal.
fn split_array(text: &str) -> Option<Vec<&str>> {
    let inner = text.strip_prefix('[')?.strip_suffix(']')?;
    if inner.trim().is_empty() {
        return Some(Vec::new());
    }
    let mut items = Vec::new();
    let mut start = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in inner.char_indices() {
        match quote {
            Some(q) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
            }
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ',' => {
                items.push(inner[start..i].trim());
                start = i + 1;
            }
            None => {}
        }
    }
    items.push(inner[start..].trim());
    (quote.is_none() && items.iter().all(|item| !item.is_empty())).then_some(items)
}

/// Cuts a line at the first `#` that is not inside a quoted value. A quote only opens a
/// value where one can start (after whitespace, `=`, `[` or `,`), so apostrophes in
/// unquoted text do not hide comments.
fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut previous = ' ';
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
            }
            None if c == '#' => return &line[..i],
            None if (c == '"' || c == '\'') && (previous.is_whitespace() || matches!(previous, '=' | '[' | ',')) => quote = Some(c),
            None => {}
        }
        previous = c;
    }
    line
}

/// Splits at the first whitespace: `("float64", " x 0")`.
fn split_token(text: &str) -> (&str, &str) {
    match text.find(char::is_whitespace) {
        Some(i) => (&text[..i], &text[i..]),
        None => (text, ""),
    }
}

fn syntax(line: usize, error: SyntaxError) -> DefinitionError {
    DefinitionError::Syntax { line, error }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<ParsedMessage, DefinitionError> {
        let lines: Vec<Line<'_>> = text.lines().enumerate().map(|(i, l)| (i + 1, l)).collect();
        parse_message(TypeName::parse("pkg/Test").unwrap(), 1, &lines)
    }

    fn default_of(text: &str) -> DefaultValue {
        parse(text).unwrap().fields.remove(0).default.unwrap()
    }

    #[test]
    fn fields_constants_and_comments() {
        let m = parse(
            "# A comment line\n\
             uint8 OK=0      # trailing comment\n\
             uint8 ERROR = 2\n\
             string NAME=\"a # not a comment\"\n\
             string BARE=don't # comment\n\
             \n\
             std_msgs/Header  header\n\
             Point[] points\n\
             geometry_msgs/msg/Pose pose\n\
             float64[9]   k   # fixed\n\
             int32[<=5] small\n\
             string<=10[<=3] names\n\
             wstring w\n",
        )
        .unwrap();
        let constants: Vec<_> = m.constants.iter().map(|c| (c.name.as_str(), c.value.clone())).collect();
        assert_eq!(
            constants,
            [
                ("OK", Value::UInt(0)),
                ("ERROR", Value::UInt(2)),
                ("NAME", Value::String("a # not a comment".into())),
                ("BARE", Value::String("don't".into())),
            ]
        );
        let fields: Vec<_> = m.fields.iter().map(|f| (f.line, f.name.as_str(), f.element.clone(), f.array)).collect();
        let named = |s: &str| ParsedElement::Named(TypeName::parse(s).unwrap());
        assert_eq!(
            fields,
            [
                (7, "header", named("std_msgs/Header"), None),
                (8, "points", named("pkg/Point"), Some(Array::Unbounded)),
                (9, "pose", named("geometry_msgs/Pose"), None),
                (10, "k", ParsedElement::Primitive(Primitive::Float64), Some(Array::Fixed(9))),
                (11, "small", ParsedElement::Primitive(Primitive::Int32), Some(Array::Bounded(5))),
                (12, "names", ParsedElement::String { wide: false, bound: Some(10) }, Some(Array::Bounded(3))),
                (13, "w", ParsedElement::String { wide: true, bound: None }, None),
            ]
        );
    }

    #[test]
    fn default_values() {
        assert_eq!(default_of("float64 w 1"), DefaultValue::Scalar(Value::Float(1.0)));
        assert_eq!(default_of("bool b false"), DefaultValue::Scalar(Value::Bool(false)));
        assert_eq!(default_of("int8 s -2"), DefaultValue::Scalar(Value::Int(-2)));
        assert_eq!(default_of("string s \"a=b, c\""), DefaultValue::Scalar(Value::String("a=b, c".into())));
        assert_eq!(default_of("string s 'it\\'s'"), DefaultValue::Scalar(Value::String("it's".into())));
        assert_eq!(default_of("string s bare text"), DefaultValue::Scalar(Value::String("bare text".into())));
        assert_eq!(default_of("int32[] a [1, -2,3]"), DefaultValue::Array(vec![Value::Int(1), Value::Int(-2), Value::Int(3)]));
        assert_eq!(default_of("uint8[2] a [0, 255]"), DefaultValue::Array(vec![Value::UInt(0), Value::UInt(255)]));
        assert_eq!(
            default_of("string[<=3] a [\"x,y\", 'z']"),
            DefaultValue::Array(vec![Value::String("x,y".into()), Value::String("z".into())])
        );
        assert_eq!(default_of("float32[] a []"), DefaultValue::Array(vec![]));
    }

    #[test]
    fn integer_ranges_follow_the_type() {
        assert!(parse("int8 A=-128\nint8 B=127\nuint64 C=18446744073709551615\nint64 D=-9223372036854775808").is_ok());
        for bad in ["int8 A=128", "int8 A=-129", "uint8 A=256", "uint8 A=-1", "char A=256", "uint16 A=65536", "int32 A=2147483648"] {
            assert!(matches!(parse(bad), Err(DefinitionError::Syntax { error: SyntaxError::InvalidValue { .. }, .. })), "{bad}");
        }
        assert!(parse("float32 A=1e39").is_err());
        assert!(parse("float64 A=1e39").is_ok());
    }

    #[test]
    fn full_texts_split_into_segments() {
        let text = "Point p\n\
                    ================================================================================\n\
                    MSG: pkg/Point\n\
                    float64 x\n";
        let segments = split_segments(text).unwrap();
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].lines, [(1, "Point p")]);
        assert_eq!(segments[1].name, TypeName::parse("pkg/Point"));
        assert_eq!((segments[1].line, segments[1].lines.as_slice()), (3, [(4, "float64 x")].as_slice()));
    }

    #[test]
    fn comment_stripping_respects_quotes() {
        assert_eq!(strip_comment("int32 x # c"), "int32 x ");
        assert_eq!(strip_comment("string S=\"#\" # c"), "string S=\"#\" ");
        assert_eq!(strip_comment("string S=don't # c"), "string S=don't ");
        assert_eq!(strip_comment("# \"x"), "");
    }
}
