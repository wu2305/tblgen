use std::collections::HashSet;

use serde_json::Value;

use super::err;
use crate::model::{cite, field_eq, skipped_field, Diag};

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

fn has_exp(f: &Value) -> bool {
    nonempty(f, "exp").is_some_and(|s| !s.trim().is_empty())
}

/// Validate direct upstream reads in the primary fields array. Explicit
/// inputField is always execution evidence for the node types using this
/// helper. When `implicit` is true, a missing inputField falls back to the
/// output name, matching Join/Agg-style resolution.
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
    let Some(fields) = node.get("fields").and_then(Value::as_array) else {
        return;
    };
    for (i, f) in fields.iter().enumerate() {
        if hidden(f) || skipped_field(f) || has_exp(f) {
            continue;
        }
        let explicit = nonempty(f, "inputField");
        let name = nonempty(f, "name").unwrap_or("");
        let want = match explicit {
            Some(v) => v,
            None if implicit && !name.is_empty() => name,
            _ => continue,
        };

        let want_node = nonempty(f, "inputNode");
        let mut matched = false;
        let mut unproven = false;
        for input in inputs {
            if let Some(wn) = want_node {
                let Some(pred) = nodes_obj.get(input) else {
                    unproven = true;
                    continue;
                };
                let alias = nonempty(pred, "alias").unwrap_or(input);
                if !field_eq(alias, wn) && !field_eq(input, wn) {
                    continue;
                }
            }
            let Some(pred) = nodes_obj.get(input) else {
                unproven = true;
                continue;
            };
            let names = names(pred);
            if names.is_empty() {
                unproven = true;
            } else if names.contains(&want.to_uppercase()) {
                matched = true;
            }
        }
        if !matched && !unproven {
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
                    node.get("type").and_then(Value::as_str).unwrap_or(""),
                    node_key,
                    name,
                    kind,
                    want
                ),
            ));
        }
    }
}
