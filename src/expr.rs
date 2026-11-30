//! Conservative lexical checks for platform expressions, not a SQL parser.
//!
//! Only delimiters and quoting are checked. Functions, operators, types and
//! NULL semantics belong to the platform engine. SQL strings and opaque raw
//! nodes/steps are deliberately outside this check.

use serde_json::Value;

use crate::model::{node_supported, ptr_escape, Diag};

/// The first certain lexical error, with a zero-based UTF-8 byte offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxIssue {
    pub offset: usize,
    pub message: &'static str,
}

/// Shared with reference extraction so comment text cannot become a field
/// or table reference. The boolean distinguishes EOF from an open block.
pub(crate) fn comment_end(bytes: &[u8], start: usize) -> Option<(usize, bool)> {
    if bytes.get(start) == Some(&b'-') && bytes.get(start + 1) == Some(&b'-') {
        let mut i = start + 2;
        while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' { i += 1; }
        return Some((i, true));
    }
    if bytes.get(start) != Some(&b'/') || bytes.get(start + 1) != Some(&b'*') {
        return None;
    }
    let mut i = start + 2;
    let mut depth = 1;
    while i < bytes.len() && depth > 0 {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth -= 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    Some((i, depth == 0))
}

/// Check parentheses, bracket identifiers and single/double quoted strings.
/// Bracket identifiers support `]]`; strings support doubled quotes and
/// backslash escapes. Comment contents do not participate in balancing.
pub fn syntax_issue(expression: &str) -> Option<SyntaxIssue> {
    let bytes = expression.as_bytes();
    let mut parentheses = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some((end, closed)) = comment_end(bytes, i) {
            if !closed {
                return Some(SyntaxIssue { offset: i, message: "unterminated block comment" });
            }
            i = end;
            continue;
        }
        let start = i;
        match bytes[i] {
            b'\'' | b'"' => {
                let quote = bytes[i];
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                    } else if bytes[i] == quote {
                        if bytes.get(i + 1) == Some(&quote) {
                            i += 2;
                        } else {
                            i += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                if !closed {
                    return Some(SyntaxIssue { offset: start, message: "unterminated quoted string" });
                }
            }
            b'[' => {
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b']' {
                        if bytes.get(i + 1) == Some(&b']') {
                            i += 2;
                        } else {
                            i += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                if !closed {
                    return Some(SyntaxIssue { offset: start, message: "unterminated bracket identifier" });
                }
            }
            b']' => return Some(SyntaxIssue { offset: i, message: "unexpected closing bracket" }),
            b'(' => { parentheses.push(i); i += 1; }
            b')' => {
                if parentheses.pop().is_none() {
                    return Some(SyntaxIssue { offset: i, message: "unexpected closing parenthesis" });
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    parentheses.first().map(|offset| SyntaxIssue {
        offset: *offset,
        message: "unclosed parenthesis",
    })
}

fn inspect(value: Option<&Value>, path: String, spec: bool, diags: &mut Vec<Diag>) {
    let Some(expression) = value.and_then(Value::as_str) else { return };
    let Some(issue) = syntax_issue(expression) else { return };
    let message = format!("{} at UTF-8 byte {} (lexical check only)", issue.message, issue.offset);
    diags.push(if spec {
        Diag::spec(path, "err.exp.syntax", message)
    } else {
        Diag::wire(path, "warn.exp.syntax", "tblgen expression lexer", message)
    });
}

fn inspect_node(node: &Value, path: &str, spec: bool, diags: &mut Vec<Diag>) {
    if node.get("rawNode").is_some() { return; }
    let Some(ty) = node.get("type").and_then(Value::as_str) else { return };
    if !node_supported(ty) { return; }
    for key in ["fields", "originalFields"] {
        if let Some(fields) = node.get(key).and_then(Value::as_array) {
            for (index, field) in fields.iter().enumerate() {
                inspect(field.get("exp"), format!("{path}/{key}/{index}/exp"), spec, diags);
            }
        }
    }
    if ty == "Select" {
        if let Some(steps) = node.get("steps").and_then(Value::as_array) {
            for (index, step) in steps.iter().enumerate() {
                if step.get("rawStep").is_some() { continue; }
                let (expression, suffix) = match step.get("type").and_then(Value::as_str) {
                    Some("Filter") => (step.get("filter"), "filter"),
                    Some("AddField") => (step.pointer("/addField/exp"), "addField/exp"),
                    Some("TransformToCalculatedField") => (step.pointer("/transformFieldInfo/exp"), "transformFieldInfo/exp"),
                    _ => continue,
                };
                inspect(expression, format!("{path}/steps/{index}/{suffix}"), spec, diags);
            }
        }
    }
    if ty == "Join" {
        let config = if spec { node.get("config") } else { Some(node) };
        let Some(conditions) = config.and_then(|c| c.get("joinConditions")).and_then(Value::as_array) else { return };
        let prefix = if spec { format!("{path}/config/joinConditions") } else { format!("{path}/joinConditions") };
        for (index, condition) in conditions.iter().enumerate() {
            let condition_path = format!("{prefix}/{index}");
            inspect(condition.get("exp"), format!("{condition_path}/exp"), spec, diags);
            if let Some(clauses) = condition.get("clauses").and_then(Value::as_array) {
                for (clause_index, clause) in clauses.iter().enumerate() {
                    for key in ["leftExp", "rightExp", "exp"] {
                        inspect(clause.get(key), format!("{condition_path}/clauses/{clause_index}/{key}"), spec, diags);
                    }
                }
            }
        }
    }
}

pub(crate) fn check_spec_expressions(spec: &Value) -> Vec<Diag> {
    let mut diags = Vec::new();
    if let Some(nodes) = spec.get("nodes").and_then(Value::as_array) {
        for (index, node) in nodes.iter().enumerate() {
            inspect_node(node, &format!("/nodes/{index}"), true, &mut diags);
        }
    }
    diags
}

pub(crate) fn check_wire_expressions(wire: &Value) -> Vec<Diag> {
    let mut diags = Vec::new();
    if let Some(nodes) = wire.pointer("/dataFlow/nodes").and_then(Value::as_object) {
        for (key, node) in nodes {
            inspect_node(node, &format!("/dataFlow/nodes/{}", ptr_escape(key)), false, &mut diags);
        }
    }
    diags
}
