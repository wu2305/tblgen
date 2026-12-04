use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{err, src, warn};
use crate::model::{cite, evolve_names, ptr_escape, skipped_field, Diag};

/// Reuse saved aliases by direct input binding, not by originalField: many
/// independent columns can legitimately share one original-field label.
/// Left/full joins keep both keys. Other join types need condition-aware
/// pruning, so use the saved layout rather than guessing for those.
fn refreshed_join_names(
    node: &Value,
    nodes: &serde_json::Map<String, Value>,
) -> Option<Vec<String>> {
    let inputs = node["inputNodes"].as_array()?;
    let conditions = node["joinConditions"].as_array()?;
    if inputs.len() < 2
        || conditions.len() + 1 != inputs.len()
        || !conditions
            .iter()
            .all(|c| matches!(c["joinType"].as_str(), Some("LeftJoin" | "FullJoin")))
    {
        return None;
    }
    let mut bindings = HashMap::new();
    for f in node["fields"].as_array()? {
        let source = (
            f["inputNode"].as_str()?.to_uppercase(),
            f["inputField"].as_str()?.to_uppercase(),
        );
        if bindings.insert(source, f).is_some() {
            return None;
        }
    }
    let mut used = HashSet::new();
    let mut result = Vec::new();
    for key in inputs {
        let key = key.as_str()?;
        let input = nodes.get(key)?;
        let alias = input["alias"].as_str().unwrap_or(key).to_uppercase();
        for f in input["fields"].as_array()? {
            // getFieldsInfo() on ordinary input nodes excludes hidden fields
            // before Join allocates logical names (including numeric suffixes).
            if f["hidden"] == true || skipped_field(f) {
                continue;
            }
            let name = f["name"].as_str()?;
            let saved = bindings.get(&(alias.clone(), name.to_uppercase()));
            let mut display = saved
                .and_then(|v| v["name"].as_str())
                .unwrap_or(name)
                .to_owned();
            let mut suffix = 0;
            while !used.insert(display.to_uppercase()) {
                if saved.is_some() {
                    return None;
                }
                suffix += 1;
                display = format!("{name}({suffix})");
            }
            let visible = saved.copied().unwrap_or(f);
            if !skipped_field(visible) && visible["hidden"] != true {
                result.push(display);
            }
        }
    }
    Some(result)
}

/// Follow the terminal Select chain back to a known layout; do not treat
/// intermediate fields arrays as executable RemoveField steps.
fn check_refresh_inputs(
    diags: &mut Vec<Diag>,
    nodes: &serde_json::Map<String, Value>,
    output: &Value,
    contract: &[Value],
) {
    fn parent(n: &Value) -> Option<&str> {
        let [p] = n.get("inputNodes")?.as_array()?.as_slice() else {
            return None;
        };
        p.as_str()
    }
    let mut selects = Vec::new();
    let mut seen = HashSet::new();
    let mut node = output;
    loop {
        let Some(key) = parent(node) else { return };
        if !seen.insert(key) {
            return;
        }
        let Some(p) = nodes.get(key) else { return };
        node = p;
        if node["type"] != "Select" {
            break;
        }
        selects.push(node);
    }
    let Some(fields) = node["fields"].as_array() else {
        return;
    };
    let mut names: Vec<_> = (node["type"] == "Join")
        .then(|| refreshed_join_names(node, nodes))
        .flatten()
        .unwrap_or_else(|| {
            fields
                .iter()
                .filter(|f| !skipped_field(f) && f["hidden"] != true)
                .filter_map(|f| f["name"].as_str().map(str::to_owned))
                .collect()
        });
    for select in selects.into_iter().rev() {
        for step in select["steps"].as_array().into_iter().flatten() {
            if evolve_names(&mut names, step) != Ok(true) {
                return;
            }
        }
        // Saved aliases and visibility overrides are applied on refresh;
        // absence from a Select's fields array alone is not a RemoveField.
        if let Some(fs) = select["fields"].as_array() {
            let mut overrides = HashMap::new();
            for f in fs {
                let Some(name) = f["name"].as_str() else {
                    continue;
                };
                let input = f["inputField"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(name);
                if overrides
                    .insert(
                        input.to_uppercase(),
                        (name, f["hidden"] == true || skipped_field(f)),
                    )
                    .is_some()
                {
                    return; // ambiguous refresh binding
                }
            }
            names.retain_mut(|n| match overrides.get(&n.to_uppercase()) {
                Some((_, true)) => false,
                Some((name, false)) => {
                    *n = (*name).to_owned();
                    true
                }
                None => true,
            });
        }
    }
    let inputs: HashSet<_> = contract
        .iter()
        .filter_map(|f| {
            f["inputField"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or(f["name"].as_str())
        })
        .map(str::to_uppercase)
        .collect();
    let extra: Vec<_> = names
        .into_iter()
        .filter(|n| !inputs.contains(&n.to_uppercase()))
        .collect();
    if !extra.is_empty() {
        diags.push(warn(
            "/dataFlow/nodes/default/fields".into(),
            "output.refresh.passthrough",
            "web/static-file/dw/dataflow/nodeimpl.ts Output.BuilderContributor#getFields",
            format!("Designer refresh can carry unbound predecessor fields into Output: {extra:?}; these are logical names, not original-field labels or evidence of physical table columns"),
        ));
    }
}

/// Container keys that may nest field lists inside a partition entry
/// (folders / date hierarchies).
const PARTITION_CONTAINERS: [&str; 6] = [
    "children",
    "fields",
    "items",
    "dimensions",
    "measures",
    "subDimensions",
];

/// Collect every `name` inside a top-level partition array, flattening
/// folder/hierarchy containers. Extra names are tolerated by callers.
fn partition_names<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::Array(arr) => {
            for item in arr {
                partition_names(item, out);
            }
        }
        Value::Object(o) => {
            if let Some(n) = o.get("name").and_then(Value::as_str) {
                out.push(n);
            }
            for k in PARTITION_CONTAINERS {
                if let Some(child) = o.get(k) {
                    partition_names(child, out);
                }
            }
        }
        _ => {}
    }
}

/// Collect every upper-cased `dbfield` inside a top-level partition array,
/// with the same flattening as [`partition_names`].
fn partition_dbfields(v: &Value, out: &mut HashSet<String>) {
    match v {
        Value::Array(arr) => {
            for item in arr {
                partition_dbfields(item, out);
            }
        }
        Value::Object(o) => {
            if let Some(n) = o.get("dbfield").and_then(Value::as_str) {
                out.insert(n.to_uppercase());
            }
            for k in PARTITION_CONTAINERS {
                if let Some(child) = o.get(k) {
                    partition_dbfields(child, out);
                }
            }
        }
        _ => {}
    }
}

/// True when the object looks like a leaf field rather than a pure folder:
/// it carries a name plus at least one field-attribute key.
fn looks_like_field(o: &serde_json::Map<String, Value>) -> bool {
    o.contains_key("name")
        && [
            "dataType",
            "isDimension",
            "inputField",
            "originalField",
            "dbfield",
            "length",
            "decimal",
            "exp",
        ]
        .iter()
        .any(|k| o.contains_key(*k))
}

#[derive(Default)]
struct PartitionNames<'a> {
    names: Vec<&'a str>,
    next: usize,
    folded: Option<HashSet<String>>,
}
impl PartitionNames<'_> {
    fn contains(&mut self, name: &str) -> bool {
        if self.folded.is_none() && self.names.get(self.next).copied() == Some(name) {
            self.next += 1;
            return true;
        }
        // Use the whole partition, not just the suffix: duplicate or reordered fields can refer back.
        self.folded
            .get_or_insert_with(|| self.names.iter().map(|n| n.to_uppercase()).collect())
            .contains(&name.to_uppercase())
    }
}

/// The default Output node's live field names must appear in the matching
/// top-level partition (isDimension -> dimensions, else measures). The
/// platform overrides node fields with the top-level lists, so extra top
/// fields and an absent/empty node copy are fine. A name the top level
/// drops entirely is an error (the model loses that column); a stale copy —
/// the name sits in the other partition, or the node names the field by a
/// top-level `dbfield` — only warns, since the loader never reads it.
pub(super) fn check_output_partition(
    diags: &mut Vec<Diag>,
    tbl: &Value,
    nodes_obj: &serde_json::Map<String, Value>,
) {
    let Some(def) = nodes_obj.get("default") else {
        return;
    };
    // only an actual default Output partitions the top level — a non-Output
    // node that happens to use the "default" key does not
    if def
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t != "Output")
    {
        return;
    }
    let Some(farr) = def.get("fields").and_then(Value::as_array) else {
        return;
    };
    if farr.is_empty() {
        return;
    }
    if def["type"] == "Output" {
        check_refresh_inputs(diags, nodes_obj, def, farr);
    }
    let mut dim_names = PartitionNames::default();
    let mut meas_names = PartitionNames::default();
    // built only when a name misses both partitions' names
    let mut dbfields: Option<HashSet<String>> = None;
    if let Some(d) = tbl.get("dimensions") {
        partition_names(d, &mut dim_names.names);
    }
    if let Some(m) = tbl.get("measures") {
        partition_names(m, &mut meas_names.names);
    }
    for (i, f) in farr.iter().enumerate() {
        if f.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if skipped_field(f) {
            continue;
        }
        let Some(nm) = f.get("name").and_then(Value::as_str) else {
            continue;
        };
        let is_dim = f.get("isDimension").and_then(Value::as_bool) == Some(true);
        let (top, other) = if is_dim {
            (&mut dim_names, &mut meas_names)
        } else {
            (&mut meas_names, &mut dim_names)
        };
        if top.contains(nm) {
            continue;
        }
        let stale = other.contains(nm)
            || dbfields
                .get_or_insert_with(|| {
                    let mut set = HashSet::new();
                    for k in ["dimensions", "measures"] {
                        if let Some(v) = tbl.get(k) {
                            partition_dbfields(v, &mut set);
                        }
                    }
                    set
                })
                .contains(&nm.to_uppercase());
        if stale {
            diags.push(warn(
                format!("/dataFlow/nodes/default/fields/{}/name", i),
                "flow.output.partition",
                &src(cite::LOADER, "1256", "DwTableLoader#loadDataFlow"),
                format!(
                    "default Output field {:?} ({}) is a stale copy of a top-level field in another role or under its dbfield; the loader replaces Output fields with the top-level lists",
                    nm,
                    if is_dim { "dimension" } else { "measure" },
                ),
            ));
        } else {
            diags.push(err(
                format!("/dataFlow/nodes/default/fields/{}/name", i),
                "flow.output.partition",
                &src(cite::LOADER, "1406", "DwTableLoader#toList"),
                format!(
                    "default Output field {:?} ({}) is missing from the top-level {} partition",
                    nm,
                    if is_dim { "dimension" } else { "measure" },
                    if is_dim { "dimensions" } else { "measures" }
                ),
            ));
        }
    }
}

/// extractDataEnabled models extract to a physical table: every top-level
/// output field needs a non-blank ASCII `dbfield`. Warn per field, flattening
/// folder/hierarchy containers like the partition check.
pub(super) fn check_extract_dbfields(diags: &mut Vec<Diag>, tbl: &Value) {
    let extract = tbl
        .pointer("/properties/extractDataEnabled")
        .and_then(Value::as_bool)
        == Some(true);
    if !extract {
        return;
    }
    let mut physical: HashMap<String, String> = HashMap::new();
    let mut loaded_names: HashSet<String> = HashSet::new();
    for key in ["dimensions", "measures"] {
        let Some(arr) = tbl.get(key).and_then(Value::as_array) else {
            continue;
        };
        for (i, item) in arr.iter().enumerate() {
            check_dbfield_entry(diags, item, &format!("/{}", key), i);
            let mut entries = Vec::new();
            collect_dbfield_entries(item, &format!("/{}/{}", key, i), &mut entries);
            for (path, name, dbfield, extractable, hidden) in entries {
                // DwTableLoader#loadField skips duplicate field names before
                // they can become physical columns; only the first loaded
                // logical name can collide by dbfield.
                if hidden || !extractable || !loaded_names.insert(name.to_uppercase()) {
                    continue;
                }
                let physical_name = dbfield.to_uppercase();
                if let Some(first_name) = physical.get(&physical_name) {
                    diags.push(warn(
                        format!("{}/dbfield", path),
                        "extract.dbfield.collision",
                        &src(cite::DATAFLOW_UTIL, "884", "DwUtilDataFlow#filterField"),
                        format!(
                            "output fields {:?} and {:?} both map to physical column {:?}; extraction DDL/DML uses dbfield as the target column",
                            first_name, name, dbfield
                        ),
                    ));
                } else {
                    physical.insert(physical_name, name);
                }
            }
        }
    }
}

fn collect_dbfield_entries(
    v: &Value,
    path: &str,
    out: &mut Vec<(String, String, String, bool, bool)>,
) {
    match v {
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                collect_dbfield_entries(item, &format!("{}/{}", path, i), out);
            }
        }
        Value::Object(o) => {
            if looks_like_field(o) {
                if let Some(name) = o
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.trim().is_empty())
                {
                    // Loader fallback: a blank dbfield becomes the field name.
                    let effective_dbfield = o
                        .get("dbfield")
                        .and_then(Value::as_str)
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or(name);
                    let virtual_field = o
                        .get("exp")
                        .and_then(Value::as_str)
                        .is_some_and(|v| !v.trim().is_empty());
                    // Physical fields default extractable=true, virtual fields
                    // default false unless explicitly enabled.
                    let extractable = o
                        .get("extractable")
                        .and_then(Value::as_bool)
                        .unwrap_or(!virtual_field);
                    out.push((
                        path.to_string(),
                        name.to_string(),
                        effective_dbfield.to_string(),
                        extractable,
                        o.get("hidden").and_then(Value::as_bool) == Some(true),
                    ));
                }
            }
            // Loader-proven physical-field nesting is a folder's `children`.
            // Hierarchy payloads have type-specific semantics; do not treat
            // arbitrary nested keys as output fields and invent collisions.
            if o.get("isFolder").and_then(Value::as_bool) == Some(true) {
                if let Some(child) = o.get("children") {
                    collect_dbfield_entries(child, &format!("{}/children", path), out);
                }
            }
        }
        _ => {}
    }
}

fn check_dbfield_entry(diags: &mut Vec<Diag>, v: &Value, base: &str, idx: usize) {
    match v {
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                check_dbfield_entry(diags, item, base, i);
            }
        }
        Value::Object(o) => {
            if looks_like_field(o) {
                let ok = o
                    .get("dbfield")
                    .and_then(Value::as_str)
                    .map(|s| !s.trim().is_empty() && s.chars().all(|c| c.is_ascii()))
                    .unwrap_or(false);
                if !ok {
                    diags.push(warn(
                        format!("{}/{}/dbfield", base, idx),
                        "extract.dbfield",
                        &src(cite::LOADER, "1406", "DwTableLoader#toList"),
                        "extractDataEnabled is set but this output field has no ASCII dbfield",
                    ));
                }
            }
            for k in PARTITION_CONTAINERS {
                if let Some(Value::Array(arr)) = o.get(k) {
                    let child_base = format!("{}/{}/{}", base, idx, ptr_escape(k));
                    for (i, item) in arr.iter().enumerate() {
                        check_dbfield_entry(diags, item, &child_base, i);
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::check_output_partition;
    use serde_json::json;

    #[test]
    fn reordered_and_repeated_names_keep_membership_and_diagnostic_order() {
        let tbl = json!({"dimensions":[{"name":"a"},{"name":"grp","children":[{"name":"Straße"},{"name":"TAIL"}]}], "measures":[{"items":[{"name":"AMT"}]}]});
        let nodes = json!({"default":{"type":"Output","fields":[
            {"name":"a","isDimension":true}, {"name":"absent","hidden":true},
            {"name":"AMT"}, {"name":"STRASSE","isDimension":true},
            {"name":"a","isDimension":true}, {"name":"TAIL","isDimension":true},
            {"name":"AMT","isDimension":true}, {"name":"missing"},
            {"name":"ignored","invalid":true},
            {"name":"still-live","invalid":true,"isOriginalFieldInvalid":true}
        ]}});
        let mut ds = Vec::new();
        check_output_partition(&mut ds, &tbl, nodes.as_object().unwrap());
        let found: Vec<_> = ds
            .iter()
            .map(|d| (d.path.as_str(), d.rule.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                // AMT sits in measures: a stale role copy, not a lost column
                (
                    "/dataFlow/nodes/default/fields/6/name",
                    "warn.flow.output.partition"
                ),
                (
                    "/dataFlow/nodes/default/fields/7/name",
                    "flow.output.partition"
                ),
                (
                    "/dataFlow/nodes/default/fields/9/name",
                    "flow.output.partition"
                )
            ]
        );
    }

    #[test]
    fn dbfield_named_copy_warns_and_dropped_name_errors() {
        let tbl = json!({"dimensions":[{"name":"销售单位","dbfield":"XSDW"}]});
        let nodes = json!({"default":{"type":"Output","fields":[
            {"name":"XSDW","isDimension":true}, {"name":"GONE","isDimension":true}
        ]}});
        let mut ds = Vec::new();
        check_output_partition(&mut ds, &tbl, nodes.as_object().unwrap());
        let rules: Vec<_> = ds.iter().map(|d| d.rule.as_str()).collect();
        assert_eq!(
            rules,
            ["warn.flow.output.partition", "flow.output.partition"]
        );
    }
}
