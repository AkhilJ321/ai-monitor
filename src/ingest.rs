use serde_json::{Value, json};
use std::io::{self, BufRead, Read};

pub const MAX_LINE_BYTES: usize = 1024 * 1024;

pub struct Event {
    pub session: String,
    pub uuid: String,
    pub kind: String,
    pub sidechain: bool,
    pub message_id: Option<String>,
    pub usage: [Option<i64>; 4],
    pub tools: Vec<(String, String)>,
    pub results: Vec<(String, bool)>,
    pub metadata: String,
}

pub fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Retains at most one bounded line, including one byte for detecting overflow.
pub fn read_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<usize> {
    line.clear();
    let size = reader
        .take((MAX_LINE_BYTES + 1) as u64)
        .read_until(b'\n', line)?;
    if size > MAX_LINE_BYTES {
        return Err(invalid("line exceeds 1048576 bytes"));
    }
    if size != 0 && line.last() != Some(&b'\n') {
        return Err(invalid(
            "incomplete final line; imports require a newline after every record",
        ));
    }
    Ok(size)
}

fn text(value: &Value, name: &str, required: bool) -> io::Result<Option<String>> {
    match value.get(name) {
        None | Some(Value::Null) if !required => Ok(None),
        Some(Value::String(s))
            if !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control) =>
        {
            Ok(Some(s.clone()))
        }
        _ => Err(invalid(format!("invalid or missing {name}"))),
    }
}

fn required(value: &Value, name: &str) -> io::Result<String> {
    text(value, name, true)?.ok_or_else(|| invalid(format!("missing {name}")))
}

pub fn parse(line: &[u8]) -> io::Result<Option<Event>> {
    let value: Value = serde_json::from_slice(line)
        .map_err(|e| invalid(format!("invalid JSON at column {}", e.column())))?;
    if !value.is_object() {
        return Err(invalid("expected a JSON object"));
    }
    let kind = required(&value, "type")?;
    if kind != "user" && kind != "assistant" {
        return Ok(None);
    }
    let session = required(&value, "sessionId")?;
    let uuid = required(&value, "uuid")?;
    let parent = text(&value, "parentUuid", false)?;
    let agent = text(&value, "agentId", false)?;
    let sidechain = match value.get("isSidechain") {
        None => false,
        Some(Value::Bool(v)) => *v,
        _ => return Err(invalid("invalid isSidechain")),
    };
    let message = value
        .get("message")
        .filter(|m| m.is_object())
        .ok_or_else(|| invalid("invalid or missing message"))?;
    let message_id = text(message, "id", kind == "assistant")?;
    let role = text(message, "role", false)?;
    if role.as_deref().is_some_and(|r| r != kind) {
        return Err(invalid("message role does not match record type"));
    }
    let mut usage = [None; 4];
    if let Some(tokens) = message.get("usage").filter(|v| !v.is_null()) {
        if !tokens.is_object() || kind != "assistant" {
            return Err(invalid("invalid usage object"));
        }
        for (index, name) in [
            "input_tokens",
            "output_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]
        .iter()
        .enumerate()
        {
            if let Some(n) = tokens.get(name).filter(|v| !v.is_null()) {
                usage[index] = Some(
                    n.as_i64()
                        .filter(|n| *n >= 0)
                        .ok_or_else(|| invalid(format!("invalid {name}")))?,
                );
            }
        }
    }
    let mut tools = Vec::new();
    let mut results = Vec::new();
    match message.get("content") {
        Some(Value::String(_)) => {}
        Some(Value::Array(blocks)) => {
            for block in blocks {
                if !block.is_object() {
                    return Err(invalid("invalid message content block"));
                }
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_use") if kind == "assistant" => {
                        tools.push((required(block, "id")?, required(block, "name")?))
                    }
                    Some("tool_result") if kind == "user" => {
                        let is_error = match block.get("is_error") {
                            None => false,
                            Some(Value::Bool(v)) => *v,
                            _ => return Err(invalid("invalid tool result is_error")),
                        };
                        results.push((required(block, "tool_use_id")?, is_error));
                    }
                    Some("tool_use" | "tool_result") => {
                        return Err(invalid("tool block does not match record type"));
                    }
                    Some(_) => {}
                    None => return Err(invalid("invalid message content block type")),
                }
            }
        }
        _ => return Err(invalid("invalid or missing message content")),
    }
    // Sorting makes normalized metadata independent of content-block order.
    tools.sort();
    tools.dedup();
    results.sort();
    results.dedup();
    let metadata = json!({"parent":parent,"agent":agent,"sidechain":sidechain,"kind":kind,"message_id":message_id,"usage":usage,"tools":tools,"results":results}).to_string();
    Ok(Some(Event {
        session,
        uuid,
        kind,
        sidechain,
        message_id,
        usage,
        tools,
        results,
        metadata,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn bounds_reads_and_requires_complete_lines() {
        let mut cursor = Cursor::new(vec![b' '; MAX_LINE_BYTES * 3]);
        assert!(read_line(&mut cursor, &mut Vec::new()).is_err());
        assert_eq!(cursor.position(), (MAX_LINE_BYTES + 1) as u64);
        assert!(read_line(&mut &b"{}"[..], &mut Vec::new()).is_err());
        assert_eq!(read_line(&mut &b"{}\r\n"[..], &mut Vec::new()).unwrap(), 4);
    }

    #[test]
    fn rejects_missing_identity_and_invalid_tokens_without_payloads() {
        for line in [
            r#"{"type":"user","message":{"content":"SECRET"}}"#,
            r#"{"type":"assistant","sessionId":"s","uuid":"u","message":{"id":"m","content":[],"usage":{"input_tokens":-1}}}"#,
            r#"{"type":"assistant","sessionId":"s","uuid":"u","message":{"id":"m","content":[],"usage":{"input_tokens":1.5}}}"#,
        ] {
            assert!(
                !parse(line.as_bytes())
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("SECRET")
            );
        }
    }

    #[test]
    fn retains_only_metadata_and_explicitly_skips_unknown_types() {
        let event = parse(br#"{"type":"assistant","sessionId":"s","uuid":"u","cwd":"SECRET_PATH","message":{"id":"m","content":[{"type":"text","text":"SECRET_TEXT"},{"type":"tool_use","id":"t","name":"Read","input":{"path":"SECRET_FILE"}}]}}"#).unwrap().unwrap();
        assert!(!event.metadata.contains("SECRET"));
        assert_eq!(event.tools, vec![("t".into(), "Read".into())]);
        assert!(
            parse(br#"{"type":"future","secret":"SECRET"}"#)
                .unwrap()
                .is_none()
        );
    }
}
