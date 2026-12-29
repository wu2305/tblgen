use std::collections::HashSet;

use serde_json::Value;

use super::err;
use crate::model::{cite, field_eq, has_exp, skipped_field, Diag};

fn nonempty<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn names(node: &Value) -> HashSet<String> {
    node.get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|f| nonempty(f, "name").map(str::to_uppercase))
        .collect()
}

fn hidden(f: &Value) -> bool {
    f.get("hidden").and_then(Value::as_bool).unwrap_or(false)
}

fn bracket_token(s: &str, pos: usize) -> Option<(String, usize)> {
    let b = s.as_bytes();
    if b.get(pos) != Some(&b'[') {
        return None;
    }
    let mut name = String::new();
    let mut start = pos + 1;
    let mut j = start;
    while j < b.len() {
        if b[j] == b']' {
            if j + 1 < b.len() && b[j + 1] == b']' {
                name.push_str(&s[start..j + 1]);
                j += 2;
                start = j;
                continue;
            }
            name.push_str(&s[start..j]);
            return Some((name, j + 1));
        }
        j += 1;
    }
    None
}

/// Parse exactly `[alias].[field]`, including whitespace around the dot and
/// the platform's `]]` escape inside bracketed identifiers.
pub(super) fn parse_qualified(input: &str) -> Option<(String, String)> {
    let (alias, mut pos) = bracket_token(input, 0)?;
    while input
        .as_bytes()
        .get(pos)
        .is_some_and(u8::is_ascii_whitespace)
    {
        pos += 1;
    }
    if input.as_bytes().get(pos) != Some(&b'.') {
        return None;
    }
    pos += 1;
    while input
        .as_bytes()
        .get(pos)
        .is_some_and(u8::is_ascii_whitespace)
    {
        pos += 1;
    }
    let (field, end) = bracket_token(input, pos)?;
    if input[end..].trim().is_empty() {
        Some((alias, field))
    } else {
        None
    }
}

fn qualified_has_dot_whitespace(input: &str) -> bool {
    let Some((_, mut pos)) = bracket_token(input, 0) else {
        return false;
    };
    let before_dot = pos;
    while input
        .as_bytes()
        .get(pos)
        .is_some_and(u8::is_ascii_whitespace)
    {
        pos += 1;
    }
    if pos != before_dot {
        return true;
    }
    if input.as_bytes().get(pos) != Some(&b'.') {
        return false;
    }
    pos += 1;
    let after_dot = pos;
    while input
        .as_bytes()
        .get(pos)
        .is_some_and(u8::is_ascii_whitespace)
    {
        pos += 1;
    }
    pos != after_dot
}

fn effective_alias(key: &str, node: &Value) -> String {
    nonempty(node, "alias")
        .map(str::to_string)
        .unwrap_or_else(|| key.to_string())
}

fn generated_col_to_row_headers(node: &Value) -> HashSet<String> {
    node.pointer("/colToRowInfo/headers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_uppercase)
        .collect()
}

/// Validate direct upstream reads in the primary fields array. Explicit
/// inputField is execution evidence for the node types using this helper.
/// When `implicit` is true, a missing inputField falls back to the output
/// name, matching Join-style resolution.
pub(super) fn check_direct_inputs(
    diags: &mut Vec<Diag>,
    nodes_obj: &serde_json::Map<String, Value>,
    node_key: &str,
    node: &Value,
    base: &str,
    inputs: &[String],
    implicit: bool,
) {
    let source = format!("{} direct projection input resolution", cite::DATAFLOW_CTX);
    let node_type = node.get("type").and_then(Value::as_str).unwrap_or("");
    let generated_headers = generated_col_to_row_headers(node);
    let Some(fields) = node.get("fields").and_then(Value::as_array) else {
        return;
    };

    for (i, f) in fields.iter().enumerate() {
        if hidden(f) || skipped_field(f) || has_exp(f) {
            continue;
        }
        let explicit = nonempty(f, "inputField");
        let name = nonempty(f, "name").unwrap_or("");

        // A ColToRow header is born by the pivot itself. An explicit identity
        // inputField on that generated column is accepted by the server; the
        // header name is not an upstream candidate for any other field.
        if node_type == "ColToRow"
            && explicit.is_some_and(|v| field_eq(v, name))
            && generated_headers.contains(&name.to_uppercase())
        {
            continue;
        }

        let raw_want = match explicit {
            Some(v) => v,
            None if implicit && !name.is_empty() => name,
            _ => continue,
        };
        let qualified = parse_qualified(raw_want);
        let (qualifier, want) = qualified
            .as_ref()
            .map(|(a, f)| (Some(a.as_str()), f.as_str()))
            .unwrap_or((None, raw_want));
        let want_node = nonempty(f, "inputNode");

        // Query field keys are exact uppercase strings. A qualified reference
        // with whitespace around the dot is normalized by the Join loader only
        // when inputNode is blank; with any nonblank inputNode the loader keeps
        // the original text, so it cannot match the canonical generated
        // `[alias].[field]` query-field key.
        if node_type == "Join"
            && qualifier.is_some()
            && want_node.is_some()
            && qualified_has_dot_whitespace(raw_want)
        {
            diags.push(err(
                format!("{}/fields/{}/inputField", base, i),
                "field.inputField.missing",
                &source,
                format!(
                    "Join node {:?} field {:?} uses qualified inputField {:?} with whitespace around the dot; a nonblank inputNode prevents the Join loader from normalizing it to the canonical query-field key",
                    node_key, name, raw_want
                ),
            ));
            continue;
        }

        // inputNode names the effective runtime alias. When alias is present,
        // the node map key is not an accepted alternative.
        let mut input_node_matches = 0usize;
        if qualifier.is_none() {
            if let Some(wn) = want_node {
                for input in inputs {
                    if let Some(pred) = nodes_obj.get(input) {
                        if field_eq(&effective_alias(input, pred), wn) {
                            input_node_matches += 1;
                        }
                    }
                }
                if input_node_matches == 0 && !inputs.is_empty() {
                    diags.push(err(
                        format!("{}/fields/{}/inputNode", base, i),
                        "field.inputNode.missing",
                        &source,
                        format!(
                            "{} node {:?} field {:?} uses inputNode {:?}, but no predecessor has that effective alias",
                            node_type, node_key, name, wn
                        ),
                    ));
                    continue;
                }
            }
        }

        let mut candidates = 0usize;
        let mut match_count = 0usize;
        let mut unproven = false;
        let mut discarded_match = false;
        for (index, input) in inputs.iter().enumerate() {
            let Some(pred) = nodes_obj.get(input) else {
                continue;
            };
            let alias = effective_alias(input, pred);
            if let Some(q) = qualifier {
                if !field_eq(&alias, q) {
                    continue;
                }
            } else if let Some(wn) = want_node {
                if !field_eq(&alias, wn) {
                    continue;
                }
            }
            let names = names(pred);
            // A Semi/Anti RHS participates in matching but not projection.
            // The designer associates input i with condition i-1.
            if node_type == "Join"
                && index > 0
                && matches!(
                    node["joinConditions"]
                        .get(index - 1)
                        .and_then(|c| c["joinType"].as_str()),
                    Some("SemiJoin" | "AntiJoin")
                )
            {
                discarded_match |= qualifier.is_some()
                    || want_node.is_some()
                    || names.contains(&want.to_uppercase());
                continue;
            }
            candidates += 1;
            if names.is_empty() {
                unproven = true;
            } else if names.contains(&want.to_uppercase()) {
                match_count += 1;
            }
        }

        if match_count == 0 && !unproven && discarded_match {
            diags.push(err(
                format!("{base}/fields/{i}"),
                "join.projection.right",
                &source,
                format!("Semi/Anti join right-hand field {raw_want:?} is not an output column"),
            ));
            continue;
        }
        if candidates == 0 && !inputs.is_empty() {
            diags.push(err(
                format!("{}/fields/{}/inputField", base, i),
                "field.inputField.missing",
                &source,
                format!(
                    "{} node {:?} field {:?} uses input reference {:?}, but no predecessor has that effective alias",
                    node_type, node_key, name, raw_want
                ),
            ));
            continue;
        }
        if match_count == 0 && !unproven && candidates > 0 {
            let kind = if explicit.is_some() {
                "explicit inputField"
            } else {
                "implicit same-named inputField"
            };
            diags.push(err(
                format!("{}/fields/{}/inputField", base, i),
                "field.inputField.missing",
                &source,
                format!(
                    "{} node {:?} field {:?} uses {} {:?}, but no resolvable predecessor has that field",
                    node_type, node_key, name, kind, raw_want
                ),
            ));
            continue;
        }
        if node_type == "Join" && qualifier.is_none() && want_node.is_none() && match_count > 0 {
            let (rule, detail) = if match_count > 1 {
                (
                    "field.inputField.ambiguous",
                    format!(
                        "resolves unqualified inputField {:?} in {} predecessors",
                        raw_want, match_count
                    ),
                )
            } else {
                (
                    "field.inputNode.missing",
                    format!(
                        "resolves unqualified inputField {:?} without inputNode",
                        raw_want
                    ),
                )
            };
            diags.push(err(
                format!("{}/fields/{}/inputNode", base, i),
                rule,
                &source,
                format!(
                    "{} node {:?} field {:?} {}; add inputNode or use [alias].[field]",
                    node_type, node_key, name, detail
                ),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_qualified;

    #[test]
    fn qualified_reference_parser() {
        assert_eq!(
            parse_qualified("[dim].[城市]"),
            Some(("dim".into(), "城市".into()))
        );
        assert_eq!(
            parse_qualified("[dim] . [a]]b]"),
            Some(("dim".into(), "a]b".into()))
        );
        assert_eq!(parse_qualified("城市"), None);
        assert_eq!(parse_qualified("[dim].[城市].x"), None);
    }
}
