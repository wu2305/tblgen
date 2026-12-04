use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{err, warn};
use crate::model::{cite, field_eq, ptr_escape, skipped_field, Diag};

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
    nonblank_str(f, "exp").is_some()
}

fn nonblank_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    nonempty_str(v, key).filter(|s| java_nonblank(s))
}

fn java_nonblank(s: &str) -> bool {
    // The loader uses Character.isWhitespace, which differs from Rust trim
    // for nonbreaking spaces and the ASCII file/group/record/unit separators.
    !s.chars().all(|c| {
        matches!(c,
            '\t'..='\r' | '\u{1c}'..='\u{20}' | '\u{1680}' |
            '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200a}' |
            '\u{2028}' | '\u{2029}' | '\u{205f}' | '\u{3000}')
    })
}

fn valid_agg_type(value: &str) -> bool {
    crate::model::FIELD_AGGREGATION_TYPES.contains(&value)
}

fn loaded_input(f: &Value) -> Option<(&'static str, &str)> {
    nonblank_str(f, "inputField")
        .map(|input| ("inputField", input))
        .or_else(|| {
            if has_exp(f) {
                None
            } else {
                nonblank_str(f, "name").map(|name| ("name", name))
            }
        })
}

/// Ordered lookup candidates after field loading. A physical-name
/// fallback can still succeed after an earlier candidate has been consumed.
/// This only proves bindings against the known single predecessor's fields;
/// it does not evaluate expressions or infer an unknown query projection.
fn input_candidates(f: &Value) -> Vec<(&'static str, String)> {
    let mut candidates = Vec::new();
    // Loading a direct field supplies its name when inputField is blank, even
    // when extraction (and therefore the physical fallback) is disabled.
    if let Some((attribute, input)) = loaded_input(f) {
        if let Some(node) = nonblank_str(f, "inputNode") {
            candidates.push((
                attribute,
                format!(
                    "[{}].[{}]",
                    node.replace(']', "]]"),
                    input.replace(']', "]]")
                )
                .to_uppercase(),
            ));
        }
        candidates.push((attribute, input.to_uppercase()));
    }
    if f.get("extractable").and_then(Value::as_bool) != Some(false) {
        let key = if f.get("dbfield").is_some() {
            "dbfield"
        } else {
            "name"
        };
        if let Some(physical) = nonblank_str(f, key) {
            candidates.push((key, physical.to_uppercase()));
        }
    }
    candidates
}

fn upstream_exact_names(node: &Value) -> Option<HashSet<&str>> {
    object_array(node, "fields")?
        .iter()
        .filter(|f| !skipped_field(f))
        .map(field_name)
        .collect()
}

/// The Agg contributor splits on the literal `].[`, discards trailing empty
/// segments (Java String.split), then removes the last UTF-16 unit of the
/// final segment. Only the resulting qualified key consults groupFieldsMap.
fn execution_group<'a>(
    group: &'a str,
    group_map: Option<&'a serde_json::Map<String, Value>>,
) -> Result<Option<&'a str>, &'a str> {
    let Some((_, tail)) = group.trim_end_matches("].[").rsplit_once("].[") else {
        return Ok(Some(group));
    };
    let Some((end, last)) = tail.char_indices().next_back() else {
        return Ok(Some(group));
    };
    if last.len_utf16() == 2 {
        // Removing half a surrogate pair cannot match any JSON field name.
        return Ok(None);
    }
    if end == 0 {
        return Ok(Some(group));
    }
    let key = &tail[..end];
    match group_map.and_then(|map| map.get(key)) {
        Some(Value::Null) => Err(key),
        Some(target) => Ok(target.as_str()),
        None => Ok(Some(key)),
    }
}

/// Distinguish the contributor's nonempty grouping branch from the field names
/// it can match. Even a qualified item mapping to an empty string enters that branch.
fn execution_groups(node: &Value, base: &str, diags: &mut Vec<Diag>) -> (bool, HashSet<String>) {
    let group_map = node.get("groupFieldsMap").and_then(|value| {
        let Some(map) = value.as_object() else {
            diags.push(err(
                format!("{base}/groupFieldsMap"),
                "agg.groupfieldmap.invalid",
                cite::NODE_IMPL,
                "groupFieldsMap must be an object when present",
            ));
            return None;
        };
        // The loader casts every map value to String, even for unused keys.
        // A null passes that cast and fails only if a qualified group uses it.
        for (key, target) in map {
            if !target.is_null() && !target.is_string() {
                diags.push(err(
                    format!("{base}/groupFieldsMap/{}", ptr_escape(key)),
                    "agg.groupfieldmap.invalid",
                    cite::NODE_IMPL,
                    "groupFieldsMap value must be a string or null",
                ));
            }
        }
        Some(map)
    });
    let mut group_set = HashSet::new();
    let mut has_groups = false;
    let Some(groups) = node.get("groupFields") else {
        return (has_groups, group_set);
    };
    let Some(entries) = groups.as_array() else {
        diags.push(err(
            format!("{base}/groupFields"),
            "agg.groupfields.invalid",
            cite::NODE_IMPL,
            "groupFields must be an array when present",
        ));
        return (has_groups, group_set);
    };
    for (index, entry) in entries.iter().enumerate() {
        // loadGroupInfo casts each entry to String before its Java isNotBlank check.
        let group = match entry {
            Value::String(group) if java_nonblank(group) => group,
            Value::String(_) | Value::Null => continue,
            _ => {
                diags.push(err(
                    format!("{base}/groupFields/{index}"),
                    "agg.groupfields.invalid",
                    cite::NODE_IMPL,
                    "groupFields entry must be a string or null",
                ));
                continue;
            }
        };
        has_groups = true;
        match execution_group(group, group_map) {
            Ok(Some(name)) => {
                group_set.insert(name.to_uppercase());
            }
            Ok(None) => {}
            Err(key) => diags.push(err(
                format!("{}/groupFieldsMap/{}", base, ptr_escape(key)),
                "agg.groupfieldmap.invalid",
                cite::AGG_NODE,
                "qualified group maps to null and cannot be used as a group name",
            )),
        }
    }
    (has_groups, group_set)
}

/// A qualified group may use groupFieldsMap. For literal groups, compare
/// retained projections against known upstream names using platform case folding.
fn unprojected_groups<'a>(
    groups: &'a HashSet<String>,
    upstream: &'a HashSet<String>,
    fields: &[Value],
) -> HashSet<&'a str> {
    let mut missing: HashSet<_> = groups
        .intersection(upstream)
        .filter(|name| !name.contains("].["))
        .map(String::as_str)
        .collect();
    for field in fields {
        if missing.is_empty() {
            break;
        }
        if let Some(name) = field_name(field).filter(|_| !skipped_field(field)) {
            missing.remove(name.to_uppercase().as_str());
        }
    }
    missing
}

/// Report aggregate result and ordered input-conversion risks from primary
/// metadata. These warnings identify shapes needing save/query verification; they do not prove
/// that a particular deployed designer rewrites a type or drops a column.
fn check_result_risks(
    diags: &mut Vec<Diag>,
    node_key: &str,
    fields: &[Value],
    base: &str,
    group_set: &HashSet<String>,
    has_groups: bool,
    pred_fields: Option<&HashSet<String>>,
) {
    let count_source = "src/author/steps.rs COUNT metadata; docs/pr52-pr53-integration-review.md (Issue #54 CF-01)";
    let shared_source = format!(
        "{}; docs/author-foundation-preview.md; docs/pr52-pr53-integration-review.md (Issue #54 CF-02)",
        cite::AGG_NODE
    );
    let mut remaining = pred_fields.cloned().unwrap_or_default();
    let mut consumed: HashMap<String, (usize, &str)> = HashMap::new();
    for (i, f) in fields.iter().enumerate() {
        if skipped_field(f) {
            continue;
        }
        let Some(name) = field_name(f) else {
            continue;
        };
        let grouped = group_set.contains(&name.to_uppercase());

        // COUNT accepts character operands. Only incompatible result metadata
        // is evidence here; numeric N is also compatible with an integer count.
        if has_groups
            && !hidden(f)
            && !has_exp(f)
            && !grouped
            // Direct fields lose a stale isAggFun flag during field loading.
            && matches!(nonblank_str(f, "aggType"), Some("COUNT" | "DISTINCTCOUNT"))
        {
            if let Some(data_type @ ("C" | "D" | "T" | "P" | "M" | "X" | "J" | "U")) =
                nonempty_str(f, "dataType")
            {
                diags.push(warn(
                    format!("{}/fields/{}/dataType", base, i),
                    "agg.count.type",
                    count_source,
                    format!(
                        "Agg node {:?} count field {:?} declares nonnumeric dataType {:?}; COUNT and DISTINCTCOUNT have an integer result regardless of operand type (the author generator uses I for COUNT). Saved metadata may introduce casts or downstream type mismatches; verify saved metadata and returned types on the deployed build",
                        node_key, name, data_type
                    ),
                ));
            }
        }

        if pred_fields.is_none() {
            continue;
        }
        let candidates = input_candidates(f);
        if let Some((_, key)) = candidates.iter().find(|(_, key)| remaining.contains(key)) {
            remaining.remove(key);
            consumed.insert(key.clone(), (i, name));
            continue;
        }

        // All loader-retained fields can consume an input, including hidden,
        // calculated, grouped, and default-aggregation fields. A later hidden
        // non-grouped result need not be projected; a later expression can
        // create its own result. Neither alone proves a lost visible column.
        if (hidden(f) && !grouped) || has_exp(f) {
            continue;
        }
        if let Some((attribute, key, previous)) = candidates.iter().find_map(|(attribute, key)| {
            consumed
                .get(key)
                .map(|previous| (*attribute, key, previous))
        }) {
            if field_eq(previous.1, name) {
                continue;
            }
            diags.push(warn(
                format!("{}/fields/{}/{}", base, i, attribute),
                "agg.inputField.shared",
                &shared_source,
                format!(
                    "Agg node {:?} fields/{} {:?} already consumes upstream field {:?} needed by fields/{} {:?}; ordered input conversion may collapse or rebind this visible or grouped result, and no known independent fallback remains. Verify saved metadata and returned columns on the deployed build",
                    node_key, previous.0, previous.1, key, i, name
                ),
            ));
        }
    }
}

struct MirrorAggregation<'a> {
    partition: &'static str,
    index: usize,
    function: &'a str,
}

fn mirror_aggregations(node: &Value) -> HashMap<String, Vec<MirrorAggregation<'_>>> {
    let mut mirrors: HashMap<String, Vec<MirrorAggregation<'_>>> = HashMap::new();
    for partition in ["dimensions", "measures"] {
        let Some(entries) = object_array(node, partition) else {
            continue;
        };
        for (index, entry) in entries.iter().enumerate() {
            if let (Some(name), Some(function)) =
                (field_name(entry), nonblank_str(entry, "aggType"))
            {
                mirrors
                    .entry(name.to_uppercase())
                    .or_default()
                    .push(MirrorAggregation {
                        partition,
                        index,
                        function,
                    });
            }
        }
    }
    mirrors
}

/// Structural errors use the primary `fields` copy observed in query execution;
/// dimensions/measures are mirrors. Qualified group items resolve through the
/// case-sensitive map before the backend compares logical names case-insensitively.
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
    let pred_exact_fields = if inputs.len() == 1 {
        nodes_obj.get(&inputs[0]).and_then(upstream_exact_names)
    } else {
        None
    };
    let pred_fields = pred_exact_fields.as_ref().map(|names| {
        names
            .iter()
            .map(|name| name.to_uppercase())
            .collect::<HashSet<_>>()
    });
    let known_names = pred_exact_fields
        .as_ref()
        .zip(pred_fields.as_ref())
        .filter(|(names, _)| !names.is_empty());
    let upstream_known = known_names.is_some();

    let (has_groups, group_set) = execution_groups(node, base, diags);

    if let Some(fields) = object_array(node, "fields") {
        if let (Some(names), Some(groups)) =
            (pred_fields.as_ref(), object_array(node, "groupFields"))
        {
            let missing = unprojected_groups(&group_set, names, fields);
            if !missing.is_empty() {
                for (i, group) in groups.iter().enumerate() {
                    let Some(group) = group.as_str().filter(|name| !name.contains("].[")) else {
                        continue;
                    };
                    if !missing.contains(group.to_uppercase().as_str()) {
                        continue;
                    }
                    diags.push(warn(
                        format!("{}/groupFields/{}", base, i),
                        "agg.groupby.unprojected",
                        &source,
                        format!(
                            "Agg node {:?} groups by known upstream field {:?} without a corresponding primary field projection; a refresh may add it as a visible grouping column. Verify saved grouping projections and empty-input results before relying on an unprojected global-aggregation marker",
                            node_key, group
                        ),
                    ));
                }
            }
        }
        if !has_groups
            && fields.iter().any(|f| {
                !skipped_field(f) && nonblank_str(f, "aggType").is_some_and(valid_agg_type)
            })
        {
            diags.push(warn(
                format!("{}/groupFields", base),
                "agg.groupby.empty",
                &source,
                format!(
                    "Agg node {:?} has explicit aggregate declarations but empty groupFields; this branch forwards the predecessor query and does not apply those aggregate functions. Verify the intended global aggregation and returned rows on the deployed build",
                    node_key
                ),
            ));
        }
        let mut mirrors = None;
        for (i, f) in fields.iter().enumerate() {
            if skipped_field(f) {
                continue;
            }
            let Some(name) = field_name(f) else { continue };

            if let Some(agg_type) = nonblank_str(f, "aggType") {
                if !valid_agg_type(agg_type) {
                    diags.push(err(
                        format!("{}/fields/{}/aggType", base, i),
                        "agg.aggtype.invalid",
                        &source,
                        format!(
                            "Agg node {:?} field {:?} has unsupported aggType {:?}; the field loader accepts only the exact uppercase aggregation enum values",
                            node_key, name, agg_type
                        ),
                    ));
                }
            }

            let mut count_input_invalid = false;
            if has_groups && matches!(nonblank_str(f, "aggType"), Some("COUNT" | "DISTINCTCOUNT")) {
                if let Some((names, folded_names)) = known_names {
                    let binding = loaded_input(f);
                    if !binding.is_some_and(|(_, input)| names.contains(input)) {
                        count_input_invalid = true;
                        let (attribute, detail) = match binding {
                            Some((attribute, input))
                                if folded_names.contains(&input.to_uppercase()) =>
                            {
                                (
                                    attribute,
                                    format!(
                                        "input {:?} differs in case from the upstream logical name",
                                        input
                                    ),
                                )
                            }
                            Some((attribute, input)) => (
                                attribute,
                                format!("input {:?} is not an upstream logical name", input),
                            ),
                            None => (
                                "inputField",
                                "no inputField remains after loading this expression field"
                                    .to_owned(),
                            ),
                        };
                        diags.push(err(
                            format!("{}/fields/{}/{}", base, i, attribute),
                            "agg.count.inputField",
                            &source,
                            format!(
                                "Agg node {:?} count field {:?}: {}; count type conversion requires an exact, case-sensitive inputField match on predecessor {:?}. Physical-name and qualified-name fallbacks do not satisfy that lookup",
                                node_key, name, detail, inputs[0]
                            ),
                        ));
                    }
                }
            }

            // The primary fields copy determines the executable projection.
            // Mirror inputField copies may be stale editor metadata and are
            // deliberately not used as independent hard-error evidence.
            if upstream_known && !has_exp(f) && !count_input_invalid {
                if let Some(input_field) = nonempty_str(f, "inputField") {
                    let names = pred_fields.as_ref().unwrap();
                    if !input_candidates(f)
                        .iter()
                        .any(|(_, key)| names.contains(key))
                    {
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
            let aggregated = nonblank_str(f, "aggType").is_some();
            if upstream_known
                && is_dim
                && !hidden(f)
                && !has_exp(f)
                && !aggregated
                && nonempty_str(f, "inputField").is_none()
                && group_set.contains(&name.to_uppercase())
                && !pred_fields.as_ref().unwrap().contains(&name.to_uppercase())
                && !input_candidates(f)
                    .iter()
                    .any(|(_, key)| pred_fields.as_ref().unwrap().contains(key))
            {
                diags.push(err(
                    format!("{}/fields/{}/inputField", base, i),
                    "field.inputField.missing",
                    &source,
                    format!(
                        "Agg node {:?} grouped field {:?} has no inputField and its implicit same-named upstream field or physical-name fallback is missing on predecessor {:?}",
                        node_key, name, inputs[0]
                    ),
                ));
            }

            if has_groups
                && is_dim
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

            // Only primary declarations with an aggregation can conflict with mirrors.
            // Index matching copies once, retaining partition and entry order for diagnostics.
            if let Some(primary) = nonblank_str(f, "aggType") {
                let mirrors = mirrors.get_or_insert_with(|| mirror_aggregations(node));
                if let Some(copies) = mirrors.get(&name.to_uppercase()) {
                    for copy in copies {
                        if !field_eq(primary, copy.function) {
                            diags.push(warn(
                                format!("{}/{}/{}/aggType", base, copy.partition, copy.index),
                                "agg.aggtype.conflict",
                                &source,
                                format!(
                                    "Agg node {:?} field {:?} has aggType {:?} in fields but {:?} in {}; the tested executor uses fields",
                                    node_key, name, primary, copy.function, copy.partition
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
            has_groups,
            pred_fields.as_ref(),
        );
    }
}
