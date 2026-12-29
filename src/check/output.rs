use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{err, projection::parse_qualified, src, warn};
use crate::model::{cite, evolve_names, has_ascii_dbfield, ptr_escape, skipped_field, Diag};

// Cumulative limits include cached layouts and names being expanded. They
// bound this optional analysis; exceeding either is reported as unverified.
const REFRESH_FIELD_BUDGET: usize = 65_536;
const REFRESH_NAME_BYTES_BUDGET: usize = 16 * 1024 * 1024;

#[derive(Debug)]
struct RefreshLimit;

struct RefreshBudget {
    fields_remaining: usize,
    bytes_remaining: usize,
}

impl RefreshBudget {
    fn take(&mut self, fields: usize, bytes: usize) -> Result<(), RefreshLimit> {
        let fields_remaining = self
            .fields_remaining
            .checked_sub(fields)
            .ok_or(RefreshLimit)?;
        let bytes_remaining = self
            .bytes_remaining
            .checked_sub(bytes)
            .ok_or(RefreshLimit)?;
        self.fields_remaining = fields_remaining;
        self.bytes_remaining = bytes_remaining;
        Ok(())
    }

    fn clone_shape(&mut self, shape: &RefreshShape) -> Result<RefreshShape, RefreshLimit> {
        for name in &shape.names {
            self.take(1, name.len())?;
        }
        Ok(shape.clone())
    }
}

/// A lower bound on the columns a refresh can inherit. Incomplete shapes
/// retain independently proven names; they never authorize guessed Join suffixes.
#[derive(Clone, Default)]
struct RefreshShape {
    names: Vec<String>,
    complete: bool,
}

fn visible(field: &Value) -> bool {
    field["hidden"] != true && !skipped_field(field)
}

fn nonempty<'a>(field: &'a Value, key: &str) -> Option<&'a str> {
    field[key].as_str().filter(|name| !name.is_empty())
}

fn declared_shape(node: &Value, budget: &mut RefreshBudget) -> Result<RefreshShape, RefreshLimit> {
    let Some(fields) = node["fields"].as_array() else {
        return Ok(RefreshShape::default());
    };
    let mut shape = RefreshShape {
        names: Vec::new(),
        complete: true,
    };
    for field in fields.iter().filter(|field| visible(field)) {
        if let Some(name) = nonempty(field, "name") {
            budget.take(1, name.len())?;
            shape.names.push(name.to_owned());
        } else {
            shape.complete = false;
        }
    }
    Ok(shape)
}

/// A visible saved entry wins over a hidden mirror of the same binding.
/// Different visible aliases make only that binding uncertain.
fn saved_name<'a>(entries: &[&'a Value]) -> Result<Option<&'a str>, ()> {
    let mut name = None;
    for field in entries.iter().filter(|field| visible(field)) {
        let current = nonempty(field, "name").ok_or(())?;
        match name {
            Some(previous) if !crate::model::field_eq(previous, current) => return Err(()),
            None => name = Some(current),
            _ => {}
        }
    }
    Ok(name)
}

fn refresh_select(
    mut shape: RefreshShape,
    node: &Value,
    budget: &mut RefreshBudget,
) -> Result<RefreshShape, RefreshLimit> {
    if let Some(steps) = node.get("steps") {
        let Some(steps) = steps.as_array() else {
            return Ok(RefreshShape::default());
        };
        for step in steps {
            if step["type"] == "AddField" {
                if let Some(name) = nonempty(&step["addField"], "name") {
                    if !shape
                        .names
                        .iter()
                        .any(|current| crate::model::field_eq(current, name))
                    {
                        budget.take(1, name.len())?;
                    }
                }
            } else if step["type"] == "Refactor" {
                if let Some(name) = nonempty(&step["refactor"], "rename") {
                    budget.take(0, name.len())?;
                }
            }
            match evolve_names(&mut shape.names, step) {
                Ok(true) => {}
                // The wire executor skips AddField when the name already exists.
                Err(_) if step["type"] == "AddField" => {}
                _ => {
                    shape.names.clear();
                    shape.complete = false;
                }
            }
        }
    }
    let Some(fields) = node["fields"].as_array() else {
        return Ok(shape);
    };
    let mut by_name: HashMap<String, Vec<&Value>> = HashMap::new();
    let mut by_input: HashMap<String, Vec<&Value>> = HashMap::new();
    for field in fields {
        let Some(name) = nonempty(field, "name") else {
            continue;
        };
        by_name.entry(name.to_uppercase()).or_default().push(field);
        // Computed columns are identified by their post-step name. Their
        // inputField, if saved, is not a rename of another current column.
        if !nonempty(field, "exp").is_some_and(|exp| !exp.trim().is_empty()) {
            let input = nonempty(field, "inputField").unwrap_or(name);
            by_input
                .entry(input.to_uppercase())
                .or_default()
                .push(field);
        }
    }
    let mut renamed = Vec::with_capacity(shape.names.len());
    for mut name in shape.names.drain(..) {
        let key = name.to_uppercase();
        // Refactor has already evolved the name. Applying its old inputField
        // again would confuse a newly added column that reuses the old name.
        let entries = by_name.get(&key).or_else(|| by_input.get(&key));
        match entries.map(|entries| saved_name(entries)) {
            None => renamed.push(name),
            Some(Ok(Some(saved))) => {
                if name != saved {
                    budget.take(0, saved.len())?;
                    name = saved.to_owned();
                }
                renamed.push(name);
            }
            Some(Ok(None)) => {}
            Some(Err(())) => shape.complete = false,
        }
    }
    shape.names = renamed;
    Ok(shape)
}

fn refreshable_join(node: &Value) -> bool {
    let Some(inputs) = node["inputNodes"].as_array() else {
        return false;
    };
    let Some(conditions) = node["joinConditions"].as_array() else {
        return false;
    };
    inputs.len() >= 2
        && conditions.len() + 1 == inputs.len()
        && conditions.iter().all(|condition| {
            matches!(
                condition["joinType"].as_str(),
                Some("LeftJoin" | "FullJoin")
            ) || (node["keepRepeatFields"] == true
                && matches!(
                    condition["joinType"].as_str(),
                    Some("InnerJoin" | "RightJoin" | "CrossJoin")
                ))
        })
}

fn join_binding(field: &Value) -> Option<(String, String)> {
    let input = nonempty(field, "inputField").or_else(|| nonempty(field, "name"))?;
    // As in check_direct_inputs, a qualified reference identifies the actual
    // predecessor even when a stale inputNode is also present.
    let (alias, name) = parse_qualified(input)
        .or_else(|| Some((nonempty(field, "inputNode")?.to_owned(), input.to_owned())))?;
    Some((alias.to_uppercase(), name.to_uppercase()))
}

fn allocate_join_name(
    base: &str,
    used: &mut HashSet<String>,
    uncertain: &HashSet<String>,
    next_suffix: &mut HashMap<String, usize>,
    budget: &mut RefreshBudget,
) -> Result<Option<String>, RefreshLimit> {
    let folded = base.to_uppercase();
    if uncertain.contains(&folded) {
        return Ok(None);
    }
    if used.insert(folded.clone()) {
        budget.take(1, base.len())?;
        return Ok(Some(base.to_owned()));
    }
    let suffix = next_suffix.entry(folded).or_insert(1);
    loop {
        let digits = suffix.ilog10() as usize + 1;
        budget.take(0, base.len().checked_add(digits + 2).ok_or(RefreshLimit)?)?;
        let name = format!("{base}({suffix})");
        let folded = name.to_uppercase();
        if uncertain.contains(&folded) {
            return Ok(None);
        }
        *suffix += 1;
        if used.insert(folded) {
            budget.take(1, 0)?;
            return Ok(Some(name));
        }
    }
}

fn refresh_join(
    node: &Value,
    nodes: &serde_json::Map<String, Value>,
    cache: &HashMap<String, RefreshShape>,
    budget: &mut RefreshBudget,
) -> Result<RefreshShape, RefreshLimit> {
    let Some(inputs) = node["inputNodes"].as_array() else {
        return Ok(RefreshShape::default());
    };
    let mut input_keys = HashSet::new();
    let mut aliases = HashSet::new();
    for input in inputs {
        let Some(key) = input.as_str() else {
            return Ok(RefreshShape::default());
        };
        let Some(parent) = nodes.get(key) else {
            return Ok(RefreshShape::default());
        };
        if !input_keys.insert(key)
            || !aliases.insert(nonempty(parent, "alias").unwrap_or(key).to_uppercase())
        {
            // The same runtime alias cannot distinguish two input roles.
            return Ok(RefreshShape::default());
        }
    }
    let mut bindings: HashMap<(String, String), Vec<&Value>> = HashMap::new();
    for field in node["fields"].as_array().into_iter().flatten() {
        if let Some(binding) = join_binding(field) {
            bindings.entry(binding).or_default().push(field);
        }
    }
    let inputs_complete = inputs.iter().all(|key| {
        key.as_str()
            .and_then(|key| cache.get(key))
            .is_some_and(|shape| shape.complete)
    });
    let mut shape = RefreshShape {
        names: Vec::new(),
        complete: inputs_complete,
    };
    let mut used = HashSet::new();
    let mut uncertain = HashSet::new();
    let mut next_suffix = HashMap::new();
    // Reserve possible names of ambiguous saved bindings. A later unrelated
    // basename remains provable; allocation touching one of these names stops.
    for entries in bindings.values() {
        if saved_name(entries).is_err() {
            uncertain.extend(
                entries
                    .iter()
                    .filter_map(|field| nonempty(field, "name"))
                    .map(str::to_uppercase),
            );
        }
    }
    for key in inputs {
        let Some(key) = key.as_str() else {
            shape.complete = false;
            continue;
        };
        let Some(input) = nodes.get(key) else {
            shape.complete = false;
            continue;
        };
        let Some(parent) = cache.get(key) else {
            shape.complete = false;
            continue;
        };
        let alias = nonempty(input, "alias").unwrap_or(key).to_uppercase();
        for name in &parent.names {
            if let Some(entries) = bindings.get(&(alias.clone(), name.to_uppercase())) {
                match saved_name(entries) {
                    Ok(saved) => {
                        let display = saved
                            .or_else(|| entries.first().and_then(|field| nonempty(field, "name")))
                            .unwrap_or(name);
                        let folded = display.to_uppercase();
                        if !used.insert(folded.clone()) || uncertain.contains(&folded) {
                            uncertain.insert(folded);
                            shape.complete = false;
                        } else if saved.is_some() {
                            budget.take(1, display.len())?;
                            shape.names.push(display.to_owned());
                        }
                    }
                    Err(()) => shape.complete = false,
                }
            } else if inputs_complete {
                if let Some(display) =
                    allocate_join_name(name, &mut used, &uncertain, &mut next_suffix, budget)?
                {
                    shape.names.push(display);
                } else {
                    shape.complete = false;
                }
            }
            // An incomplete predecessor may contribute other names, so an
            // unbound column's generated suffix cannot be proved here.
        }
    }
    shape
        .names
        .retain(|name| !uncertain.contains(&name.to_uppercase()));
    Ok(shape)
}

/// Compute each relevant ancestor once. Cycles, unknown shapes and opaque
/// steps cannot turn saved Select fields into an executable projection.
fn refresh_shape(
    nodes: &serde_json::Map<String, Value>,
    start: &str,
) -> Result<RefreshShape, RefreshLimit> {
    // Bound both retained layouts and expansion work. A compact shared DAG
    // can still have exponential width even though traversal is iterative.
    let mut budget = RefreshBudget {
        fields_remaining: REFRESH_FIELD_BUDGET,
        bytes_remaining: REFRESH_NAME_BYTES_BUDGET,
    };
    // A shape read by a single consumer is moved rather than cloned, so a
    // linear Select chain retains one layout and is charged once, not once per
    // node. Shared parents are still cloned and charged.
    let mut consumers: HashMap<&str, usize> = HashMap::new();
    for node in nodes.values() {
        for input in node["inputNodes"].as_array().into_iter().flatten() {
            if let Some(input) = input.as_str() {
                *consumers.entry(input).or_default() += 1;
            }
        }
    }
    let mut cache: HashMap<String, RefreshShape> = HashMap::new();
    let mut done = HashSet::new();
    let mut active = HashSet::new();
    let mut stack = vec![(start.to_owned(), false)];
    while let Some((key, exit)) = stack.pop() {
        if exit {
            active.remove(&key);
            if done.contains(&key) {
                continue;
            }
            let Some(node) = nodes.get(&key) else {
                continue;
            };
            let shape = if node["type"] == "Select" {
                let parent = node["inputNodes"].as_array().and_then(|inputs| {
                    let [parent] = inputs.as_slice() else {
                        return None;
                    };
                    parent.as_str()
                });
                let shape = match parent {
                    Some(parent) if consumers.get(parent) == Some(&1) => {
                        cache.remove(parent).unwrap_or_default()
                    }
                    Some(parent) => match cache.get(parent) {
                        Some(parent) => budget.clone_shape(parent)?,
                        None => RefreshShape::default(),
                    },
                    None => RefreshShape::default(),
                };
                refresh_select(shape, node, &mut budget)?
            } else if node["type"] == "Join" && refreshable_join(node) {
                refresh_join(node, nodes, &cache, &mut budget)?
            } else {
                declared_shape(node, &mut budget)?
            };
            done.insert(key.clone());
            cache.insert(key, shape);
            continue;
        }
        if done.contains(&key) {
            continue;
        }
        if !active.insert(key.clone()) {
            done.insert(key.clone());
            cache.insert(key, RefreshShape::default());
            continue;
        }
        let Some(node) = nodes.get(&key) else {
            active.remove(&key);
            done.insert(key.clone());
            cache.insert(key, RefreshShape::default());
            continue;
        };
        stack.push((key.clone(), true));
        if node["type"] == "Select" || (node["type"] == "Join" && refreshable_join(node)) {
            for parent in node["inputNodes"].as_array().into_iter().flatten().rev() {
                if let Some(parent) = parent.as_str() {
                    stack.push((parent.to_owned(), false));
                }
            }
        }
    }
    Ok(cache.remove(start).unwrap_or_default())
}

/// Top-level partitions are the model's output contract. A folder is never
/// a field, even if a designer saved stray field-like attributes on it.
fn refresh_contract(tbl: &Value) -> Option<HashSet<String>> {
    let mut stack = Vec::new();
    let mut present = false;
    for key in ["dimensions", "measures"] {
        if let Some(value) = tbl.get(key) {
            present = true;
            if !value.is_array() {
                return None;
            }
            stack.push(value);
        }
    }
    if !present {
        return None;
    }
    let mut inputs = HashSet::new();
    while let Some(value) = stack.pop() {
        match value {
            Value::Array(values) => stack.extend(values.iter().rev()),
            Value::Object(object) => {
                let mut container = object.get("isFolder").and_then(Value::as_bool) == Some(true)
                    || object.get("isHierarchy").and_then(Value::as_bool) == Some(true);
                for key in PARTITION_CONTAINERS {
                    if let Some(child) = object.get(key).filter(|child| child.is_array()) {
                        container = true;
                        stack.push(child);
                    }
                }
                if !container && !skipped_field(value) && looks_like_field(object) {
                    if let Some(input) =
                        nonempty(value, "inputField").or_else(|| nonempty(value, "name"))
                    {
                        inputs.insert(input.to_uppercase());
                    }
                }
            }
            _ => {}
        }
    }
    Some(inputs)
}

fn check_refresh_inputs(
    diags: &mut Vec<Diag>,
    tbl: &Value,
    nodes: &serde_json::Map<String, Value>,
    output: &Value,
) {
    let Some(contract) = refresh_contract(tbl) else {
        return;
    };
    let Some(inputs) = output["inputNodes"].as_array() else {
        return;
    };
    let [input] = inputs.as_slice() else { return };
    let Some(input) = input.as_str() else { return };
    let shape = match refresh_shape(nodes, input) {
        Ok(shape) => shape,
        Err(RefreshLimit) => {
            diags.push(warn(
                "/dataFlow/nodes/default/fields".into(),
                "output.refresh.limit",
                "tblgen offline Output refresh inference budget",
                format!("Offline refresh inference exceeded its cumulative budget of {REFRESH_FIELD_BUDGET} field names or {REFRESH_NAME_BYTES_BUDGET} name bytes (16 MiB); the output refresh risk remains unverified, so absence of output.refresh.passthrough is not evidence of a safe projection"),
            ));
            return;
        }
    };
    let extra: Vec<_> = shape
        .names
        .into_iter()
        .filter(|name| !contract.contains(&name.to_uppercase()))
        .collect();
    if !extra.is_empty() {
        diags.push(warn(
            "/dataFlow/nodes/default/fields".into(),
            "output.refresh.passthrough",
            "web/static-file/dw/dataflow/nodeimpl.ts Output.BuilderContributor#getFields",
            format!("Offline refresh inference found predecessor fields outside the top-level output contract: {extra:?}; these are logical names, not original-field labels or evidence of physical table columns"),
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
    if def["type"] == "Output" {
        check_refresh_inputs(diags, tbl, nodes_obj, def);
    }
    let Some(farr) = def.get("fields").and_then(Value::as_array) else {
        return;
    };
    if farr.is_empty() {
        return;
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
            if looks_like_field(o) && !has_ascii_dbfield(v) {
                diags.push(warn(
                    format!("{}/{}/dbfield", base, idx),
                    "extract.dbfield",
                    &src(cite::LOADER, "1406", "DwTableLoader#toList"),
                    "extractDataEnabled is set but this output field has no ASCII dbfield",
                ));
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
    #[test]
    fn refresh_budget_checks_both_resources_before_cloning() {
        let shape = super::RefreshShape {
            names: vec!["酒店".to_owned()],
            complete: true,
        };
        let mut bytes_short = super::RefreshBudget {
            fields_remaining: 2,
            bytes_remaining: 5,
        };
        assert!(bytes_short.clone_shape(&shape).is_err());
        assert_eq!(bytes_short.fields_remaining, 2);
        assert_eq!(bytes_short.bytes_remaining, 5);
        let mut fields_short = super::RefreshBudget {
            fields_remaining: 0,
            bytes_remaining: 6,
        };
        assert!(fields_short.clone_shape(&shape).is_err());
        assert_eq!(fields_short.bytes_remaining, 6);
        let mut exact = super::RefreshBudget {
            fields_remaining: 1,
            bytes_remaining: 6,
        };
        assert_eq!(exact.clone_shape(&shape).unwrap().names, shape.names);
        assert_eq!((exact.fields_remaining, exact.bytes_remaining), (0, 0));
    }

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
