use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{err, warn};
use crate::model::{cite, field_eq, skipped_field, Diag};

fn agg_source() -> String {
    format!(
        "{} DwDataFlowNodeContributor_agg (group/mirror consistency)",
        cite::AGG_NODE
    )
}

fn nonempty_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn field_name(f: &Value) -> Option<&str> {
    nonempty_str(f, "name")
}

fn object_array<'a>(node: &'a Value, key: &str) -> Option<&'a [Value]> {
    node.get(key).and_then(Value::as_array).map(Vec::as_slice)
}

fn hidden(f: &Value) -> bool {
    f.get("hidden").and_then(Value::as_bool).unwrap_or(false)
}

fn has_exp(f: &Value) -> bool {
    f.get("exp")
        .and_then(Value::as_str)
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

fn upstream_names(node: &Value) -> HashSet<String> {
    object_array(node, "fields")
        .unwrap_or(&[])
        .iter()
        .filter_map(|f| field_name(f).map(str::to_uppercase))
        .collect()
}

/// Report visible, direct aggregate result risks from primary metadata. These
/// warnings identify shapes needing save/query verification; they do not prove
/// that a particular deployed designer rewrites a type or drops a column.
fn check_result_risks(
    diags: &mut Vec<Diag>,
    node_key: &str,
    fields: &[Value],
    base: &str,
    group_set: &HashSet<String>,
    pred_fields: Option<&HashSet<String>>,
) {
    let count_source = "src/author/steps.rs COUNT metadata; docs/pr52-pr53-integration-review.md (Issue #54 CF-01)";
    let shared_source = format!(
        "{}; docs/author-foundation-preview.md; docs/pr52-pr53-integration-review.md (Issue #54 CF-02)",
        cite::AGG_NODE
    );
    // Keep one earlier output per operand; never compare all pairs of fields.
    let mut operands: HashMap<String, (usize, &str, &str)> = HashMap::new();
    for (i, f) in fields.iter().enumerate() {
        if hidden(f) || skipped_field(f) || has_exp(f) {
            continue;
        }
        let (Some(name), Some(agg_type)) = (field_name(f), nonempty_str(f, "aggType")) else {
            continue;
        };
        // Group membership wins over aggType in the observed contributor path.
        if group_set.contains(&name.to_uppercase()) {
            continue;
        }

        // COUNT accepts character operands. Only incompatible result metadata
        // is evidence here; numeric N is also compatible with an integer count.
        if agg_type.eq_ignore_ascii_case("COUNT") {
            if let Some(data_type @ ("C" | "D" | "T" | "P" | "M" | "X" | "J" | "U")) =
                nonempty_str(f, "dataType")
            {
                diags.push(warn(
                    format!("{}/fields/{}/dataType", base, i),
                    "agg.count.type",
                    count_source,
                    format!(
                        "Agg node {:?} COUNT field {:?} declares nonnumeric dataType {:?}; COUNT has an integer result regardless of operand type (the author generator uses I). Saved metadata may introduce casts or downstream type mismatches; verify saved metadata and returned types on the deployed build",
                        node_key, name, data_type
                    ),
                ));
            }
        }

        let Some(input_field) = nonempty_str(f, "inputField") else {
            continue;
        };
        let input_key = input_field.to_uppercase();
        // Limit the shared-operand warning to a known single-input binding.
        // Missing inputs are diagnosed separately; implicit and expression
        // resolution are outside this bounded check.
        if !pred_fields.is_some_and(|names| names.contains(&input_key)) {
            continue;
        }
        let previous = operands.entry(input_key).or_insert((i, name, agg_type));
        if previous.0 != i && !field_eq(previous.1, name) {
            diags.push(warn(
                format!("{}/fields/{}/inputField", base, i),
                "agg.inputField.shared",
                &shared_source,
                format!(
                    "Agg node {:?} fields/{} {:?} ({}) and fields/{} {:?} ({}) share inputField {:?}; name-keyed conversion may collapse or rebind these distinct outputs. Independent operands avoid this shared-input shape; verify saved metadata and returned columns on the deployed build",
                    node_key, previous.0, previous.1, previous.2, i, name, agg_type, input_field
                ),
            ));
        }
    }
}

/// Structural errors use the primary `fields` copy observed in query execution;
/// dimensions/measures and groupFieldsMap remain metadata mirrors in that path.
/// Save-dependent result risks are warnings and require platform verification.
pub(super) fn check_agg(
    diags: &mut Vec<Diag>,
    nodes_obj: &serde_json::Map<String, Value>,
    node_key: &str,
    node: &Value,
    base: &str,
    inputs: &[String],
) {
    let source = agg_source();
    let pred_fields = if inputs.len() == 1 {
        nodes_obj.get(&inputs[0]).map(upstream_names)
    } else {
        None
    };
    let upstream_known = pred_fields.as_ref().is_some_and(|s| !s.is_empty());

    let group_set: HashSet<String> = node
        .get("groupFields")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_uppercase)
                .collect()
        })
        .unwrap_or_default();

    if let Some(fields) = object_array(node, "fields") {
        for (i, f) in fields.iter().enumerate() {
            let Some(name) = field_name(f) else { continue };

            // The primary fields copy determines the executable projection.
            // Mirror inputField copies may be stale editor metadata and are
            // deliberately not used as independent hard-error evidence.
            if upstream_known && !has_exp(f) {
                if let Some(input_field) = nonempty_str(f, "inputField") {
                    let names = pred_fields.as_ref().unwrap();
                    if !names.contains(&input_field.to_uppercase()) {
                        diags.push(err(
                            format!("{}/fields/{}/inputField", base, i),
                            "field.inputField.missing",
                            &source,
                            format!(
                                "Agg node {:?} field {:?} reads upstream field {:?}, which its predecessor {:?} does not have",
                                node_key, name, input_field, inputs[0]
                            ),
                        ));
                    }
                }
            }

            // Removing a visible direct projection from groupFields changes
            // the generated SQL (the server rewrites it as an aggregate). Hidden
            // helper fields, expressions, and explicit MAX/MIN dimensions are
            // legal and are not grouping keys.
            let is_dim = f
                .get("isDimension")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let aggregated = nonempty_str(f, "aggType").is_some();
            if upstream_known
                && is_dim
                && !hidden(f)
                && !has_exp(f)
                && !aggregated
                && nonempty_str(f, "inputField").is_none()
                && group_set.contains(&name.to_uppercase())
                && !pred_fields.as_ref().unwrap().contains(&name.to_uppercase())
            {
                diags.push(err(
                    format!("{}/fields/{}/inputField", base, i),
                    "field.inputField.missing",
                    &source,
                    format!(
                        "Agg node {:?} grouped field {:?} has no inputField and its implicit same-named upstream field is missing on predecessor {:?}",
                        node_key, name, inputs[0]
                    ),
                ));
            }

            if is_dim
                && !hidden(f)
                && !has_exp(f)
                && !aggregated
                && !group_set.contains(&name.to_uppercase())
            {
                diags.push(err(
                    format!("{}/fields/{}/name", base, i),
                    "agg.groupby.missing",
                    &source,
                    format!(
                        "Agg node {:?} visible dimension {:?} is a direct projection but is not listed in groupFields",
                        node_key, name
                    ),
                ));
            }

            // The tested executor accepts mirror conflicts and uses fields as
            // the winner. Surface the ambiguity as a warning rather than a
            // false execution error.
            let primary_agg = nonempty_str(f, "aggType");
            for array in ["dimensions", "measures"] {
                let Some(arr) = object_array(node, array) else {
                    continue;
                };
                for (ci, copy) in arr.iter().enumerate() {
                    if !field_name(copy).is_some_and(|cn| field_eq(cn, name)) {
                        continue;
                    }
                    if let (Some(a), Some(b)) = (primary_agg, nonempty_str(copy, "aggType")) {
                        if !field_eq(a, b) {
                            diags.push(warn(
                                format!("{}/{}/{}/aggType", base, array, ci),
                                "agg.aggtype.conflict",
                                &source,
                                format!(
                                    "Agg node {:?} field {:?} has aggType {:?} in fields but {:?} in {}; the tested executor uses fields",
                                    node_key, name, a, b, array
                                ),
                            ));
                        }
                    }
                }
            }
        }
        check_result_risks(
            diags,
            node_key,
            fields,
            base,
            &group_set,
            pred_fields.as_ref(),
        );
    }
}
