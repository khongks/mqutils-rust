//! Formatted views of a message body, as rfhutil's Data Format choices: XML indented, XML
//! "parsed" into ESQL-like paths, JSON indented, and FIX one field per line. They read the body
//! as text (already decoded from its CCSID) and only show it: the data is not changed.

use std::fmt::Write as _;

use quick_xml::events::Event;
use quick_xml::reader::Reader;

/// Deeper nesting is refused rather than formatted.
const MAX_DEPTH: usize = 1000;
const INDENT: &str = "  ";

/// A parsed XML document, kept as written apart from whitespace between elements.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Element {
        name: String,
        /// The attributes as written in the start tag, for the XML view.
        raw_attrs: String,
        /// The attributes' names and unescaped values, for the parsed view.
        attrs: Vec<(String, String)>,
        children: Vec<Node>,
    },
    /// Character data, entities resolved, trimmed.
    Text(String),
    CData(String),
    Comment(String),
    /// A processing instruction or the XML declaration, without `<?` and `?>`.
    Pi(String),
    DocType(String),
}

/// An element's start tag: its name, its attributes as written, and their names and values.
type Tag = (String, String, Vec<(String, String)>);

/// "line L, column C" of a byte offset.
fn position(text: &str, offset: usize) -> String {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    format!("line {line}, column {column}")
}

fn parse_xml(text: &str) -> Result<Vec<Node>, String> {
    let text = text.trim_start_matches('\u{FEFF}');
    if !text.trim_start().starts_with('<') {
        return Err("Not XML: the data does not start with '<'.".into());
    }
    let mut reader = Reader::from_str(text);
    reader.config_mut().check_end_names = true;
    // The open elements, each with its children so far; the bottom holds the top level.
    let mut stack: Vec<(Option<Tag>, Vec<Node>)> = vec![(None, Vec::new())];
    let mut pending = String::new();
    let flush = |pending: &mut String, children: &mut Vec<Node>| {
        let t = pending.trim();
        if !t.is_empty() {
            children.push(Node::Text(t.to_string()));
        }
        pending.clear();
    };
    let err = |reader: &Reader<&[u8]>, e: &dyn std::fmt::Display| {
        format!(
            "Not well-formed XML at {}: {e}.",
            position(text, reader.error_position() as usize)
        )
    };
    let start =
        |reader: &Reader<&[u8]>, e: &quick_xml::events::BytesStart| -> Result<Tag, String> {
            let name = e.name().as_ref().to_string();
            let raw = e.attributes_raw().trim().to_string();
            let mut attrs = Vec::new();
            for a in e.attributes() {
                let a = a.map_err(|x| err(reader, &x))?;
                let value = a
                    .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .map_err(|x| err(reader, &x))?;
                attrs.push((a.key.as_ref().to_string(), value.into_owned()));
            }
            Ok((name, raw, attrs))
        };
    loop {
        let event = reader.read_event().map_err(|e| err(&reader, &e))?;
        let children = &mut stack.last_mut().expect("top level").1;
        match event {
            Event::Text(t) => pending.push_str(&t.xml10_content()),
            Event::GeneralRef(r) => {
                let resolved = match r.resolve_char_ref().map_err(|e| err(&reader, &e))? {
                    Some(c) => c.to_string(),
                    None => {
                        let name = r.xml10_content();
                        match quick_xml::escape::resolve_predefined_entity(&name) {
                            Some(s) => s.to_string(),
                            // An entity from a DTD: shown as written.
                            None => format!("&{name};"),
                        }
                    }
                };
                pending.push_str(&resolved);
            }
            other => {
                flush(&mut pending, children);
                match other {
                    Event::Start(e) => {
                        if stack.len() > MAX_DEPTH {
                            return Err(format!("XML nested more than {MAX_DEPTH} deep."));
                        }
                        let element = start(&reader, &e)?;
                        stack.push((Some(element), Vec::new()));
                    }
                    Event::Empty(e) => {
                        let (name, raw_attrs, attrs) = start(&reader, &e)?;
                        children.push(Node::Element {
                            name,
                            raw_attrs,
                            attrs,
                            children: Vec::new(),
                        });
                    }
                    Event::End(_) => {
                        let (element, kids) = stack.pop().expect("an open element");
                        let (name, raw_attrs, attrs) = element.expect("checked by the reader");
                        stack.last_mut().expect("top level").1.push(Node::Element {
                            name,
                            raw_attrs,
                            attrs,
                            children: kids,
                        });
                    }
                    Event::CData(c) => children.push(Node::CData(c.xml10_content().into_owned())),
                    Event::Comment(c) => {
                        children.push(Node::Comment(c.xml10_content().trim().to_string()))
                    }
                    Event::Decl(d) => children.push(Node::Pi(d.as_ref().trim().to_string())),
                    Event::PI(p) => children.push(Node::Pi(p.as_ref().trim().to_string())),
                    Event::DocType(d) => {
                        children.push(Node::DocType(d.xml10_content().trim().to_string()))
                    }
                    Event::Eof => break,
                    Event::Text(_) | Event::GeneralRef(_) => unreachable!(),
                }
            }
        }
    }
    if stack.len() > 1 {
        let open: Vec<String> = stack[1..]
            .iter()
            .filter_map(|(e, _)| e.as_ref().map(|(n, _, _)| format!("<{n}>")))
            .collect();
        return Err(format!(
            "Not well-formed XML: the data ends inside {}.",
            open.join(" ")
        ));
    }
    let top = stack.pop().expect("top level").1;
    let elements = top
        .iter()
        .filter(|n| matches!(n, Node::Element { .. }))
        .count();
    if elements != 1 || top.iter().any(|n| matches!(n, Node::Text(_))) {
        return Err(format!(
            "Not well-formed XML: a document has one root element, and this has {elements}{}.",
            if top.iter().any(|n| matches!(n, Node::Text(_))) {
                " and text outside it"
            } else {
                ""
            }
        ));
    }
    Ok(top)
}

fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The XML indented: one element per line, an element holding only text on one line.
/// Comments, processing instructions and the DOCTYPE are kept.
pub fn xml(text: &str) -> Result<String, String> {
    fn write(out: &mut String, node: &Node, depth: usize) {
        let pad = INDENT.repeat(depth);
        match node {
            Node::Element {
                name,
                raw_attrs,
                children,
                ..
            } => {
                let attrs = if raw_attrs.is_empty() {
                    String::new()
                } else {
                    format!(" {raw_attrs}")
                };
                match children.as_slice() {
                    [] => {
                        let _ = writeln!(out, "{pad}<{name}{attrs}/>");
                    }
                    [Node::Text(t)] => {
                        let _ = writeln!(out, "{pad}<{name}{attrs}>{}</{name}>", escape_text(t));
                    }
                    kids => {
                        let _ = writeln!(out, "{pad}<{name}{attrs}>");
                        for k in kids {
                            write(out, k, depth + 1);
                        }
                        let _ = writeln!(out, "{pad}</{name}>");
                    }
                }
            }
            Node::Text(t) => {
                let _ = writeln!(out, "{pad}{}", escape_text(t));
            }
            Node::CData(c) => {
                let _ = writeln!(out, "{pad}<![CDATA[{c}]]>");
            }
            Node::Comment(c) => {
                let _ = writeln!(out, "{pad}<!-- {c} -->");
            }
            Node::Pi(p) => {
                let _ = writeln!(out, "{pad}<?{p}?>");
            }
            Node::DocType(d) => {
                let _ = writeln!(out, "{pad}<!DOCTYPE {d}>");
            }
        }
    }
    let mut out = String::new();
    for node in parse_xml(text)? {
        write(&mut out, &node, 0);
    }
    Ok(out.trim_end().to_string())
}

/// The XML as rfhutil's "parsed" view shows it, like the ESQL that would build it: a line per
/// value, `Root.Child.Name='value'`, attributes as `Root.Child.(XML.attr)name='value'`, and
/// `=''` for an empty element. Quotes in values are doubled, as in ESQL; line breaks and tabs
/// become spaces. Comments, processing instructions and the DOCTYPE are left out.
pub fn parsed(text: &str) -> Result<String, String> {
    fn quote(s: &str) -> String {
        format!(
            "'{}'",
            s.replace(['\r', '\n', '\t'], " ").replace('\'', "''")
        )
    }
    fn write(out: &mut String, node: &Node, path: &str) {
        let Node::Element {
            name,
            attrs,
            children,
            ..
        } = node
        else {
            return;
        };
        let path = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}.{name}")
        };
        for (k, v) in attrs {
            let _ = writeln!(out, "{path}.(XML.attr){k}={}", quote(v));
        }
        let text: Vec<&str> = children
            .iter()
            .filter_map(|c| match c {
                Node::Text(t) | Node::CData(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let has_elements = children.iter().any(|c| matches!(c, Node::Element { .. }));
        if !text.is_empty() {
            let _ = writeln!(out, "{path}={}", quote(&text.join(" ")));
        } else if !has_elements {
            let _ = writeln!(out, "{path}=''");
        }
        for c in children {
            write(out, c, &path);
        }
    }
    let mut out = String::new();
    for node in parse_xml(text)? {
        write(&mut out, &node, "");
    }
    Ok(out.trim_end().to_string())
}

/// The JSON indented, two spaces a level. Keys keep their order and numbers and strings are
/// copied as written; only whitespace changes. Fails, saying where, on anything that is not
/// one JSON value.
pub fn json(text: &str) -> Result<String, String> {
    let src = text.trim_start_matches('\u{FEFF}');
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len() + src.len() / 4);
    let mut at = 0;
    // Open containers: b'{' or b'[', and whether anything is in them yet.
    let mut open: Vec<(u8, bool)> = Vec::new();
    let fail = |at: usize, what: &str| -> String {
        format!("Not valid JSON at {}: {what}.", position(src, at))
    };
    let skip_ws = |at: &mut usize| {
        while *at < bytes.len() && matches!(bytes[*at], b' ' | b'\t' | b'\n' | b'\r') {
            *at += 1;
        }
    };
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        out.push_str(&INDENT.repeat(depth));
    };
    // Expecting a value (true), or what follows one (false).
    let mut want_value = true;
    loop {
        skip_ws(&mut at);
        if want_value {
            let Some(&b) = bytes.get(at) else {
                return Err(fail(at, "the data ends where a value should be"));
            };
            match b {
                b'{' | b'[' => {
                    if open.len() >= MAX_DEPTH {
                        return Err(format!("JSON nested more than {MAX_DEPTH} deep."));
                    }
                    out.push(b as char);
                    at += 1;
                    skip_ws(&mut at);
                    let close = if b == b'{' { b'}' } else { b']' };
                    if bytes.get(at) == Some(&close) {
                        out.push(close as char);
                        at += 1;
                        want_value = false;
                        continue;
                    }
                    open.push((b, false));
                    newline(&mut out, open.len());
                    if b == b'{' {
                        at = json_key(src, at, &mut out, &fail)?;
                    }
                    continue;
                }
                b'"' => {
                    let end = json_string(src, at, &fail)?;
                    out.push_str(&src[at..end]);
                    at = end;
                }
                b'-' | b'0'..=b'9' => {
                    let end = json_number(src, at, &fail)?;
                    out.push_str(&src[at..end]);
                    at = end;
                }
                _ => {
                    let word = ["true", "false", "null"]
                        .into_iter()
                        .find(|w| src[at..].starts_with(w))
                        .ok_or_else(|| fail(at, "expected a value"))?;
                    out.push_str(word);
                    at += word.len();
                }
            }
            want_value = false;
            continue;
        }
        // After a value: a comma, the end of its container, or the end of the data.
        let Some(&(kind, _)) = open.last() else {
            if at < bytes.len() {
                return Err(fail(at, "more data after the JSON value"));
            }
            break;
        };
        let close = if kind == b'{' { b'}' } else { b']' };
        match bytes.get(at) {
            Some(b',') => {
                out.push(',');
                at += 1;
                newline(&mut out, open.len());
                if kind == b'{' {
                    skip_ws(&mut at);
                    at = json_key(src, at, &mut out, &fail)?;
                }
                want_value = true;
            }
            Some(&c) if c == close => {
                open.pop();
                newline(&mut out, open.len());
                out.push(c as char);
                at += 1;
            }
            Some(_) => {
                return Err(fail(at, &format!("expected ',' or '{}'", close as char)));
            }
            None => {
                return Err(fail(
                    at,
                    &format!("the data ends before '{}'", close as char),
                ));
            }
        }
    }
    Ok(out)
}

/// Writes `"key": ` and returns where its value starts.
fn json_key(
    src: &str,
    at: usize,
    out: &mut String,
    fail: &dyn Fn(usize, &str) -> String,
) -> Result<usize, String> {
    if src.as_bytes().get(at) != Some(&b'"') {
        return Err(fail(at, "expected a key in double quotes"));
    }
    let end = json_string(src, at, fail)?;
    out.push_str(&src[at..end]);
    let mut at = end;
    while matches!(src.as_bytes().get(at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        at += 1;
    }
    if src.as_bytes().get(at) != Some(&b':') {
        return Err(fail(at, "expected ':' after the key"));
    }
    out.push_str(": ");
    Ok(at + 1)
}

/// The end of the string starting at `at` (just past its closing quote).
fn json_string(
    src: &str,
    at: usize,
    fail: &dyn Fn(usize, &str) -> String,
) -> Result<usize, String> {
    let bytes = src.as_bytes();
    let mut i = at + 1;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'"' => return Ok(i + 1),
            b'\\' => match bytes.get(i + 1) {
                Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => i += 2,
                Some(b'u')
                    if bytes
                        .get(i + 2..i + 6)
                        .is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit)) =>
                {
                    i += 6
                }
                _ => return Err(fail(i, "a bad escape in a string")),
            },
            0..=0x1F => return Err(fail(i, "a control character in a string")),
            _ => i += 1,
        }
    }
    Err(fail(at, "a string that is not closed"))
}

/// The end of the number starting at `at`.
fn json_number(
    src: &str,
    at: usize,
    fail: &dyn Fn(usize, &str) -> String,
) -> Result<usize, String> {
    let bytes = src.as_bytes();
    let digits = |i: &mut usize| {
        let start = *i;
        while bytes.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i > start
    };
    let mut i = at;
    if bytes[i] == b'-' {
        i += 1;
    }
    if bytes.get(i) == Some(&b'0') {
        i += 1;
    } else if !digits(&mut i) {
        return Err(fail(at, "a bad number"));
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        if !digits(&mut i) {
            return Err(fail(at, "a bad number"));
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !digits(&mut i) {
            return Err(fail(at, "a bad number"));
        }
    }
    Ok(i)
}

/// FIX's field separator, SOH (0x01).
const SOH: char = '\u{1}';

/// A FIX message, one `tag=value` field per line, as rfhutil shows it, with the tag's name in
/// brackets.
/// Fields are separated by SOH; a message written with `|` instead (as in logs) is read too.
/// BodyLength (9) and CheckSum (10) are checked.
pub fn fix(text: &str) -> Result<String, String> {
    let sep = if text.contains(SOH) {
        SOH
    } else if text.starts_with("8=FIX") && text.contains('|') {
        '|'
    } else {
        return Err(
            "Not FIX: fields are tag=value, separated by SOH (0x01), and a message starts with \
             8=FIX."
                .into(),
        );
    };
    let mut fields = Vec::new();
    // Byte offsets of each field's start, for the length and checksum.
    let mut offset = 0;
    for part in text.split(sep) {
        let start = offset;
        offset += part.len() + sep.len_utf8();
        let part = part.trim_matches(['\r', '\n']);
        if part.is_empty() {
            continue;
        }
        let (tag, value) = part
            .split_once('=')
            .filter(|(t, _)| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| format!("Not FIX: '{part}' is not a tag=value field."))?;
        fields.push((tag.to_string(), value.to_string(), start));
    }
    let mut out = String::new();
    for (tag, value, start) in &fields {
        let field = format!("{tag}={value}");
        let mut name = fix_tag_name(tag).unwrap_or("").to_string();
        if tag == "35"
            && let Some(kind) = fix_msg_type(value)
        {
            name = format!("{name}: {kind}");
        }
        if tag == "9"
            && let Ok(n) = value.parse::<usize>()
        {
            // From after this field to the start of the CheckSum field.
            let body_start = start + field.len() + sep.len_utf8();
            if let Some((_, _, sum_at)) = fields.iter().find(|(t, _, _)| t == "10") {
                let actual = sum_at.saturating_sub(body_start);
                if actual != n {
                    name = format!("{name}: {actual} bytes, not {n}");
                }
            }
        }
        if tag == "10" && sep == SOH {
            let sum = text.as_bytes()[..*start]
                .iter()
                .fold(0u32, |s, &b| s + u32::from(b))
                % 256;
            if value.parse::<u32>().ok() != Some(sum) {
                name = format!("{name}: should be {sum:03}");
            }
        }
        let line = if name.is_empty() {
            field
        } else {
            format!("{field}  ({name})")
        };
        let _ = writeln!(out, "{}", line.trim_end());
    }
    Ok(out.trim_end().to_string())
}

/// Names of common FIX tags (FIX 4.2–4.4 and FIXT session fields).
fn fix_tag_name(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "1" => "Account",
        "6" => "AvgPx",
        "7" => "BeginSeqNo",
        "8" => "BeginString",
        "9" => "BodyLength",
        "10" => "CheckSum",
        "11" => "ClOrdID",
        "14" => "CumQty",
        "15" => "Currency",
        "16" => "EndSeqNo",
        "17" => "ExecID",
        "18" => "ExecInst",
        "20" => "ExecTransType",
        "21" => "HandlInst",
        "22" => "SecurityIDSource",
        "31" => "LastPx",
        "32" => "LastQty",
        "34" => "MsgSeqNum",
        "35" => "MsgType",
        "36" => "NewSeqNo",
        "37" => "OrderID",
        "38" => "OrderQty",
        "39" => "OrdStatus",
        "40" => "OrdType",
        "41" => "OrigClOrdID",
        "43" => "PossDupFlag",
        "44" => "Price",
        "45" => "RefSeqNum",
        "48" => "SecurityID",
        "49" => "SenderCompID",
        "50" => "SenderSubID",
        "52" => "SendingTime",
        "54" => "Side",
        "55" => "Symbol",
        "56" => "TargetCompID",
        "57" => "TargetSubID",
        "58" => "Text",
        "59" => "TimeInForce",
        "60" => "TransactTime",
        "63" => "SettlType",
        "64" => "SettlDate",
        "75" => "TradeDate",
        "97" => "PossResend",
        "98" => "EncryptMethod",
        "99" => "StopPx",
        "100" => "ExDestination",
        "102" => "CxlRejReason",
        "103" => "OrdRejReason",
        "108" => "HeartBtInt",
        "110" => "MinQty",
        "112" => "TestReqID",
        "115" => "OnBehalfOfCompID",
        "122" => "OrigSendingTime",
        "123" => "GapFillFlag",
        "126" => "ExpireTime",
        "128" => "DeliverToCompID",
        "141" => "ResetSeqNumFlag",
        "150" => "ExecType",
        "151" => "LeavesQty",
        "167" => "SecurityType",
        "207" => "SecurityExchange",
        "262" => "MDReqID",
        "263" => "SubscriptionRequestType",
        "264" => "MarketDepth",
        "268" => "NoMDEntries",
        "269" => "MDEntryType",
        "270" => "MDEntryPx",
        "271" => "MDEntrySize",
        "371" => "RefTagID",
        "372" => "RefMsgType",
        "373" => "SessionRejectReason",
        "434" => "CxlRejResponseTo",
        "553" => "Username",
        "554" => "Password",
        "1128" => "ApplVerID",
        "1137" => "DefaultApplVerID",
        _ => return None,
    })
}

/// Names of common FIX message types (tag 35).
fn fix_msg_type(value: &str) -> Option<&'static str> {
    Some(match value {
        "0" => "Heartbeat",
        "1" => "TestRequest",
        "2" => "ResendRequest",
        "3" => "Reject",
        "4" => "SequenceReset",
        "5" => "Logout",
        "8" => "ExecutionReport",
        "9" => "OrderCancelReject",
        "A" => "Logon",
        "D" => "NewOrderSingle",
        "F" => "OrderCancelRequest",
        "G" => "OrderCancelReplaceRequest",
        "H" => "OrderStatusRequest",
        "V" => "MarketDataRequest",
        "W" => "MarketDataSnapshotFullRefresh",
        "X" => "MarketDataIncrementalRefresh",
        "j" => "BusinessMessageReject",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORDER: &str = "<?xml version=\"1.0\"?><!-- an order --><order id=\"42\" \
                         status='new'><item sku=\"A&amp;1\">Widget &lt;blue&gt;</item><note/>\
                         <qty>3</qty><text>it's <![CDATA[<raw>]]></text></order>";

    #[test]
    fn xml_is_indented() {
        assert_eq!(
            xml(ORDER).unwrap(),
            "<?xml version=\"1.0\"?>\n\
             <!-- an order -->\n\
             <order id=\"42\" status='new'>\n  \
               <item sku=\"A&amp;1\">Widget &lt;blue&gt;</item>\n  \
               <note/>\n  \
               <qty>3</qty>\n  \
               <text>\n    \
                 it's\n    \
                 <![CDATA[<raw>]]>\n  \
               </text>\n\
             </order>"
        );
    }

    #[test]
    fn xml_parsed_as_esql_paths() {
        assert_eq!(
            parsed(ORDER).unwrap(),
            "order.(XML.attr)id='42'\n\
             order.(XML.attr)status='new'\n\
             order.item.(XML.attr)sku='A&1'\n\
             order.item='Widget <blue>'\n\
             order.note=''\n\
             order.qty='3'\n\
             order.text='it''s <raw>'"
        );
    }

    #[test]
    fn xml_errors_say_where() {
        let e = xml("<a>\n  <b></c>\n</a>").unwrap_err();
        assert!(e.contains("line 2"), "{e}");
        assert!(xml("<a><b></b>").unwrap_err().contains("ends inside <a>"));
        assert!(xml("<a/><b/>").unwrap_err().contains("one root element"));
        assert!(xml("hello").unwrap_err().contains("does not start"));
        assert_eq!(xml("\u{FEFF}<a>&#233;&#x41;</a>").unwrap(), "<a>éA</a>");
    }

    #[test]
    fn json_is_indented_as_written() {
        let src = r#"{"b":1.50,"a":[true,null,{},[]],"s":"x\"yé","n":-0.1e+5,"o":{"k":"v"}}"#;
        assert_eq!(
            json(src).unwrap(),
            "{\n  \"b\": 1.50,\n  \"a\": [\n    true,\n    null,\n    {},\n    []\n  ],\n  \
             \"s\": \"x\\\"yé\",\n  \"n\": -0.1e+5,\n  \"o\": {\n    \"k\": \"v\"\n  }\n}"
        );
        assert_eq!(json(" 42 ").unwrap(), "42");
        assert_eq!(json("[ ]").unwrap(), "[]");
    }

    #[test]
    fn json_errors_say_where() {
        let e = json("{\n  \"a\": 1,\n  \"b\" 2\n}").unwrap_err();
        assert!(e.contains("line 3, column 7") && e.contains("':'"), "{e}");
        assert!(json("[1,]").unwrap_err().contains("expected a value"));
        assert!(json("[1 2]").unwrap_err().contains("expected ',' or ']'"));
        assert!(json("{\"a\":1").unwrap_err().contains("ends before '}'"));
        assert!(json("01").unwrap_err().contains("more data"));
        assert!(json("\"a\nb\"").unwrap_err().contains("control character"));
        assert!(json("{a:1}").unwrap_err().contains("double quotes"));
        assert!(json("").unwrap_err().contains("ends where a value"));
        assert!(
            json("[".repeat(2000).as_str())
                .unwrap_err()
                .contains("nested")
        );
    }

    /// A FIX message with a correct BodyLength and CheckSum.
    fn fix_message(body: &[&str]) -> String {
        let body: String = body.iter().map(|f| format!("{f}\u{1}")).collect();
        let head = format!("8=FIX.4.2\u{1}9={}\u{1}", body.len());
        let sum = (head.clone() + &body).bytes().map(u32::from).sum::<u32>() % 256;
        format!("{head}{body}10={sum:03}\u{1}")
    }

    #[test]
    fn fix_fields_with_names_and_checks() {
        let m = fix_message(&["35=D", "49=BUY", "56=SELL", "55=IBM", "38=100", "9999=x"]);
        let out = fix(&m).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 9);
        assert_eq!(lines[0], "8=FIX.4.2  (BeginString)");
        assert_eq!(lines[1], "9=41  (BodyLength)");
        assert_eq!(lines[2], "35=D  (MsgType: NewOrderSingle)");
        assert_eq!(lines[7], "9999=x");
        assert!(lines[8].ends_with("  (CheckSum)"), "{}", lines[8]);
        // A wrong checksum and length are pointed out.
        let bad = m.replace("38=100", "38=1000");
        let out = fix(&bad).unwrap();
        assert!(out.contains("BodyLength: 42 bytes, not 41"), "{out}");
        assert!(out.contains("CheckSum: should be"), "{out}");
        // Logged with '|'.
        assert!(fix("8=FIX.4.4|35=0|").unwrap().contains("Heartbeat"));
        assert!(fix("hello").is_err());
        assert!(
            fix("8=FIX.4.2\u{1}oops\u{1}")
                .unwrap_err()
                .contains("'oops'")
        );
    }
}
