//! `new`: build a starter spec for a script model or a declarative
//! (ModelTable → [Join] → Select → Output) model.
//!
//! Model properties start from the designer's new-file defaults
//! (`dwbuilder.ts#newFile`); the run mode (`extractDataEnabled`) is always an
//! explicit choice. The spec goes through the regular `gen` pipeline.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::model::{field_eq, SAVE_VERSION};

pub const FIELD_TYPES: [&str; 5] = ["C", "N", "I", "D", "P"];

#[derive(Debug, Clone)]
pub enum FieldReq {
    /// `name[=dbfield]` only: take the definition from an upstream model;
    /// `dbfield` overrides just the physical column on THIS model's output
    Inherit {
        name: String,
        dbfield: Option<String>,
    },
    Explicit(Value),
}

impl FieldReq {
    pub fn name(&self) -> &str {
        match self {
            FieldReq::Inherit { name, .. } => name,
            FieldReq::Explicit(v) => v["name"].as_str().unwrap_or(""),
        }
    }
}

/// `dbfield` must be an ASCII identifier (checked before upper-casing).
fn ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !s.starts_with(|c: char| c.is_ascii_digit())
}

/// Parse the field shorthand `name[=dbfield]:TYPE[:length[.decimal]][:m]`,
/// comma separated. `name` is the display name; `dbfield` (the physical
/// column, upper-cased) defaults to the name and must be an ASCII identifier. TYPE is C/N/I/D/P; length defaults to C=100, N=18, else 0; an N
/// measure without decimals gets 2; a trailing `m` marks a measure.
/// With `allow_inherit`, a bare `name` or `name=dbfield` takes its
/// definition from upstream (dbfield overrides only the output column).
pub fn parse_fields(s: &str, allow_inherit: bool) -> Result<Vec<FieldReq>, String> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let seg: Vec<&str> = part.split(':').map(str::trim).collect();
        if seg.len() == 1 && allow_inherit {
            let (name, dbfield) = match seg[0].split_once('=') {
                Some((n, d)) => {
                    let d = d.trim();
                    if !ident(d) {
                        return Err(format!(
                            "bad field {:?}: dbfield {:?} must be an ASCII identifier",
                            part, d
                        ));
                    }
                    (n.trim().to_string(), Some(d.to_uppercase()))
                }
                None => (seg[0].to_string(), None),
            };
            if name.is_empty() {
                return Err(format!("bad field {:?}: empty field name", part));
            }
            out.push(FieldReq::Inherit { name, dbfield });
            continue;
        }
        let ty = seg.get(1).map(|t| t.to_uppercase()).unwrap_or_default();
        if seg.len() < 2 || !FIELD_TYPES.contains(&ty.as_str()) || seg[0].is_empty() {
            return Err(format!(
                "bad field {:?}: expected name[=dbfield]:TYPE[:length[.decimal]][:m]",
                part
            ));
        }
        // `显示名=dbfield`: the name users see, and the physical column
        let (name, dbfield) = match seg[0].split_once('=') {
            Some((n, d)) => (n.trim().to_string(), d.trim().to_uppercase()),
            None => (seg[0].to_string(), seg[0].to_uppercase()),
        };
        if name.is_empty() || !ident(&dbfield) {
            return Err(format!(
                "bad field {:?}: dbfield {:?} must be an ASCII identifier; write 显示名=dbfield, e.g. 统计年月=stat_month:C:7",
                part, dbfield
            ));
        }
        let mut length: i64 = match ty.as_str() {
            "C" => 100,
            "N" => 18,
            _ => 0,
        };
        let mut decimal: Option<i64> = None;
        let mut is_dim = true;
        for extra in &seg[2..] {
            if *extra == "m" {
                is_dim = false;
            } else if let Some((l, d)) = extra.split_once('.') {
                length = l.parse().map_err(|_| format!("bad length in {:?}", part))?;
                decimal = Some(
                    d.parse()
                        .map_err(|_| format!("bad decimal in {:?}", part))?,
                );
            } else {
                length = extra
                    .parse()
                    .map_err(|_| format!("bad length in {:?}", part))?;
            }
        }
        if ty == "N" && decimal.is_none() && !is_dim {
            decimal = Some(2);
        }
        let mut f = json!({
            "name": name, "dbfield": dbfield, "dataType": ty,
            "length": length, "isDimension": is_dim,
        });
        if let Some(d) = decimal {
            f["decimal"] = json!(d);
        }
        out.push(FieldReq::Explicit(f));
    }
    if out.is_empty() {
        return Err("at least one field is required".into());
    }
    Ok(out)
}

pub struct Common {
    pub table: String,
    pub schema: Option<String>,
    pub datasource: Option<String>,
    pub extract: bool,
    pub version: Option<String>,
}

fn properties(c: &Common) -> Value {
    let mut p = json!({
        // dwbuilder.ts#newFile defaults
        "datasource": c.datasource.clone().unwrap_or_else(|| "defdw".into()),
        "rollbackEnabled": false,
        "rebuildIndexAndKey": true,
        "modifyDbTableEnabled": ["field", "index", "constraint"],
        "dbTableName": c.table,
        "extractDataEnabled": c.extract,
    });
    if let Some(s) = &c.schema {
        p["dbSchema"] = json!(s);
    }
    p
}

fn wrap(c: &Common, nodes: Vec<Value>) -> Value {
    // version always emitted: explicit --version wins, else the platform
    // save version the generator would default to anyway
    json!({
        "format": 1,
        "version": c.version.clone().unwrap_or_else(|| SAVE_VERSION.to_string()),
        "properties": properties(c),
        "nodes": nodes,
    })
}

/// Script model: a Script node (fields declared here, data from the script)
/// feeding the default Output.
pub fn script_spec(c: &Common, fields: &[FieldReq], script_name: &str) -> Value {
    let fields: Vec<Value> = fields
        .iter()
        .filter_map(|f| match f {
            FieldReq::Explicit(v) => Some(v.clone()),
            FieldReq::Inherit { .. } => None,
        })
        .collect();
    wrap(
        c,
        vec![
            json!({"key": "script", "type": "Script", "alias": "脚本",
                   "config": {"scriptName": script_name}, "fields": fields}),
            json!({"key": "out", "type": "Output", "alias": "模型输出", "inputs": ["script"]}),
        ],
    )
}

/// Ods source model. Source connection details belong to DbTable; the
/// common datasource/schema/table always describe the extraction target.
pub fn ods_spec(
    c: &Common,
    fields: &[FieldReq],
    source_datasource: &str,
    source_schema: Option<&str>,
    source_table: &str,
) -> Result<Value, String> {
    if source_datasource.trim().is_empty() || source_table.trim().is_empty() {
        return Err("--source-datasource and --source-table must not be empty".into());
    }
    let fields: Vec<Value> = fields
        .iter()
        .map(|field| match field {
            FieldReq::Explicit(value) => Ok(value.clone()),
            FieldReq::Inherit { .. } => Err("new ods needs explicit source field definitions"),
        })
        .collect::<Result<_, _>>()?;
    let mut config = json!({
        "datasource": source_datasource,
        "dbTableName": source_table,
    });
    if let Some(schema) = source_schema {
        config["dbSchema"] = json!(schema);
    }
    let mut spec = wrap(
        c,
        vec![
            json!({"key":"source", "type":"DbTable", "alias":"源表",
               "config":config, "fields":fields}),
            json!({"key":"out", "type":"Output", "alias":"模型输出", "inputs":["source"],
               "wire":{"fields":"omit", "dimensions":"omit", "measures":"omit"}}),
        ],
    );
    spec["properties"]["modelDataType"] = json!("Ods");
    spec["properties"]["extractTableName"] = json!(c.table);
    spec["properties"]["modifyDbTableEnabled"] = json!(true);
    Ok(spec)
}

pub struct Input {
    /// reference as written in the model, e.g. `../ods/x.tbl` or `$DATA:/ods/x.tbl`
    pub reference: String,
    /// node alias (upstream file stem, or an explicit CLI alias)
    pub alias: String,
    /// upstream `dimensions` + `measures`
    pub fields: Vec<Value>,
}

/// Read an upstream model's fields for a ModelTable input. The top-level
/// `dimensions`/`measures` partitions are authoritative; `children` of
/// folder/hierarchy entries hold the real leaf definitions (pure folders
/// and reference-only children carry no `dataType` and are skipped). When
/// the default Output's `fields` list is a complete duplicate-free
/// permutation of the collected names, leaf order follows it (the saved
/// display order); otherwise partition order is kept. Numeric-string
/// `length`/`decimal` values are normalized to numbers.
pub fn read_input(reference: &str, disk: &Path) -> Result<Input, String> {
    let text = std::fs::read_to_string(disk).map_err(|e| format!("{}: {}", disk.display(), e))?;
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("{}: invalid JSON: {}", disk.display(), e))?;
    let keep = [
        "name",
        "dbfield",
        "dataType",
        "length",
        "decimal",
        "isDimension",
        "desc",
    ];
    let mut fields = Vec::new();
    for k in ["dimensions", "measures"] {
        for f in v.get(k).and_then(Value::as_array).into_iter().flatten() {
            collect_leaf(f, k == "dimensions", &keep, &mut fields);
        }
    }
    // reorder by the saved Output field order when it is a clean
    // permutation — a stale cache must never add/drop fields
    if let Some(order) = output_field_order(&v) {
        if let Some(pos) = permutation_positions(&fields, &order) {
            fields.sort_by_key(|f| {
                pos.get(f["name"].as_str().unwrap_or("").to_uppercase().as_str())
                    .copied()
                    .unwrap_or(usize::MAX)
            });
        }
    }
    let alias = disk
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "input".into());
    Ok(Input {
        reference: reference.to_string(),
        alias,
        fields,
    })
}

/// `--input [alias=]reference`. An explicit alias keeps two models with
/// the same file stem distinguishable without changing their references.
pub fn input_reference(value: &str) -> Result<(Option<String>, String), String> {
    match value.split_once('=') {
        Some((alias, reference)) if !alias.contains(['/', '\\', ':']) => {
            let (alias, reference) = (alias.trim(), reference.trim());
            if alias.is_empty() || reference.is_empty() {
                return Err("--input expects a reference or alias=reference".into());
            }
            Ok((Some(alias.to_string()), reference.to_string()))
        }
        _ if value.trim().is_empty() => Err("--input reference must not be empty".into()),
        _ => Ok((None, value.to_string())),
    }
}

/// Resolve DSL field shorthand against known inputs before interpreting
/// `=`. A logical field may contain `=` itself; only a unique existing
/// selector or a unique selector + ASCII dbfield override is accepted.
/// Script and Ods definitions continue to use `parse_fields` unchanged.
pub fn parse_dsl_fields(value: &str, inputs: &[Input]) -> Result<Vec<FieldReq>, String> {
    let mut fields = Vec::new();
    for part in value
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let (_, literal) = input_field_candidates(inputs, part, None, false);
        let mut interpretations = literal.len();
        let mut chosen = (!literal.is_empty()).then(|| FieldReq::Inherit {
            name: part.to_string(),
            dbfield: None,
        });
        let mut bad_physical_name = None;
        if let Some((selector, dbfield)) = part.rsplit_once('=') {
            let (selector, dbfield) = (selector.trim(), dbfield.trim());
            let (_, candidates) = input_field_candidates(inputs, selector, None, false);
            if ident(dbfield) {
                interpretations += candidates.len();
                if !candidates.is_empty() {
                    chosen = Some(FieldReq::Inherit {
                        name: selector.to_string(),
                        dbfield: Some(dbfield.to_uppercase()),
                    });
                }
            } else if !candidates.is_empty() {
                bad_physical_name = Some(dbfield);
            }
        }
        match interpretations {
            1 => fields.push(chosen.expect("one valid field interpretation")),
            0 => {
                return Err(match bad_physical_name {
                    Some(name) => format!("bad field {:?}: dbfield {:?} must be an ASCII identifier", part, name),
                    None => format!("field selector {:?} is not in its input model(s); use an existing [alias.]name or name=dbfield", part),
                });
            }
            _ => return Err(format!(
                "field selector {:?} is ambiguous: more than one literal/qualified field or dbfield override is valid; choose distinct input aliases or use a spec with explicit field properties",
                part
            )),
        }
    }
    if fields.is_empty() {
        return Err("at least one field is required".into());
    }
    Ok(fields)
}

/// Emit the kept definition keys of a leaf field; `length`/`decimal`
/// arrive as numeric strings on real saved files and are normalized.
fn field_def(f: &Value, is_dim: bool, keep: &[&str]) -> Option<Value> {
    // a real definition has both name and dataType; reference-only
    // children (name only) and pure folders are skipped
    if f.get("name").and_then(Value::as_str).is_none() || f.get("dataType").is_none() {
        return None;
    }
    let mut m = Map::new();
    for key in keep {
        if let Some(x) = f.get(key) {
            m.insert(key.to_string(), x.clone());
        }
    }
    for key in ["length", "decimal"] {
        if let Some(s) = m.get(key).and_then(Value::as_str) {
            if let Ok(n) = s.trim().parse::<i64>() {
                m.insert(key.to_string(), json!(n));
            }
        }
    }
    m.entry("isDimension".to_string()).or_insert(json!(is_dim));
    Some(Value::Object(m))
}

/// Collect leaf field definitions, descending into folder/hierarchy
/// `children`. A container itself is NEVER a field — even when it carries
/// stray name/dataType keys, only its children are read.
fn collect_leaf(f: &Value, is_dim: bool, keep: &[&str], out: &mut Vec<Value>) {
    let container = f.get("isFolder").and_then(Value::as_bool) == Some(true)
        || f.get("isHierarchy").and_then(Value::as_bool) == Some(true);
    if container {
        for c in f
            .get("children")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            collect_leaf(c, is_dim, keep, out);
        }
        return;
    }
    if let Some(d) = field_def(f, is_dim, keep) {
        out.push(d);
    }
}

/// Saved display order of the default Output's fields (`dataFlow.nodes.
/// .default.fields`, falling back to a root `fields` array).
fn output_field_order(v: &Value) -> Option<Vec<String>> {
    let arr = v
        .pointer("/dataFlow/nodes/default/fields")
        .or_else(|| v.get("fields"))?
        .as_array()?;
    Some(
        arr.iter()
            .filter_map(|f| f.get("name").and_then(Value::as_str).map(str::to_string))
            .collect(),
    )
}

/// When `order` is a complete duplicate-free permutation of the collected
/// field names (folded), return each field's position in `order`.
fn permutation_positions(
    fields: &[Value],
    order: &[String],
) -> Option<std::collections::HashMap<String, usize>> {
    if order.len() != fields.len() {
        return None;
    }
    let mut pos = std::collections::HashMap::new();
    for (i, n) in order.iter().enumerate() {
        if pos.insert(n.to_uppercase(), i).is_some() {
            return None; // duplicate in the saved order
        }
    }
    // the collected names must be duplicate-free too — a folded-name
    // collision makes any positional mapping ambiguous
    let mut seen = std::collections::HashSet::new();
    for f in fields {
        let n = f["name"].as_str().unwrap_or("").to_uppercase();
        if !seen.insert(n.clone()) || !pos.contains_key(&n) {
            return None;
        }
    }
    Some(pos)
}

/// Single-condition entry point retained for callers of the original API.
pub fn dsl_spec(
    c: &Common,
    inputs: &[Input],
    fields: Option<&[FieldReq]>,
    join_on: Option<&str>,
    join_type: &str,
) -> Result<Value, String> {
    let conditions: Vec<String> = join_on.into_iter().map(str::to_string).collect();
    dsl_spec_with_joins(c, inputs, fields, &conditions, join_type)
}

/// Declarative model: ModelTable inputs → (Join) → Select → Output.
/// Qualified field names choose a source explicitly; unqualified names
/// must resolve to exactly one input. Repeated conditions for the same
/// directed table pair become a composite join key.
pub fn dsl_spec_with_joins(
    c: &Common,
    inputs: &[Input],
    fields: Option<&[FieldReq]>,
    join_on: &[String],
    join_type: &str,
) -> Result<Value, String> {
    if inputs.is_empty() {
        return Err("at least one --input is required".into());
    }
    for (i, input) in inputs.iter().enumerate() {
        if input.alias.trim().is_empty()
            || inputs[..i]
                .iter()
                .any(|other| field_eq(&input.alias, &other.alias))
        {
            return Err(format!(
                "input alias {:?} is empty or duplicated; use --input alias=reference",
                input.alias
            ));
        }
    }
    if inputs.len() == 1 && !join_on.is_empty() {
        return Err("--join-on requires at least two inputs".into());
    }
    let conditions = if inputs.len() > 1 {
        join_conditions(inputs, join_on, join_type)?
    } else {
        Vec::new()
    };
    // The first edge defines the driving relation, even when CLI inputs
    // were provided in a different order.
    let main = conditions
        .first()
        .and_then(|c| c["leftTable"].as_str())
        .and_then(|alias| {
            inputs
                .iter()
                .position(|input| field_eq(alias, &input.alias))
        })
        .unwrap_or(0);
    let left_only = matches!(join_type, "SemiJoin" | "AntiJoin") && inputs.len() > 1;
    if left_only
        && conditions
            .iter()
            .any(|c| c["leftTable"] != inputs[main].alias)
    {
        return Err("a SemiJoin/AntiJoin condition cannot reuse a discarded right input as a later left relation".into());
    }
    // (input, upstream def, dbfield override) per selected field, in order
    let mut selected: Vec<(&Input, &Value, Option<String>)> = Vec::new();
    match fields {
        None => {
            // These are already resolved field identities. Re-parsing their
            // names as selectors would misread a literal name such as a.id.
            selected.extend(
                inputs[main]
                    .fields
                    .iter()
                    .map(|field| (&inputs[main], field, None)),
            );
        }
        Some(fields) => {
            for req in fields {
                let (input_index, upstream) = resolve_input_field(inputs, req.name(), None, false)?;
                if left_only && input_index != main {
                    return Err(format!(
                        "{join_type} cannot output right-hand field {:?}; select only {} fields",
                        req.name(),
                        inputs[main].alias
                    ));
                }
                let input = &inputs[input_index];
                let dbfield = match req {
                    FieldReq::Inherit { dbfield, .. } => dbfield.clone(),
                    FieldReq::Explicit(_) => {
                        return Err(format!(
                            "field {:?}: declarative models take field types from the input; give names only (name=dbfield overrides the output column)",
                            req.name()
                        ));
                    }
                };
                selected.push((input, upstream, dbfield));
            }
        }
    }
    let keep: Vec<String> = selected
        .iter()
        .map(|(_, f, _)| f["name"].as_str().unwrap_or("").to_string())
        .collect();
    for (i, name) in keep.iter().enumerate() {
        if keep[..i].iter().any(|other| field_eq(other, name)) {
            return Err(format!(
                "output field {:?} was selected more than once; use a spec to rename duplicate output fields",
                name
            ));
        }
    }
    // Output resolves to wire id "default" regardless of its spec key.
    // Keep source identities separate from user-visible aliases so a model
    // named default.tbl cannot claim the output's wire id.
    let mut node_keys = std::collections::HashSet::from(["default".to_string()]);
    let source_keys: Vec<_> = inputs
        .iter()
        .map(|input| fresh_key(&input.alias, &mut node_keys))
        .collect();
    let join_key = fresh_key("join", &mut node_keys);
    let select_key = fresh_key("select", &mut node_keys);
    let output_key = fresh_key("out", &mut node_keys);
    let mut nodes: Vec<Value> = inputs
        .iter()
        .zip(&source_keys)
        .map(|(i, key)| {
            json!({"key": key, "type": "ModelTable", "alias": i.alias,
                   "config": {"moduleTablePath": i.reference, "devQueryFixedRows": true,
                              "devFixedRowCount": 100000},
                   "fields": i.fields})
        })
        .collect();
    // Bind every Join operand by role. A designer refresh rebuilds the
    // Join from all its inputs. A cached list of selected fields is not a
    // projection. Give helpers stable names and remove them in a real Select.
    let mut upstream_order = Vec::new();
    let head = if inputs.len() > 1 {
        let identities: HashSet<_> = selected
            .iter()
            .map(|(i, f, _)| (i.alias.as_str(), f["name"].as_str().unwrap()))
            .collect();
        let mut counts = HashMap::new();
        for f in inputs.iter().flat_map(|i| &i.fields) {
            *counts
                .entry(f["name"].as_str().unwrap_or("").to_uppercase())
                .or_insert(0usize) += 1;
        }
        let mut reserved: HashSet<_> = inputs
            .iter()
            .flat_map(|i| &i.fields)
            .flat_map(|f| {
                ["name", "dbfield"]
                    .into_iter()
                    .filter_map(|k| f[k].as_str().map(str::to_uppercase))
            })
            .collect();
        let order: Vec<_> = std::iter::once(main)
            .chain(conditions.iter().map(|c| {
                inputs
                    .iter()
                    .position(|i| c["rightTable"] == i.alias)
                    .expect("resolved right-hand input")
            }))
            .collect();
        let join_inputs: Vec<_> = order.iter().map(|&i| &source_keys[i]).collect();
        let mut jfields = vec![];
        for i in order {
            let input = &inputs[i];
            if left_only && i != main {
                continue;
            }
            for (j, f) in input.fields.iter().enumerate() {
                let name = f["name"].as_str().unwrap_or("");
                let folded = name.to_uppercase();
                let duplicate = counts[&folded] > 1;
                let mut jf = json!({"name":name});
                if duplicate {
                    jf["inputNode"] = json!(input.alias);
                }
                if duplicate && !identities.contains(&(input.alias.as_str(), name)) {
                    let mut tmp = format!("tblgen_join_{i}_{j}");
                    while !reserved.insert(tmp.to_uppercase()) {
                        tmp.push('_');
                    }
                    jf["name"] = json!(tmp);
                    jf["inputField"] = json!(name);
                    jf["dbfield"] = json!(tmp.to_uppercase());
                }
                upstream_order.push(jf["name"].as_str().unwrap().to_string());
                jfields.push(jf);
            }
        }
        // Keep explicit role-qualified right keys available for selection,
        // including InnerJoin. Semi/Anti still expose only the driving input.
        nodes.push(json!({
            "key": join_key, "type": "Join", "alias": "关联", "inputs": join_inputs,
            "config": {"joinConditions": conditions, "keepRepeatFields":true}, "fields": jfields,
        }));
        &join_key
    } else {
        upstream_order.extend(
            inputs[0]
                .fields
                .iter()
                .filter_map(|f| f["name"].as_str().map(str::to_owned)),
        );
        &source_keys[0]
    };
    let mut sel = json!({"key": select_key, "type": "Select", "alias":"列加工", "inputs":[head]});
    let mut out_fields: Vec<_> = selected
        .iter()
        .map(|(_, f, db)| {
            let mut field = (*f).clone();
            if let Some(db) = db {
                field["dbfield"] = json!(db);
            }
            field
        })
        .collect();
    let steps = projection_steps(&upstream_order, &mut out_fields);
    if !steps.is_empty() {
        sel["steps"] = json!(steps);
    }
    nodes.push(sel);
    let mut out_node =
        json!({"key":output_key, "type":"Output", "alias":"模型输出", "inputs":[select_key]});
    if fields.is_some() {
        out_node["fields"] = json!(out_fields);
    }
    nodes.push(out_node);
    Ok(wrap(c, nodes))
}

/// Remove helpers and realize an explicit order before Output. Select.fields
/// is a cache, not an operation. Keep the ordered prefix in place, append
/// copies of the remaining columns in requested order, then drop originals.
fn projection_steps(upstream: &[String], fields: &mut [Value]) -> Vec<Value> {
    let position: HashMap<_, _> = upstream
        .iter()
        .enumerate()
        .map(|(i, n)| (n.to_uppercase(), i))
        .collect();
    let mut last = None;
    let prefix = fields
        .iter()
        .take_while(|f| {
            let index = position
                .get(&f["name"].as_str().unwrap().to_uppercase())
                .copied();
            let ordered = index.is_some() && last.is_none_or(|prior| index > Some(prior));
            last = index;
            ordered
        })
        .count();
    let keep: HashSet<_> = fields[..prefix]
        .iter()
        .map(|f| f["name"].as_str().unwrap().to_uppercase())
        .collect();
    let mut used: HashSet<_> = position
        .keys()
        .cloned()
        .chain(
            fields
                .iter()
                .filter_map(|f| f["dbfield"].as_str().map(str::to_uppercase)),
        )
        .collect();
    let mut steps = Vec::new();
    for (i, f) in fields.iter_mut().enumerate().skip(prefix) {
        let mut tmp = format!("tblgen_out_{i}");
        while !used.insert(tmp.to_uppercase()) {
            tmp.push('_');
        }
        let mut copy = f.clone();
        copy["exp"] = json!(bracket_name(f["name"].as_str().unwrap()));
        copy["name"] = json!(tmp);
        steps.push(json!({"type":"AddField", "fields":[tmp], "addField":copy}));
        f["inputField"] = json!(tmp);
    }
    let drop: Vec<_> = upstream
        .iter()
        .filter(|s| !keep.contains(&s.to_uppercase()))
        .collect();
    if !drop.is_empty() {
        steps.push(json!({"type":"RemoveField", "fields":drop}));
    }
    steps
}

fn fresh_key(base: &str, used: &mut std::collections::HashSet<String>) -> String {
    let mut key = base.to_string();
    let mut suffix = 1;
    while !used.insert(key.clone()) {
        key = format!("{}{}", base, suffix);
        suffix += 1;
    }
    key
}

fn resolve_input_field<'a>(
    inputs: &'a [Input],
    value: &str,
    default_input: Option<usize>,
    require_qualified: bool,
) -> Result<(usize, &'a Value), String> {
    let value = value.trim();
    let (has_qualifier, candidates) =
        input_field_candidates(inputs, value, default_input, require_qualified);
    if require_qualified && !has_qualifier {
        return Err(format!(
            "join field {:?} must be qualified as alias.field with more than two inputs",
            value
        ));
    }
    match candidates.as_slice() {
        [(input, field)] => Ok((*input, &inputs[*input].fields[*field])),
        [] => Err(format!("field {:?} is not in its input model(s)", value)),
        many => {
            let sources: Vec<_> = many
                .iter()
                .map(|(input, field)| {
                    format!(
                        "alias {:?}, field {:?}",
                        inputs[*input].alias, inputs[*input].fields[*field]["name"]
                    )
                })
                .collect();
            Err(format!(
                "field {:?} is ambiguous across {:?}; qualify it as alias.field or choose distinct input aliases",
                value, sources
            ))
        }
    }
}

fn input_field_candidates(
    inputs: &[Input],
    value: &str,
    default_input: Option<usize>,
    require_qualified: bool,
) -> (bool, Vec<(usize, usize)>) {
    let value = value.trim();
    let mut candidates: Vec<(usize, usize)> = Vec::new();
    let mut has_qualifier = false;
    for (at, _) in value.match_indices('.') {
        for (input_index, input) in inputs.iter().enumerate() {
            if !field_eq(&input.alias, &value[..at]) {
                continue;
            }
            has_qualifier = true;
            for (field_index, field) in input.fields.iter().enumerate() {
                if field
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| field_eq(name, value[at + 1..].trim()))
                {
                    candidates.push((input_index, field_index));
                }
            }
        }
    }
    // A literal dotted field name can also be valid. Do not silently
    // prefer the longest alias or a qualified interpretation over it.
    if !require_qualified {
        for (input_index, input) in inputs.iter().enumerate() {
            if default_input.is_some_and(|default| default != input_index) {
                continue;
            }
            for (field_index, field) in input.fields.iter().enumerate() {
                if field
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| field_eq(name, value))
                {
                    let candidate = (input_index, field_index);
                    if !candidates.contains(&candidate) {
                        candidates.push(candidate);
                    }
                }
            }
        }
    }
    (has_qualifier, candidates)
}

fn bracket_name(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

/// Preserve the user's join order. Each directed table pair is one edge;
/// subsequent edges must attach a new right input to the existing left
/// relation. Repeated edges append clauses (AND), never extra joins.
fn join_conditions(
    inputs: &[Input],
    conditions: &[String],
    join_type: &str,
) -> Result<Vec<Value>, String> {
    if conditions.is_empty() {
        return Err("multiple inputs need --join-on, e.g. left.KEY=right.KEY".into());
    }
    if !crate::model::JOIN_TYPES.contains(&join_type) {
        return Err(format!("unknown --join-type {:?}", join_type));
    }
    let mut edges: Vec<(usize, usize, Vec<Value>)> = Vec::new();
    for condition in conditions {
        // Every '=' may belong to a logical field name or be the join
        // operator. Resolve both sides against inputs before choosing it.
        let mut interpretations = Vec::new();
        let mut consider = |left: &str, right: &str| {
            let (_, lefts) = input_field_candidates(inputs, left, Some(0), inputs.len() > 2);
            let (_, rights) = input_field_candidates(inputs, right, Some(1), inputs.len() > 2);
            for l in &lefts {
                for r in &rights {
                    if !interpretations.contains(&(*l, *r)) {
                        interpretations.push((*l, *r));
                    }
                }
            }
        };
        for (at, _) in condition.match_indices('=') {
            consider(&condition[..at], &condition[at + 1..]);
        }
        if inputs.len() == 2 {
            consider(condition, condition);
        }
        let ((left_index, left_field_index), (right_index, right_field_index)) = match interpretations.as_slice() {
            [only] => *only,
            [] => return Err(format!(
                "cannot resolve --join-on {:?}: use known alias.field=alias.field names (both sides qualified with more than two inputs); use a full spec for expressions",
                condition
            )),
            _ => return Err(format!(
                "--join-on {:?} is ambiguous across known fields or '=' splits; choose distinct input aliases or use a full spec with explicit clauses",
                condition
            )),
        };
        let left_field = &inputs[left_index].fields[left_field_index];
        let right_field = &inputs[right_index].fields[right_field_index];
        if left_index == right_index {
            return Err(format!(
                "join condition {:?} must connect two different inputs",
                condition
            ));
        }
        let clause = json!({
            "leftExp": format!("{}.{}", bracket_name(&inputs[left_index].alias),
                bracket_name(left_field["name"].as_str().unwrap_or(""))),
            "operator": "=",
            "rightExp": format!("{}.{}", bracket_name(&inputs[right_index].alias),
                bracket_name(right_field["name"].as_str().unwrap_or(""))),
        });
        if let Some((_, _, clauses)) = edges
            .iter_mut()
            .find(|(l, r, _)| *l == left_index && *r == right_index)
        {
            if clauses.contains(&clause) {
                return Err(format!("duplicate --join-on condition {:?}", condition));
            }
            clauses.push(clause);
        } else {
            edges.push((left_index, right_index, vec![clause]));
        }
    }
    if edges.len() != inputs.len() - 1 {
        return Err(format!(
            "{} inputs need {} distinct table-pair joins, got {}; repeat a pair only for composite keys",
            inputs.len(), inputs.len() - 1, edges.len()
        ));
    }
    let mut joined = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (left, right, clauses) in edges {
        if joined.is_empty() {
            joined.insert(left);
        }
        if !joined.contains(&left) || !joined.insert(right) {
            return Err(format!(
                "join {} -> {} does not attach a new right input to the current left relation; order --join-on edges explicitly",
                inputs[left].alias, inputs[right].alias
            ));
        }
        out.push(
            json!({"leftTable":inputs[left].alias, "rightTable":inputs[right].alias,
            "joinType":join_type, "clauses":clauses}),
        );
    }
    if joined.len() != inputs.len() {
        return Err("join conditions do not connect every input".into());
    }
    Ok(out)
}

fn ts_string(value: &str) -> String {
    serde_json::to_string(value)
        .expect("serializing a string cannot fail")
        // Keep the literal valid for TypeScript's older JavaScript targets too.
        .replace('\u{2028}', r"\u2028")
        .replace('\u{2029}', r"\u2029")
}

fn ts_block_comment(value: &str) -> String {
    value.replace("*/", "* /")
}

/// Field list as TypeScript `DbFieldInfo` literals for script skeletons.
pub fn fields_ts(fields: &[FieldReq]) -> String {
    fields
        .iter()
        .filter_map(|f| match f {
            FieldReq::Explicit(v) => Some(v),
            FieldReq::Inherit { .. } => None,
        })
        .map(|f| {
            let dec = f.get("decimal").map(|d| format!(", decimal: {}", d)).unwrap_or_default();
            format!(
                "  {{ name: {}, dataType: FieldDataType.{}, length: {}{}, dbfield: {}, isDimension: {} }},",
                ts_string(f["name"].as_str().unwrap_or("")),
                f["dataType"].as_str().unwrap_or(""),
                f["length"],
                dec,
                ts_string(f["dbfield"].as_str().unwrap_or("")),
                f["isDimension"]
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

const PLACEHOLDER_TMPL: &str = r#"// tblgen: readiness=placeholder
/**
 * {{title_comment}}（占位）
 *
 * 物理表：{{table_comment}}
 * 状态：{{note_comment}}
 * 约定：数据源确认后按既有脚本规范补齐抽取（配置写顶部常量、不读 context.params、
 *       设计器预览按 context.isPreview 截断）；正式运行在未接入状态下显式报错。
 */

let fieldsInfo: DbFieldInfo[] = [
{{fields}}
];

/**
 * 返回脚本节点字段结构。
 */
function onProcessFields(context: IDataFlowScriptNodeContext): DbFieldInfo[] {
  return fieldsInfo;
}

/**
 * 占位加工：预览返回字段结构与零行，正式运行显式报错等待接入。
 */
function onProcessData(context: IDataFlowScriptNodeContext): DbTableInfo | any[][] {
  if (context.isPreview) {
    return null;
  }
  throw new Error({{error_string}});
}
"#;

const TRANSFORM_TMPL: &str = r#"// tblgen: readiness=transform-incomplete
/**
 * {{title_comment}}
 *
 * 物理表：{{table_comment}}
 * 输入：上游模型连到本脚本节点后流式读取；未连线时预览返回字段结构、正式运行显式报错。
 * 约定：配置写顶部常量、不读 context.params、设计器预览按 PREVIEW_MAX_ROWS 截断写出。
 */

let fieldsInfo: DbFieldInfo[] = [
{{fields}}
];

// 设计器预览时最多写出的行数，正式运行不截断
const PREVIEW_MAX_ROWS = 200;
// 补齐映射和写出后再启用，并删除文件顶部的未完成标记。
const TRANSFORM_READY = false;

function onProcessFields(context: IDataFlowScriptNodeContext): DbFieldInfo[] {
  return fieldsInfo;
}

function fieldIndex(input: FlowScriptNodeInputData): { [dbfield: string]: number } {
  let fields = input.getFields();
  let idx: { [dbfield: string]: number } = {};
  for (let i = 0; i < fields.length; i++) {
    idx[fields[i].dbfield] = i;
  }
  return idx;
}

function cell(row: any[], idx: { [dbfield: string]: number }, dbfield: string): any {
  let i = idx[dbfield];
  return i === undefined || row === null || row === undefined ? null : row[i];
}

function str(value: any): string {
  return value === null || value === undefined ? "" : String(value);
}

/**
 * 转换加工：逐行读上游输入，按字段顺序写出。在此补齐映射与计算逻辑。
 */
function onProcessData(context: IDataFlowScriptNodeContext): DbTableInfo | any[][] {
  if (!TRANSFORM_READY) {
    if (context.isPreview) {
      return null;
    }
    throw new Error({{transform_error_string}});
  }
  let output = context.getOutput();
  if (context.getInputCount() === 0) {
    if (context.isPreview) {
      return null;
    }
    throw new Error({{error_string}});
  }
  let input = context.getInput(0);
  let idx = fieldIndex(input);
  let maxRows = context.isPreview ? PREVIEW_MAX_ROWS : -1;
  let written = 0;
  while (input.hasNext()) {
    let row = input.nextRow();
    // TODO：按目标字段逐个取值计算后写出，示例：
    // output.writeRow([str(cell(row, idx, "SRC_FIELD"))]);
    // written++;
    if (maxRows > 0 && written >= maxRows) {
      console.info("预览模式：已写出 " + written + " 行，停止继续写出");
      break;
    }
  }
  console.info({{written_prefix_string}} + written + " 行");
  return null;
}
"#;

/// Script skeleton. `transform` reads one upstream input; otherwise a
/// placeholder that previews the field structure and fails at run time.
pub fn script_source(
    transform: bool,
    cn: &str,
    physical: &str,
    note: &str,
    fields: &[FieldReq],
) -> String {
    let mut template = if transform {
        TRANSFORM_TMPL
    } else {
        PLACEHOLDER_TMPL
    };
    let mut source = String::with_capacity(template.len());
    // Consume only the template. Encoded values can themselves contain placeholder text.
    while let Some((prefix, marker)) = template.split_once("{{") {
        let (slot, rest) = marker
            .split_once("}}")
            .expect("unclosed script template slot");
        let value = match slot {
            "title_comment" => ts_block_comment(cn),
            "table_comment" => ts_block_comment(physical),
            "note_comment" => ts_block_comment(note),
            "fields" => fields_ts(fields),
            "error_string" if transform => {
                ts_string(&format!("{physical} 未连线：请将上游模型连到本脚本节点"))
            }
            "error_string" => ts_string(&format!(
                "占位模型未接入：{physical} 数据来源确认后补齐加工"
            )),
            "transform_error_string" => {
                ts_string(&format!("转换模板未实现：{physical} 请补齐映射与写出逻辑"))
            }
            "written_prefix_string" => ts_string(&format!("{physical} 写出 ")),
            _ => unreachable!("unknown script template slot: {slot}"),
        };
        source.push_str(prefix);
        source.push_str(&value);
        template = rest;
    }
    source.push_str(template);
    source
}

/// Lowercase hex MD5 (RFC 1321), used for deterministic 32-hex script names.
pub fn md5_hex(input: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32)
        .collect();
    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    [a0, b0, c0, d0]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .map(|b| format!("{:02x}", b))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_templates_encode_each_context_once() {
        let title = "标题 */\n{physical} {{table_comment}}";
        let physical = "表\"\\\n🙂 */ {note} {{fields}}\u{2028}\u{2029}";
        let note = "说明 */\n{fields} {{error_string}}";
        let name = "显示\"\\\n中文🙂 // /* */ {fields} {{fields}}\u{2028}\u{2029}末";
        let fields = parse_fields(&format!("{name}=demo:C"), false).unwrap();

        for transform in [false, true] {
            let source = script_source(transform, title, physical, note, &fields);
            let (header, body) = source.split_once("*/").unwrap();
            assert!(header.contains("标题 * /\n{physical} {{table_comment}}"));
            assert!(header.contains("表\"\\\n🙂 * / {note} {{fields}}"));
            assert_eq!(
                header.contains("说明 * /\n{fields} {{error_string}}"),
                !transform
            );
            assert!(body.starts_with("\n\nlet fieldsInfo"));

            let (_, error) = body.split_once("throw new Error(").unwrap();
            let (error, _) = error.split_once(");\n").unwrap();
            let expected = if transform {
                format!("转换模板未实现：{physical} 请补齐映射与写出逻辑")
            } else {
                format!("占位模型未接入：{physical} 数据来源确认后补齐加工")
            };
            assert!(!error.contains(['\u{2028}', '\u{2029}']));
            assert_eq!(serde_json::from_str::<String>(error).unwrap(), expected);
            if transform {
                let (_, missing_input) = body.rsplit_once("throw new Error(").unwrap();
                let (missing_input, _) = missing_input.split_once(");\n").unwrap();
                assert_eq!(
                    serde_json::from_str::<String>(missing_input).unwrap(),
                    format!("{physical} 未连线：请将上游模型连到本脚本节点")
                );
                let (_, log) = body.rsplit_once("console.info(").unwrap();
                let (prefix, _) = log.split_once(" + written").unwrap();
                assert_eq!(
                    serde_json::from_str::<String>(prefix).unwrap(),
                    format!("{physical} 写出 ")
                );
            }
            assert_eq!(crate::script::declared_fields(&source)["DEMO"], name);
        }
    }

    #[test]
    fn md5_matches_reference() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"ods_demo"), "83273f6cc051e0131565a2508ce53779");
        assert_eq!(
            md5_hex("中文".as_bytes()),
            "a7bac2239fcdcb3a067903d8077c4a07"
        );
    }

    #[test]
    fn field_shorthand() {
        let f = parse_fields("m:C:7, amt:N:18.4:m, n:N:m, d:D", false).unwrap();
        let v: Vec<Value> = f
            .into_iter()
            .map(|x| match x {
                FieldReq::Explicit(v) => v,
                _ => panic!(),
            })
            .collect();
        assert_eq!(v[0]["length"], json!(7));
        assert_eq!(
            (v[1]["decimal"].clone(), v[1]["isDimension"].clone()),
            (json!(4), json!(false))
        );
        assert_eq!(
            (v[2]["length"].clone(), v[2]["decimal"].clone()),
            (json!(18), json!(2))
        );
        assert_eq!(v[3]["length"], json!(0));
        assert!(parse_fields("x", false).is_err());
        let v = match &parse_fields("统计年月=stat_month:C:7", false).unwrap()[0] {
            FieldReq::Explicit(v) => v.clone(),
            _ => panic!(),
        };
        assert_eq!(
            (v["name"].clone(), v["dbfield"].clone()),
            (json!("统计年月"), json!("STAT_MONTH"))
        );
        assert!(
            parse_fields("统计年月:C:7", false).is_err(),
            "Chinese name needs an explicit dbfield"
        );
        assert!(parse_fields("a=1x:C", false).is_err());
        assert!(matches!(
            parse_fields("x", true).unwrap()[0],
            FieldReq::Inherit { .. }
        ));
    }

    #[test]
    fn inherit_name_dbfield() {
        // bare name and name=dbfield inherit the upstream definition; the
        // dbfield override is validated as an ASCII ident BEFORE upper-casing
        let f = parse_fields("车辆VIN=vin, plain, n==d", true);
        assert!(f.is_err(), "double '=' must be rejected: {:?}", f);
        let f = parse_fields("车辆VIN=vin, plain", true).unwrap();
        match &f[0] {
            FieldReq::Inherit { name, dbfield } => {
                assert_eq!(name, "车辆VIN");
                assert_eq!(dbfield.as_deref(), Some("VIN"));
            }
            _ => panic!("expected Inherit"),
        }
        match &f[1] {
            FieldReq::Inherit { name, dbfield } => {
                assert_eq!(name, "plain");
                assert_eq!(*dbfield, None);
            }
            _ => panic!("expected Inherit"),
        }
        // typed syntax is unchanged: a TYPE segment still parses Explicit
        let f2 = parse_fields("x:C", true).unwrap();
        assert!(matches!(f2[0], FieldReq::Explicit(_)));
        // non-ASCII dbfield override rejected before upper-casing
        assert!(parse_fields("x=列:C", true).is_err() || parse_fields("x=列", true).is_err());
    }

    fn input(alias: &str, fields: Vec<Value>) -> Input {
        Input {
            reference: format!("../{}/x.tbl", alias),
            alias: alias.into(),
            fields,
        }
    }

    #[test]
    fn dsl_spec_dbfield_override_and_join_ambiguity() {
        let c = Common {
            table: "t".into(),
            schema: None,
            datasource: None,
            extract: false,
            version: None,
        };
        // upstream keeps its own dbfield; the override lands only on the
        // model's Output fields
        let vin = json!({"name":"车辆VIN","dbfield":"VIN_RAW","dataType":"C",
                         "length":100,"isDimension":true});
        let other = json!({"name":"other","dbfield":"OTHER","dataType":"C",
                           "length":100,"isDimension":true});
        let spec = dsl_spec(
            &c,
            &[input("up", vec![vin.clone(), other.clone()])],
            Some(&parse_fields("车辆VIN=vin", true).unwrap()),
            None,
            "LeftJoin",
        )
        .unwrap();
        assert_eq!(spec["version"], json!(SAVE_VERSION), "default version");
        let nodes = spec["nodes"].as_array().unwrap();
        assert_eq!(
            nodes[0]["fields"][0]["dbfield"],
            json!("VIN_RAW"),
            "upstream ModelTable definition must stay untouched"
        );
        let out = nodes.iter().find(|n| n["key"] == "out").unwrap();
        assert_eq!(
            out["fields"][0]["dbfield"],
            json!("VIN"),
            "override materializes on the Output field"
        );
        assert_eq!(out["fields"][0]["name"], json!("车辆VIN"));
        // unselected upstream field is dropped via RemoveField, no steps:[]
        let sel = nodes.iter().find(|n| n["type"] == "Select").unwrap();
        assert!(sel["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["type"] == "RemoveField"));

        // two inputs sharing a field name -> Join field carries inputNode;
        // a unique name does not
        let shared = json!({"name":"k","dbfield":"K","dataType":"C",
                            "length":20,"isDimension":true});
        let only_b = json!({"name":"w","dbfield":"W","dataType":"N",
                            "length":18,"decimal":2,"isDimension":false});
        let spec2 = dsl_spec(
            &c,
            &[
                input("l", vec![shared.clone()]),
                input("r", vec![shared.clone(), only_b.clone()]),
            ],
            Some(&parse_fields("l.k,w", true).unwrap()),
            Some("k"),
            "InnerJoin",
        )
        .unwrap();
        let jn = spec2["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["type"] == "Join")
            .unwrap();
        let jfs = jn["fields"].as_array().unwrap();
        let kf = jfs.iter().find(|f| f["name"] == "k").unwrap();
        assert_eq!(kf["inputNode"], json!("l"), "ambiguous name gets inputNode");
        assert!(kf.get("dataType").is_none(), "Join fields are name-only");
        let wf = jfs.iter().find(|f| f["name"] == "w").unwrap();
        assert!(wf.get("inputNode").is_none(), "unique name stays bare");
        // no-op seed Select carries no empty steps array
        let sel2 = spec2["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["type"] == "Select")
            .unwrap();
        assert!(
            sel2.get("steps")
                .and_then(Value::as_array)
                .map(|s| !s.is_empty())
                .unwrap_or(true),
            "steps must be absent or non-empty: {:?}",
            sel2
        );
    }

    #[test]
    fn read_input_folders_order_and_stale_cache() {
        let dir = std::env::temp_dir().join(format!("tblgen-newtest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("up.tbl");
        // interleaved measure/dimension partition order, a nested folder,
        // numeric-string length, and a stale Output order that is NOT a
        // clean permutation (extra name) -> partition order must win
        let doc = json!({
            "dimensions":[{"name":"d1","dataType":"C","isDimension":true},
                {"name":"grp","isFolder":true,"children":[
                    {"name":"d2","dataType":"C","isDimension":true},
                    {"name":"refonly"},
                    {"name":"d3","dataType":"N","isDimension":true,"length":"12"}]}],
            "measures":[{"name":"m1","dataType":"N","isDimension":false,"decimal":"4"}],
            "dataFlow":{"nodes":{"default":{"fields":[
                {"name":"m1"},{"name":"d1"},{"name":"ghost"},{"name":"d2"}]}}}
        });
        std::fs::write(&p, serde_json::to_string(&doc).unwrap()).unwrap();
        let input = read_input("up.tbl", &p).unwrap();
        let names: Vec<&str> = input
            .fields
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect();
        // stale cache (ghost + missing d3/m1 order) is not a permutation:
        // authoritative partition order is kept, folder children inlined
        assert_eq!(names, vec!["d1", "d2", "d3", "m1"]);
        assert_eq!(
            input.fields[2]["length"],
            json!(12),
            "numeric string normalized"
        );
        assert_eq!(input.fields[3]["decimal"], json!(4));
        assert!(input.fields.iter().all(|f| f.get("isFolder").is_none()));

        // clean permutation -> saved Output order wins
        let doc2 = doc.clone();
        let mut doc2 = doc2;
        doc2["dataFlow"]["nodes"]["default"]["fields"] = json!(["m1", "d3", "d2", "d1"]
            .iter()
            .map(|n| json!({"name":n}))
            .collect::<Vec<_>>());
        std::fs::write(&p, serde_json::to_string(&doc2).unwrap()).unwrap();
        let input2 = read_input("up.tbl", &p).unwrap();
        let names2: Vec<&str> = input2
            .fields
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names2,
            vec!["m1", "d3", "d2", "d1"],
            "clean permutation reorders"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_input_folder_with_stray_type_is_not_a_field() {
        // a folder/hierarchy container is NEVER itself a field — even when
        // it carries stray name/dataType keys alongside isFolder.
        let dir = std::env::temp_dir().join(format!("tblgen-folder-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("up.tbl");
        let doc = json!({
            "dimensions":[
                {"name":"grp","isFolder":true,"dataType":"C","isDimension":true,
                 "children":[{"name":"d1","dataType":"C","isDimension":true}]},
                {"name":"grp2","isHierarchy":true,"name2":"x",
                 "children":[{"name":"d2","dataType":"N","isDimension":true}]}],
            "measures":[]
        });
        std::fs::write(&p, serde_json::to_string(&doc).unwrap()).unwrap();
        let input = read_input("up.tbl", &p).unwrap();
        let names: Vec<&str> = input
            .fields
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["d1", "d2"],
            "containers must not leak as fields"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn permutation_positions_rejects_duplicates_both_ways() {
        let f = |n: &str| json!({"name": n});
        // duplicate folded names in the COLLECTED fields -> no permutation
        let dup_fields = vec![f("A"), f("a")];
        let order: Vec<String> = vec!["A".into(), "B".into()];
        assert!(permutation_positions(&dup_fields, &order).is_none());
        // duplicate folded names in the SAVED order -> no permutation
        let fields = vec![f("A"), f("B")];
        let dup_order: Vec<String> = vec!["a".into(), "A".into()];
        assert!(permutation_positions(&fields, &dup_order).is_none());
        // a clean duplicate-free permutation still resolves
        let ok_order: Vec<String> = vec!["b".into(), "A".into()];
        let pos = permutation_positions(&fields, &ok_order).expect("clean permutation");
        assert_eq!(pos["A"], 1);
        assert_eq!(pos["B"], 0);
    }
}
