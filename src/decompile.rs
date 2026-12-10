//! `decompile` — `.tbl` wire object -> spec-format v1 document.
//!
//! Strategy: build a generated-form candidate (typed nodes/steps where the
//! wire fits the closed schema, `rawNode`/`rawStep` escapes otherwise), then
//! verify by recompiling and comparing against the normalized input
//! (`dataFlow.nodes.*.lastModifyTime` stripped, object order ignored).
//! Supported saving-style differences become constrained `wire` hints;
//! field values are still derived by the compiler. Exact normalized match
//! -> generated form. A graph with nonempty node keys and object bodies
//! can fall back to a verbatim archive, timestamps included. Tables without
//! a declared or present dataFlow use `rawTable`.

use serde_json::{Map, Value};

use crate::gen::generate_for_comparison;
use crate::model::*;

/// Decompile a parsed `.tbl` object into a spec document.
pub fn decompile(tbl: &Value) -> Result<Value, Diag> {
    decompile_with_diagnostics(tbl).map(|(spec, _)| spec)
}

/// Decompile without hiding why a node or a complete model stays opaque.
/// Diagnostics describe the input wire, except candidate compilation errors
/// whose message explicitly identifies the candidate spec path.
pub fn decompile_with_diagnostics(tbl: &Value) -> Result<(Value, Vec<Diag>), Diag> {
    if !tbl.is_object() {
        return Err(Diag::spec(
            "",
            "structure.tbl",
            ".tbl must be a JSON object",
        ));
    }
    let declares_flow = tbl
        .pointer("/properties/modelDataType")
        .and_then(Value::as_str)
        == Some("DataFlow");
    match tbl.get("dataFlow") {
        Some(flow) => {
            // a present-but-malformed dataFlow must be REJECTED, not
            // archived as rawTable — the result could never regenerate.
            let ok = flow.get("nodes").map(Value::is_object).unwrap_or(false);
            if !ok {
                return Err(Diag::wire(
                    "/dataFlow",
                    "structure.dataFlow",
                    "",
                    "dataFlow.nodes must be an object",
                ));
            }
        }
        None => {
            if declares_flow {
                return Err(Diag::wire(
                    "/dataFlow",
                    "structure.dataFlow",
                    "",
                    "properties.modelDataType is \"DataFlow\" but dataFlow is missing",
                ));
            }
            // nonflow: not assessed, verbatim snapshot
            return Ok((
                serde_json::json!({"format": 1, "rawTable": tbl}),
                Vec::new(),
            ));
        }
    }

    let mut diags = Vec::new();
    let expected = normalize(tbl);
    if let Some(mut candidate) = try_generated(tbl, &mut diags) {
        match generate_for_comparison(&candidate) {
            Ok(mut wire) => {
                if wire == expected {
                    return Ok((candidate, diags));
                }
                if infer_output_origin_policy(&mut candidate, &expected, &wire) {
                    match generate_for_comparison(&candidate) {
                        Ok(created) => wire = created,
                        Err(e) => {
                            diags.push(candidate_error(e));
                            return Ok((archive_form(tbl)?, diags));
                        }
                    }
                }
                infer_wire_hints(&mut candidate, &expected, &wire);
                match generate_for_comparison(&candidate) {
                    Ok(compatible) if compatible == expected => return Ok((candidate, diags)),
                    Ok(compatible) => {
                        let path = first_difference(&expected, &compatible, "").unwrap_or_default();
                        let message = if path.ends_with("/originalNode")
                            || path.ends_with("/originalField")
                        {
                            "saved lineage cannot be proven from the current typed graph and supported field creators; preserved the complete archive"
                        } else {
                            "generated form would change a field or unsupported wire value; preserved the complete archive"
                        };
                        diags.push(Diag::wire(path, "warn.decompile.archive", "", message));
                    }
                    Err(e) => diags.push(candidate_error(e)),
                }
            }
            Err(e) => diags.push(candidate_error(e)),
        }
    } else {
        diags.push(Diag::wire("/dataFlow", "warn.decompile.archive", "",
            "one or more wire values cannot be represented by generated nodes; preserved the complete archive"));
    }
    Ok((archive_form(tbl)?, diags))
}

/// A designer may name the immediate creator of an AddField/pivot column.
/// Try the explicit, restricted Output policy only for such a saved claim;
/// the compiler proves creators independently, and exact comparison below
/// still rejects any fabricated or unsupported original* values.
fn infer_output_origin_policy(spec: &mut Value, original: &Value, emitted: &Value) -> bool {
    let Some(original_nodes) = original
        .pointer("/dataFlow/nodes")
        .and_then(Value::as_object)
    else {
        return false;
    };
    let Some(nodes) = spec.get_mut("nodes").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    for node in nodes {
        if node.get("type").and_then(Value::as_str) != Some("Output") {
            continue;
        }
        let Some(key) = node.get("key").and_then(Value::as_str) else {
            continue;
        };
        let Some(before) = original_nodes.get(key) else {
            continue;
        };
        let Some(after) = emitted
            .pointer("/dataFlow/nodes")
            .and_then(|ns| ns.get(key))
        else {
            continue;
        };
        let Some(input) = before
            .get("inputNodes")
            .and_then(Value::as_array)
            .and_then(|ns| ns.first())
            .and_then(Value::as_str)
        else {
            continue;
        };
        let Some(pred) = original_nodes.get(input) else {
            continue;
        };
        let alias = pred.get("alias").and_then(Value::as_str).unwrap_or(input);
        let Some(old_fields) = before.get("fields").and_then(Value::as_array) else {
            continue;
        };
        let Some(new_fields) = after.get("fields").and_then(Value::as_array) else {
            continue;
        };
        let claims_creator = old_fields.iter().any(|f| {
            f.get("originalNode")
                .and_then(Value::as_str)
                .is_some_and(|n| field_eq(n, alias))
                && f.get("originalField")
                    .and_then(Value::as_str)
                    .is_some_and(|n| !n.is_empty())
                && new_fields
                    .iter()
                    .find(|g| g.get("name") == f.get("name"))
                    .is_some_and(|g| {
                        g.get("originalNode") != f.get("originalNode")
                            || g.get("originalField") != f.get("originalField")
                    })
        });
        if claims_creator {
            node.as_object_mut()
                .unwrap()
                .insert("originPolicy".into(), Value::from("creation"));
            changed = true;
        }
    }
    changed
}

fn candidate_error(e: Diag) -> Diag {
    Diag::wire(
        "/dataFlow",
        "warn.decompile.archive",
        "",
        format!(
            "generated candidate failed {} at spec {}: {}; preserved the complete archive",
            e.rule, e.path, e.message
        ),
    )
}

/// Strip `dataFlow.nodes.*.lastModifyTime` — the only normalized-away wire
/// key (wall-clock cache hint). Everything else compares verbatim.
fn normalize(tbl: &Value) -> Value {
    let mut out = tbl.clone();
    if let Some(nodes) = out
        .pointer_mut("/dataFlow/nodes")
        .and_then(Value::as_object_mut)
    {
        for (_, node) in nodes.iter_mut() {
            if let Some(nobj) = node.as_object_mut() {
                nobj.remove("lastModifyTime");
            }
        }
    }
    out
}

/// Record only reversible saving choices. This deliberately does not store
/// original field values: later edits must use freshly computed provenance,
/// output metadata and partitions, never a snapshot overlay.
fn infer_wire_hints(spec: &mut Value, original: &Value, emitted: &Value) {
    let root = container_hints(original, emitted, None, None);
    if !root.is_empty() {
        spec.as_object_mut()
            .unwrap()
            .insert("wire".into(), Value::Object(root));
    }
    let Some(nodes) = spec.get_mut("nodes").and_then(Value::as_array_mut) else {
        return;
    };
    for node in nodes {
        let Some(ty) = node.get("type").and_then(Value::as_str) else {
            continue;
        };
        let Some(key) = node.get("key").and_then(Value::as_str) else {
            continue;
        };
        let p = format!("/dataFlow/nodes/{}", ptr_escape(key));
        let (Some(before), Some(after)) = (original.pointer(&p), emitted.pointer(&p)) else {
            continue;
        };
        let input_alias = before
            .get("inputNodes")
            .and_then(Value::as_array)
            .and_then(|inputs| inputs.first())
            .and_then(Value::as_str)
            .and_then(|input| {
                original
                    .pointer("/dataFlow/nodes")?
                    .get(input)
                    .and_then(|n| n.get("alias").and_then(Value::as_str).or(Some(input)))
            });
        let hints = container_hints(before, after, Some(ty), input_alias);
        if !hints.is_empty() {
            node.as_object_mut()
                .unwrap()
                .insert("wire".into(), Value::Object(hints));
        }
    }
}

fn container_hints(
    before: &Value,
    after: &Value,
    ty: Option<&str>,
    input_alias: Option<&str>,
) -> Map<String, Value> {
    let mut hints = Map::new();
    for key in ["dimensions", "measures"] {
        if ty.is_some() && before.get(key).is_none() && after.get(key).is_some() {
            hints.insert(key.into(), Value::from("omit"));
        } else if before
            .get(key)
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
            && after.get(key).is_none()
        {
            hints.insert(key.into(), Value::from("present"));
        }
    }
    if ty.is_some() {
        if matches!(ty, Some("Output" | "Select"))
            && before.get("fields").is_none()
            && after.get("fields").is_some()
        {
            hints.insert("fields".into(), Value::from("omit"));
        }
        for key in ["steps", "inputNodes"] {
            if before
                .get(key)
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
                && after.get(key).is_none()
            {
                hints.insert(key.into(), Value::from("present"));
            }
        }
        let count = before
            .get("steps")
            .and_then(Value::as_array)
            .map_or(0, Vec::len) as u64;
        if before.get("stepCount").and_then(Value::as_u64) == Some(count)
            && after.get("stepCount").is_none()
        {
            hints.insert("stepCount".into(), Value::from("present"));
        }
        if ty == Some("Select") {
            if let (Some(old), Some(new)) = (
                before.get("steps").and_then(Value::as_array),
                after.get("steps").and_then(Value::as_array),
            ) {
                if old.len() == new.len()
                    && old.iter().all(|s| s.get("originFieldInfo").is_none())
                    && new.iter().any(|s| s.get("originFieldInfo").is_some())
                {
                    hints.insert("stepOrigins".into(), Value::from("omit"));
                }
            }
        }
    }
    let scopes: &[&str] = if ty.is_some() {
        &["fields", "dimensions", "measures"]
    } else {
        &["dimensions", "measures"]
    };
    let mut omissions = Map::new();
    let mut input_nodes = Map::new();
    for scope in scopes {
        let (Some(old), Some(new)) = (
            before.get(*scope).and_then(Value::as_array),
            after.get(*scope).and_then(Value::as_array),
        ) else {
            continue;
        };
        if old.len() != new.len() {
            continue;
        }
        let mut fields = Map::new();
        let mut aliases = Vec::new();
        for (old_field, new_field) in old.iter().zip(new) {
            let Some(name) = old_field.get("name").and_then(Value::as_str) else {
                continue;
            };
            if new_field.get("name").and_then(Value::as_str) != Some(name) {
                continue;
            }
            let keys: &[&str] = match ty {
                Some("Select" | "Output") => &[
                    "originalNode",
                    "originalField",
                    "length",
                    "decimal",
                    "aggType",
                ],
                Some(_) => &["originalNode", "originalField", "length", "decimal"],
                None => &[
                    "originalNode",
                    "originalField",
                    "inputField",
                    "length",
                    "decimal",
                    "aggType",
                ],
            };
            let omitted: Map<String, Value> = keys
                .iter()
                .filter(|key| old_field.get(**key).is_none())
                .filter_map(|key| {
                    new_field
                        .get(*key)
                        .map(|guard| ((*key).into(), guard.clone()))
                })
                .collect();
            if !omitted.is_empty() {
                fields.insert(name.into(), Value::Object(omitted));
            }
            // A single-input Select may save an otherwise redundant alias.
            // Re-emit the current predecessor alias rather than the old text.
            if ty == Some("Select")
                && input_alias.is_some()
                && old_field.get("inputNode").and_then(Value::as_str) == input_alias
                && new_field.get("inputNode").is_none()
                && new_field
                    .get("inputField")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                && !new_field
                    .get("exp")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
            {
                aliases.push(Value::from(name));
            }
        }
        if !fields.is_empty() {
            omissions.insert((*scope).into(), Value::Object(fields));
        }
        if !aliases.is_empty() {
            input_nodes.insert((*scope).into(), Value::Array(aliases));
        }
    }
    if !omissions.is_empty() {
        hints.insert("fieldOmissions".into(), Value::Object(omissions));
    }
    if !input_nodes.is_empty() {
        hints.insert("fieldInputNodes".into(), Value::Object(input_nodes));
    }
    hints
}

fn first_difference(expected: &Value, actual: &Value, path: &str) -> Option<String> {
    if expected == actual {
        return None;
    }
    if let (Some(a), Some(b)) = (expected.as_object(), actual.as_object()) {
        let keys: std::collections::BTreeSet<_> = a.keys().chain(b.keys()).collect();
        for key in keys {
            let p = format!("{}/{}", path, ptr_escape(key));
            match (a.get(key), b.get(key)) {
                (Some(x), Some(y)) => {
                    if let Some(diff) = first_difference(x, y, &p) {
                        return Some(diff);
                    }
                }
                _ => return Some(p),
            }
        }
    }
    if let (Some(a), Some(b)) = (expected.as_array(), actual.as_array()) {
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            if let Some(diff) = first_difference(x, y, &format!("{}/{}", path, i)) {
                return Some(diff);
            }
        }
        if a.len() != b.len() {
            return Some(format!("{}/{}", path, a.len().min(b.len())));
        }
    }
    Some(path.to_string())
}

/// Return `None` when generated form cannot represent this table, so the caller can archive it.
fn try_generated(tbl: &Value, diags: &mut Vec<Diag>) -> Option<Value> {
    let mut spec = Map::new();
    spec.insert("format".into(), Value::from(1));

    // version
    match tbl.get("version") {
        Some(Value::String(s)) => {
            spec.insert("version".into(), Value::String(s.clone()));
        }
        Some(_) => {
            // non-string version cannot be typed; carry raw
            if let Some(v) = tbl.get("version") {
                let raw = spec_raw_map(&mut spec);
                raw.insert("version".into(), v.clone());
            }
        }
        None => {}
    }

    // properties: typed keys extracted, rest -> properties.raw
    if let Some(p) = tbl.get("properties") {
        if let Some(pobj) = p.as_object() {
            let mut typed = Map::new();
            let mut rawp = Map::new();
            let mut mdt_ok = true;
            for (k, v) in pobj {
                match k.as_str() {
                    "modelDataType" => {
                        if matches!(v.as_str(), Some("DataFlow" | "Ods")) {
                            typed.insert(k.clone(), v.clone());
                        } else {
                            mdt_ok = false;
                        }
                    }
                    // typed only when the value has the loader's shape;
                    // anything else stays verbatim in raw
                    _ if prop_kind(k).is_some_and(|kind| prop_value_fits(kind, v)) => {
                        typed.insert(k.clone(), v.clone());
                    }
                    _ => {
                        rawp.insert(k.clone(), v.clone());
                    }
                }
            }
            if !mdt_ok {
                // Unknown model kinds are retained by the archive fallback.
                let raw = spec_raw_map(&mut spec);
                raw.insert("properties".into(), p.clone());
            } else {
                if !rawp.is_empty() {
                    typed.insert("raw".into(), Value::Object(rawp));
                }
                spec.insert("properties".into(), Value::Object(typed));
            }
        } else {
            let raw = spec_raw_map(&mut spec);
            raw.insert("properties".into(), p.clone());
        }
    }

    // parameters: typed items (name/dataType/defaultValue + raw), else raw
    if let Some(ps) = tbl.get("parameters") {
        if let Some(arr) = ps.as_array() {
            let mut ok = true;
            let mut items = Vec::new();
            'outer: for item in arr {
                let Some(iobj) = item.as_object() else {
                    ok = false;
                    break;
                };
                let mut m = Map::new();
                let mut rawi = Map::new();
                for (k, v) in iobj {
                    match k.as_str() {
                        "name" | "dataType" | "defaultValue" => {
                            m.insert(k.clone(), v.clone());
                        }
                        _ => {
                            rawi.insert(k.clone(), v.clone());
                        }
                    }
                }
                if m.get("name")
                    .and_then(Value::as_str)
                    .map(|s| s.is_empty())
                    .unwrap_or(true)
                    || m.get("dataType")
                        .and_then(Value::as_str)
                        .map(|s| s.is_empty())
                        .unwrap_or(true)
                {
                    ok = false;
                    break 'outer;
                }
                if !rawi.is_empty() {
                    m.insert("raw".into(), Value::Object(rawi));
                }
                items.push(Value::Object(m));
            }
            if ok {
                spec.insert("parameters".into(), Value::Array(items));
            } else {
                let raw = spec_raw_map(&mut spec);
                raw.insert("parameters".into(), ps.clone());
            }
        } else {
            let raw = spec_raw_map(&mut spec);
            raw.insert("parameters".into(), ps.clone());
        }
    }

    // hierarchies: no typed form -> raw
    if let Some(h) = tbl.get("hierarchies") {
        let raw = spec_raw_map(&mut spec);
        raw.insert("hierarchies".into(), h.clone());
    }

    // dataFlow -> nodes + subProcesses
    let flow = tbl.get("dataFlow")?;
    let nodes_obj = flow.get("nodes")?.as_object()?;
    let mut spec_nodes = Vec::new();
    // first typed Output in iteration order gets default-id treatment
    let mut first_output_seen = false;

    for (key, body) in nodes_obj {
        let mut sn = node_to_spec(key, body, &mut first_output_seen, diags)?;
        // Ods stores the output's declared physical schema at the
        // top level while its Output node often has no fields.
        // Make that schema editable internally; a wire hint below
        // keeps the original Output omission on emission.
        if key == "default"
            && sn.get("type").and_then(Value::as_str) == Some("Output")
            && body.get("fields").is_none()
            && tbl
                .pointer("/properties/modelDataType")
                .and_then(Value::as_str)
                == Some("Ods")
        {
            let mut fields = Vec::new();
            for part in ["dimensions", "measures"] {
                if let Some(value) = tbl.get(part) {
                    if !fields_fit_schema(value) {
                        return None;
                    }
                    fields.extend(value.as_array()?.iter().cloned());
                }
            }
            sn.as_object_mut()?
                .insert("fields".into(), Value::Array(fields));
        }
        spec_nodes.push(sn);
    }
    spec.insert("nodes".into(), Value::Array(spec_nodes));

    // subProcesses
    if let Some(sp) = flow.get("subProcesses") {
        let mut items = Map::new();
        for (key, item) in sp.as_object()? {
            let subprocess = subprocess_to_spec(item)?;
            items.insert(key.clone(), subprocess);
        }
        spec.insert("subProcesses".into(), Value::Object(items));
    }
    // other dataFlow keys cannot be expressed -> archive
    for k in flow.as_object()?.keys() {
        if k != "nodes" && k != "subProcesses" {
            diags.push(Diag::wire(
                format!("/dataFlow/{}", ptr_escape(k)),
                "warn.decompile.unsupported",
                "",
                "unrecognized dataFlow metadata requires verbatim preservation",
            ));
            return None;
        }
    }

    // remaining top-level keys -> raw (version/properties/parameters/
    // hierarchies/dimensions/measures/dataFlow handled or derived)
    for k in tbl.as_object()?.keys() {
        match k.as_str() {
            "version" | "properties" | "parameters" | "hierarchies" | "dimensions" | "measures"
            | "dataFlow" => {}
            _ => {
                let raw = spec_raw_map(&mut spec);
                if let Some(v) = tbl.get(k) {
                    raw.insert(k.clone(), v.clone());
                }
            }
        }
    }

    Some(Value::Object(spec))
}

fn spec_raw_map(spec: &mut Map<String, Value>) -> &mut Map<String, Value> {
    if !spec.contains_key("raw") {
        spec.insert("raw".into(), Value::Object(Map::new()));
    }
    spec.get_mut("raw").and_then(Value::as_object_mut).unwrap()
}

/// Convert one wire node to a spec node entry. Returns None when the node
/// cannot be expressed even via rawNode (non-object body).
fn node_to_spec(
    key: &str,
    body: &Value,
    first_output_seen: &mut bool,
    diags: &mut Vec<Diag>,
) -> Option<Value> {
    let bobj = body.as_object()?;
    let ty = bobj.get("type").and_then(Value::as_str).unwrap_or("");
    let is_first_output = ty == "Output" && !*first_output_seen;
    if ty == "Output" {
        *first_output_seen = true;
    }

    if !node_supported(ty) {
        return rawnode_fallback(key, body, diags, "unsupported node type");
    }

    // typed candidate
    let mut m = Map::new();
    m.insert("key".into(), Value::String(key.to_string()));
    m.insert("type".into(), Value::String(ty.to_string()));

    // alias
    if let Some(a) = bobj.get("alias") {
        m.insert("alias".into(), a.clone());
    }
    // id: keep unless it equals key and default resolution reproduces it
    if let Some(idv) = bobj.get("id") {
        let id_str = idv.as_str().unwrap_or("");
        let need_explicit = id_str != key || (is_first_output && key != "default");
        if need_explicit {
            m.insert("id".into(), idv.clone());
        }
        // if id==key and not first-output-special, omit -> gen resolves to key
    }
    // inputs
    if let Some(arr) = bobj.get("inputNodes").and_then(Value::as_array) {
        let inputs: Vec<Value> = arr.iter().filter(|v| v.is_string()).cloned().collect();
        if !inputs.is_empty() {
            m.insert("inputs".into(), Value::Array(inputs));
        }
    }

    // fields / originalFields: must fit closed field schema
    let fields_val = bobj.get("fields");
    let fields_ok = fields_val.map(fields_fit_schema).unwrap_or(false);
    let orig_ok = match bobj.get("originalFields") {
        Some(f) => fields_fit_schema(f),
        None => true, // absent is fine
    };
    if !orig_ok {
        return rawnode_fallback(
            key,
            body,
            diags,
            "originalFields contains unsupported field metadata",
        );
    }

    // Fields are the semantic declaration. Mirrored dimensions/measures may
    // be omitted or have richer derived origins in designer saves. Compare
    // them against the compiler result later, after provenance is known;
    // contradictory non-empty mirrors still fail the final exact comparison.
    if fields_ok {
        m.insert("fields".into(), fields_val.unwrap().clone());
    } else {
        // no usable fields: only Select/Output may derive
        if ty != "Select" && ty != "Output" {
            return rawnode_fallback(
                key,
                body,
                diags,
                "node fields are absent or contain unsupported metadata",
            );
        }
        // Select/Output without fields -> spec omits fields (derive)
        // but if wire HAS fields that don't fit schema -> rawNode
        if bobj.contains_key("fields") {
            return rawnode_fallback(
                key,
                body,
                diags,
                "fields cannot be represented by the typed field schema",
            );
        }
    }
    if let Some(of) = bobj.get("originalFields") {
        m.insert("originalFields".into(), of.clone());
    }

    // steps (Select): typed where possible else rawStep
    if let Some(steps) = bobj.get("steps").and_then(Value::as_array) {
        if ty != "Select" && !steps.is_empty() {
            return rawnode_fallback(key, body, diags, "non-Select node carries non-empty steps");
        }
        let mut out = Vec::new();
        for s in steps {
            out.push(step_to_spec(s));
        }
        if ty == "Select" {
            m.insert("steps".into(), Value::Array(out));
        }
    }

    // remaining keys -> config (whitelist) / raw
    let mut cfg = Map::new();
    let mut raw = Map::new();
    for (k, v) in bobj {
        match k.as_str() {
            "type" | "id" | "alias" | "inputNodes" | "fields" | "originalFields" | "dimensions"
            | "measures" | "steps" | "lastModifyTime" => {}
            "stepCount" => {
                if ty == "Select" {
                    let count = bobj
                        .get("steps")
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len) as u64;
                    // A count equal to the saved step list is only a
                    // presence preference, recovered as a wire hint below.
                    // Retaining it in config would freeze an old count when
                    // later edits remove steps. Non-redundant/invalid counts
                    // still go through the existing compiler and exact check.
                    if v.as_u64() != Some(count) {
                        cfg.insert(k.clone(), v.clone());
                    }
                } else if v.as_u64() != Some(0) {
                    return rawnode_fallback(
                        key,
                        body,
                        diags,
                        "non-Select node has a non-zero stepCount",
                    );
                }
            }
            _ => {
                if config_key_allowed(ty, k) {
                    cfg.insert(k.clone(), v.clone());
                } else {
                    raw.insert(k.clone(), v.clone());
                }
            }
        }
    }
    if !cfg.is_empty() {
        m.insert("config".into(), Value::Object(cfg));
    }
    if !raw.is_empty() {
        m.insert("raw".into(), Value::Object(raw));
    }
    Some(Value::Object(m))
}

fn rawnode_fallback(key: &str, body: &Value, diags: &mut Vec<Diag>, reason: &str) -> Option<Value> {
    diags.push(Diag::wire(
        format!("/dataFlow/nodes/{}", ptr_escape(key)),
        "warn.decompile.rawNode",
        "",
        reason,
    ));
    // rawNode bodies are emitted verbatim, while the equality check strips
    // `dataFlow.nodes.*.lastModifyTime` from the input. A rawNode carrying
    // that key can therefore never regenerate the normalized wire.
    if body.get("lastModifyTime").is_some() {
        diags.push(Diag::wire(
            format!("/dataFlow/nodes/{}/lastModifyTime", ptr_escape(key)),
            "warn.decompile.rawTimestamp",
            "",
            "verbatim rawNode timestamp cannot be removed by generated-mode normalization",
        ));
        return None;
    }
    let mut m = Map::new();
    m.insert("key".into(), Value::String(key.to_string()));
    m.insert("rawNode".into(), body.clone());
    Some(Value::Object(m))
}

fn fields_fit_schema(f: &Value) -> bool {
    let Some(arr) = f.as_array() else {
        return false;
    };
    arr.iter().all(|field| {
        field
            .as_object()
            .map(|o| {
                let modifications_fit = o.get("modifiedInfo").is_none_or(|value| {
                    let mut diagnostics = Vec::new();
                    crate::gen::validate_field_modifications(value, "", &mut diagnostics);
                    !diagnostics.iter().any(|diag| !diag.is_warning())
                });
                o.keys().all(|k| field_key_allowed(k))
                    && modifications_fit
                    && o.get("isAggFun").is_none_or(Value::is_boolean)
                    && o.get("name")
                        .and_then(Value::as_str)
                        .map(|s| !s.is_empty())
                        .unwrap_or(false)
                    && o.get("dataType")
                        .and_then(Value::as_str)
                        .map(|s| !s.is_empty())
                        .unwrap_or(false)
                    && o.get("isDimension").map(Value::is_boolean).unwrap_or(false)
            })
            .unwrap_or(false)
    })
}

fn step_to_spec(s: &Value) -> Value {
    let ty = s.get("type").and_then(Value::as_str).unwrap_or("");
    // `originFieldInfo` is editor metadata tblgen itself emits on typed
    // Refactor renames; it is regenerated on recompile, so strip it before
    // the fit check to keep our own wire typed. A step that still does not
    // fit keeps the hint verbatim inside rawStep.
    let stripped;
    let candidate = if ty == "Refactor"
        && s.as_object()
            .map(|o| o.contains_key("originFieldInfo"))
            .unwrap_or(false)
    {
        let mut m = s.as_object().cloned().unwrap_or_default();
        m.remove("originFieldInfo");
        stripped = Value::Object(m);
        &stripped
    } else {
        s
    };
    let fits = step_supported(ty)
        && candidate
            .as_object()
            .map(|o| {
                o.keys()
                    .all(|k| step_allowed_keys(ty).contains(&k.as_str()))
                    && step_payloads_fit(o, ty)
            })
            .unwrap_or(false);
    if fits {
        return candidate.clone();
    }
    // rawStep escape
    let mut m = Map::new();
    m.insert("rawStep".into(), s.clone());
    Value::Object(m)
}

fn step_payloads_fit(o: &serde_json::Map<String, Value>, ty: &str) -> bool {
    for (pname, keys) in STEP_PAYLOAD_KEYS {
        if pname == "group" {
            continue;
        }
        if let Some(pv) = o.get(pname) {
            // only check payload keys relevant to this step type
            if !step_allowed_keys(ty).contains(&pname) {
                continue;
            }
            let Some(pobj) = pv.as_object() else {
                return false;
            };
            if !pobj.keys().all(|k| keys.contains(&k.as_str())) {
                return false;
            }
        }
    }
    true
}

fn subprocess_to_spec(item: &Value) -> Option<Value> {
    let iobj = item.as_object()?;
    let mut m = Map::new();
    let mut raw = Map::new();
    for (k, v) in iobj {
        match k.as_str() {
            "id" | "caption" | "rootNodeId" | "nodeIds" => {
                m.insert(k.clone(), v.clone());
            }
            _ => {
                raw.insert(k.clone(), v.clone());
            }
        }
    }
    if !m.contains_key("rootNodeId") || !m.contains_key("nodeIds") {
        return None;
    }
    if !raw.is_empty() {
        m.insert("raw".into(), Value::Object(raw));
    }
    Some(Value::Object(m))
}

fn archive_form(tbl: &Value) -> Result<Value, Diag> {
    let mut top = tbl.as_object().cloned().unwrap_or_default();
    let flow_val = top.remove("dataFlow").unwrap_or(Value::Null);
    let mut flow = flow_val.as_object().cloned().unwrap_or_default();
    let nodes_val = flow.remove("nodes").unwrap_or(Value::Null);
    let mut node_entries = Vec::new();
    if let Some(nobj) = nodes_val.as_object() {
        for (id, body) in nobj {
            if id.is_empty() {
                return Err(Diag::wire(
                    "/dataFlow/nodes/",
                    "structure.node.key",
                    "",
                    "a dataFlow.nodes key must be a non-empty string",
                ));
            }
            if !body.is_object() {
                return Err(Diag::wire(
                    format!("/dataFlow/nodes/{}", ptr_escape(id)),
                    "structure.node",
                    "",
                    "node must be an object",
                ));
            }
            let mut e = Map::new();
            e.insert("id".into(), Value::String(id.clone()));
            e.insert("body".into(), body.clone());
            node_entries.push(Value::Object(e));
        }
    }
    let mut archive = Map::new();
    archive.insert("top".into(), Value::Object(top));
    archive.insert("flow".into(), Value::Object(flow));
    archive.insert("nodes".into(), Value::Array(node_entries));
    let mut out = Map::new();
    out.insert("format".into(), Value::from(1));
    out.insert("archive".into(), Value::Object(archive));
    Ok(Value::Object(out))
}
