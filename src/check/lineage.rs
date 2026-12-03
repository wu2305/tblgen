use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{err, src, warn};
use crate::model::{cite, field_eq, ptr_escape, Diag};

/// Field lineage: a field's `inputField` must name a field of the node it
/// reads from — resolved ONLY through this node's direct `inputNodes`
/// (by `inputNode` alias/key, or the sole input when unqualified). There is
/// no global by-alias shortcut: a lineage claim pointing outside the actual
/// predecessor is unverifiable and skipped rather than guessed. Node types
/// whose fields are pivot/remap-born or self-declared are exempt from the
/// inputField check. On EVERY kind, a nonempty `originalNode` that does not
/// name an existing effective node alias produces a warning. Alias existence
/// alone does not prove that the named node created the field; creation-policy
/// inference and faithful decompilation enforce their own separate contracts.
pub(super) fn check_lineage(diags: &mut Vec<Diag>, nodes: &serde_json::Map<String, Value>) {
    // node types whose output fields are not name-inheriting graph reads
    const NOT_NAME_INHERITING: [&str; 12] = [
        "ColToRow",
        "RowToCol",
        "Agg",
        "Select",
        "Join",
        "SubProcess",
        "Script",
        "DbTable",
        "Sql",
        "Extend",
        "FileInput",
        "ModelTable",
    ];
    // effective node name consumers use: alias, falling back to the map key
    let name_of = |k: &str| -> String {
        nodes
            .get(k)
            .and_then(|n| n.get("alias"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| k.to_string())
    };
    // effective names of every node: the platform writes originalNode as
    // the node a field was born in (a Select's AddField included) and
    // DwTableLoader resolves it against all node aliases
    let node_names: HashSet<String> = nodes.keys().map(|k| name_of(k).to_uppercase()).collect();
    let names_of = |n: &Value| -> HashSet<String> {
        n.get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|f| f.get("name").and_then(Value::as_str).map(str::to_uppercase))
            .collect()
    };
    let mut names_by_pred: HashMap<&str, HashSet<String>> = HashMap::new();
    for (id, node) in nodes {
        let ty = node.get("type").and_then(Value::as_str).unwrap_or("");
        let inputs: Vec<&str> = node
            .get("inputNodes")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let check_inputs = !NOT_NAME_INHERITING.contains(&ty);
        for (i, f) in node
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            // originalNode: every kind, warning only — must name a node
            if let Some(on) = f
                .get("originalNode")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if !node_names.contains(&on.to_uppercase()) {
                    diags.push(warn(
                        format!(
                            "/dataFlow/nodes/{}/fields/{}/originalNode",
                            ptr_escape(id),
                            i
                        ),
                        "field.originalNode",
                        &src(
                            cite::LOADER,
                            "535",
                            "DwTableLoader#refactorExtractProperties",
                        ),
                        format!("originalNode {:?} does not name any node alias", on),
                    ));
                }
            }
            if !check_inputs {
                continue;
            }
            let Some(input_field) = f
                .get("inputField")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if f.get("exp")
                .and_then(Value::as_str)
                .is_some_and(|e| !e.is_empty())
            {
                continue;
            }
            // the actual predecessor: inputNode names one of THIS node's
            // direct inputs (alias or key); unqualified fields need exactly
            // one input to be provable.
            let pred_key: Option<&str> = match f.get("inputNode").and_then(Value::as_str) {
                Some(input_node) if !input_node.is_empty() => inputs.iter().copied().find(|k| {
                    nodes.get(*k).map(|nn| {
                        let alias = nn
                            .get("alias")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(*k);
                        field_eq(alias, input_node) || field_eq(*k, input_node)
                    }) == Some(true)
                }),
                _ if inputs.len() == 1 => Some(inputs[0]),
                _ => None,
            };
            let Some(key) = pred_key else {
                continue;
            };
            let Some(src_node) = nodes.get(key) else {
                continue;
            };
            let names = names_by_pred
                .entry(key)
                .or_insert_with(|| names_of(src_node));
            if !names.is_empty() && !names.contains(&input_field.to_uppercase()) {
                diags.push(err(
                    format!("/dataFlow/nodes/{}/fields/{}/inputField", ptr_escape(id), i),
                    "field.inputField.missing",
                    &src(
                        cite::DATAFLOW_CTX,
                        "207",
                        "DwDataFlowContext#initNodeFields",
                    ),
                    format!(
                        "field {:?} reads {:?}, which its predecessor {:?} does not have",
                        f.get("name").and_then(Value::as_str).unwrap_or(""),
                        input_field,
                        key
                    ),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::check_lineage;
    use serde_json::json;

    #[test]
    fn same_alias_on_distinct_predecessors_does_not_share_fields() {
        let nodes = json!({
            "a": {"type":"ModelTable","alias":"source","fields":[{"name":"Straße"}]},
            "b": {"type":"ModelTable","alias":"source","fields":[{"name":"B"}]},
            "first": {"type":"Output","inputNodes":["a"],"fields":[{"name":"x","inputField":"STRASSE"}]},
            "second": {"type":"Output","inputNodes":["b"],"fields":[
                {"name":"y","inputField":"B"}, {"name":"z","inputField":"STRASSE"}
            ]}
        });
        let mut ds = Vec::new();
        check_lineage(&mut ds, nodes.as_object().unwrap());
        assert_eq!(ds.len(), 1);
        assert_eq!(ds[0].rule, "field.inputField.missing");
        assert_eq!(ds[0].path, "/dataFlow/nodes/second/fields/1/inputField");
    }
}
