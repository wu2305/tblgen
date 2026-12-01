use std::collections::HashSet;

use serde_json::Value;

use super::{err, warn};
use crate::model::{cite, field_eq, Diag};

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

/// Agg checks limited to semantics observed to affect the server query. The
/// executor reads the primary `fields` copy: node-level dimensions/measures
/// and groupFieldsMap are designer/metadata mirrors in the tested path, so
/// they are not treated as execution sources.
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
    }
}
