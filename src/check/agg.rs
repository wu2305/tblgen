use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{err, warn};
use crate::model::{cite, field_eq, ptr_escape, Diag};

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

fn field_maps<'a>(node: &'a Value) -> HashMap<String, Vec<(usize, &'a Value, &'a str, usize)>> {
    // name -> (array ordinal, field, array key, index); first field copy wins
    let mut out: HashMap<String, Vec<(usize, &'a Value, &'a str, usize)>> = HashMap::new();
    for (ord, key) in ["fields", "dimensions", "measures"].iter().enumerate() {
        if let Some(arr) = object_array(node, key) {
            for (i, f) in arr.iter().enumerate() {
                if let Some(name) = field_name(f) {
                    out.entry(name.to_uppercase())
                        .or_default()
                        .push((ord, f, key, i));
                }
            }
        }
    }
    out
}

/// Agg-specific consistency checks. The generic lineage checker exempts Agg
/// because aggregation is not name-inheriting, but Agg still stores direct
/// upstream references in inputField and groupFieldsMap. These rules only
/// check simple references against the sole predecessor; opaque/missing
/// upstream field lists are left unproven rather than rejected.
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

    // 1. Direct upstream references carried by fields/dimensions/measures.
    // Duplicated mirror copies of the same name+reference are reported once,
    // at the first copy (normally fields).
    if upstream_known {
        let names = pred_fields.as_ref().unwrap();
        let mut seen_refs = HashSet::new();
        for array in ["fields", "dimensions", "measures"] {
            let Some(arr) = object_array(node, array) else {
                continue;
            };
            for (i, f) in arr.iter().enumerate() {
                let Some(input_field) = nonempty_str(f, "inputField") else {
                    continue;
                };
                if has_exp(f) {
                    continue;
                }
                let fname = field_name(f).unwrap_or("");
                if !seen_refs.insert((fname.to_uppercase(), input_field.to_uppercase())) {
                    continue;
                }
                if !names.contains(&input_field.to_uppercase()) {
                    diags.push(err(
                        format!("{}/{}/{}/inputField", base, array, i),
                        "field.inputField.missing",
                        &source,
                        format!(
                            "Agg node {:?} field {:?} reads upstream field {:?}, which its predecessor {:?} does not have",
                            node_key, fname, input_field, inputs[0]
                        ),
                    ));
                }
            }
        }
    }

    let group_fields: Vec<&str> = node
        .get("groupFields")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let group_set: HashSet<String> = group_fields.iter().map(|s| s.to_uppercase()).collect();
    let empty_map = serde_json::Map::new();
    let group_map_value = node.get("groupFieldsMap");
    let group_map_present = group_map_value.is_some();
    let group_map = group_map_value
        .and_then(Value::as_object)
        .unwrap_or(&empty_map);

    // 2. groupFieldsMap is output-group-field -> upstream field. A key that
    // is not itself grouped has no runtime meaning; a present value must name
    // an upstream field. A wholly absent map is the legacy/default form and
    // falls back to identity mapping, but once the optional map is present
    // every grouped field needs its entry.
    for (key, value) in group_map {
        let key_path = format!("{}/groupFieldsMap/{}", base, ptr_escape(key));
        if !group_set.contains(&key.to_uppercase()) {
            diags.push(err(
                key_path.clone(),
                "agg.groupfieldsmap.orphan",
                &source,
                format!(
                    "Agg node {:?} groupFieldsMap entry {:?} is not listed in groupFields",
                    node_key, key
                ),
            ));
        }
        if let Some(input) = value.as_str().filter(|s| !s.is_empty()) {
            if upstream_known
                && !pred_fields
                    .as_ref()
                    .unwrap()
                    .contains(&input.to_uppercase())
            {
                diags.push(err(
                    key_path,
                    "agg.groupfieldsmap.input",
                    &source,
                    format!(
                        "Agg node {:?} group field {:?} maps to upstream field {:?}, which predecessor {:?} does not have",
                        node_key, key, input, inputs.get(0).map(String::as_str).unwrap_or("")
                    ),
                ));
            }
        }
    }
    if upstream_known {
        let names = pred_fields.as_ref().unwrap();
        for (gi, group) in group_fields.iter().enumerate() {
            let mapped = group_map
                .iter()
                .find(|(k, _)| field_eq(k, group))
                .and_then(|(_, v)| v.as_str())
                .filter(|s| !s.is_empty());
            if mapped.is_none() && (group_map_present || !names.contains(&group.to_uppercase())) {
                let detail = if group_map_present {
                    format!(
                        "Agg node {:?} group field {:?} is missing from the present groupFieldsMap",
                        node_key, group
                    )
                } else {
                    format!(
                        "Agg node {:?} group field {:?} has no groupFieldsMap entry and no same-named upstream field on predecessor {:?}",
                        node_key, group, inputs[0]
                    )
                };
                diags.push(err(
                    format!("{}/groupFields/{}", base, gi),
                    "agg.groupfieldsmap.missing",
                    &source,
                    detail,
                ));
            }
        }
    }

    // 3. A visible dimension with neither exp nor aggType is a direct
    // projection and therefore must be part of the grouping. Hidden helper
    // fields and explicit MAX/MIN text dimensions are legal exceptions.
    if let Some(fields) = object_array(node, "fields") {
        for (i, f) in fields.iter().enumerate() {
            let Some(name) = field_name(f) else { continue };
            let is_dim = f
                .get("isDimension")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let aggregated = nonempty_str(f, "aggType").is_some();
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
        }
    }

    // 4. Node-level dimensions/measures are optional as whole arrays, but
    // when present they are the partition mirrors of fields. A declared
    // member missing from its partition, or an explicit aggType conflict
    // between copies, makes the aggregate definition ambiguous.
    let maps = field_maps(node);
    if let Some(fields) = object_array(node, "fields") {
        for (i, f) in fields.iter().enumerate() {
            let Some(name) = field_name(f) else { continue };
            let is_dim = f
                .get("isDimension")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let partition = if is_dim { "dimensions" } else { "measures" };
            if let Some(part) = object_array(node, partition) {
                let present = part
                    .iter()
                    .any(|pf| field_name(pf).is_some_and(|pn| field_eq(pn, name)));
                if !present {
                    diags.push(err(
                        format!("{}/fields/{}/name", base, i),
                        "agg.partition.missing",
                        &source,
                        format!(
                            "Agg node {:?} field {:?} is declared in fields but missing from its {} partition",
                            node_key, name, partition
                        ),
                    ));
                }
            }
            if let Some(copies) = maps.get(&name.to_uppercase()) {
                let primary_agg = nonempty_str(f, "aggType");
                for (_, copy, array, ci) in copies.iter().filter(|(ord, _, _, _)| *ord != 0) {
                    if let (Some(a), Some(b)) = (primary_agg, nonempty_str(copy, "aggType")) {
                        if !field_eq(a, b) {
                            diags.push(err(
                                format!("{}/{}/{}/aggType", base, array, ci),
                                "agg.aggtype.conflict",
                                &source,
                                format!(
                                    "Agg node {:?} field {:?} has aggType {:?} in fields but {:?} in {}",
                                    node_key, name, a, b, array
                                ),
                            ));
                        }
                    }
                }
            }
        }
    }

    // Extra mirror members are suspicious only when fields is present and
    // non-empty; wholly omitted fields is a valid compact serialization.
    if object_array(node, "fields").is_some_and(|f| !f.is_empty()) {
        for array in ["dimensions", "measures"] {
            let Some(arr) = object_array(node, array) else {
                continue;
            };
            for (i, f) in arr.iter().enumerate() {
                let Some(name) = field_name(f) else { continue };
                let in_fields = object_array(node, "fields")
                    .unwrap_or(&[])
                    .iter()
                    .any(|pf| field_name(pf).is_some_and(|pn| field_eq(pn, name)));
                if !in_fields {
                    diags.push(warn(
                        format!("{}/{}/{}/name", base, array, i),
                        "agg.partition.extra",
                        &source,
                        format!(
                            "Agg node {:?} {} entry {:?} has no same-named fields declaration",
                            node_key, array, name
                        ),
                    ));
                }
            }
        }
    }
}
