//! `generate` — compile a spec-format v1 document into a `.tbl` wire object.
//!
//! Generation and validation share form dispatch and diagnostics. The generated
//! form compiles to check wire invariants. Archive and rawTable validation can
//! borrow the input without materializing the wire document.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use serde_json::{Map, Value};

use crate::model::*;

/// Optional stage timings for the generated-form compile path. The public
/// generator never collects these; the hidden profile entry point is for
/// benchmarks only.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GeneratedCompileProfile {
    pub validate_ns: u128,
    pub spec_validation_ns: u128,
    pub node_entry_validation_ns: u128,
    pub prepare_ns: u128,
    pub topo_sort_ns: u128,
    pub graph_semantics_ns: u128,
    pub field_compute_ns: u128,
    pub wire_emit_ns: u128,
    pub wire_check_ns: u128,
    pub diag_remap_ns: u128,
    pub nodes: usize,
    pub fields: usize,
    pub steps: usize,
    pub input_edges: usize,
    pub wire_diagnostics: usize,
    pub mapped_diagnostics: usize,
}

fn profile_start(profile: &Option<&mut GeneratedCompileProfile>) -> Option<Instant> {
    profile.as_ref().map(|_| Instant::now())
}

macro_rules! profile_stage {
    ($profile:ident, $field:ident, $start:expr) => {
        if let (Some(__start), Some(__p)) = ($start, $profile.as_mut()) {
            __p.$field += __start.elapsed().as_nanos();
        }
    };
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Compile a spec document, returning the wire value (when compilation
/// succeeds) plus ALL diagnostics — warnings included. Single entry for
/// the `gen`/`new` CLI so validation and emission share one compile pass.
pub fn generate_with_diagnostics(spec: &Value) -> (Option<Value>, Vec<Diag>) {
    process_spec(spec, true, None)
}

/// Benchmark-only entry point: same diagnostics and wire output as
/// [`generate_with_diagnostics`], plus generated-form stage timings.
#[doc(hidden)]
pub fn generate_with_diagnostics_profile(
    spec: &Value,
) -> (Option<Value>, Vec<Diag>, GeneratedCompileProfile) {
    let mut profile = GeneratedCompileProfile::default();
    let (wire, diags) = process_spec(spec, true, Some(&mut profile));
    (wire, diags, profile)
}

fn process_spec(
    spec: &Value,
    emit_wire: bool,
    profile: Option<&mut GeneratedCompileProfile>,
) -> (Option<Value>, Vec<Diag>) {
    let mut diags = Vec::new();
    let Some(obj) = spec.as_object() else {
        diags.push(Diag::spec(
            "",
            "structure.spec",
            "spec must be a JSON object",
        ));
        return (None, diags);
    };
    if obj.get("format").and_then(Value::as_u64) != Some(1) {
        diags.push(Diag::spec(
            "/format",
            "structure.format",
            "spec.format must be 1",
        ));
        return (None, diags);
    }
    let wire = match (obj.get("archive"), obj.get("rawTable"), obj.get("nodes")) {
        (Some(archive), None, None) => validate_archive(obj, archive, &mut diags)
            .filter(|_| emit_wire)
            .map(build_archive),
        (None, Some(rawtable), None) => validate_rawtable(obj, rawtable, &mut diags)
            .filter(|_| emit_wire)
            .map(|table| Value::Object(table.clone())),
        // Generated-form validation needs the wire to check emission invariants.
        (None, None, Some(_)) => compile_generated(spec, &mut diags, profile).filter(|_| emit_wire),
        _ => {
            diags.push(Diag::spec(
                "",
                "structure.form",
                "spec must contain exactly one of: nodes (generated), archive, rawTable",
            ));
            None
        }
    };
    (wire, diags)
}

/// Compile a spec document to a `.tbl` wire `Value`.
pub fn generate(spec: &Value) -> Result<Value, Diag> {
    let (wire, diags) = generate_with_diagnostics(spec);
    match wire {
        Some(w) => Ok(w),
        None => Err(diags
            .into_iter()
            .find(|d| !d.is_warning())
            .unwrap_or_else(|| Diag::spec("", "structure.spec", "spec failed to compile"))),
    }
}

/// Full spec validation (used by `gen` and by `check` on spec input).
pub fn validate_spec(spec: &Value) -> Vec<Diag> {
    process_spec(spec, false, None).1
}

/// Single compile path for the generated form: structural/semantic
/// validation, one build pass collecting diagnostics, then the pure wire
/// `check` so errors only visible on the wire (rawNode bodies, emitted step
/// payloads, top-level partition) surface with spec paths. Returns the wire
/// document when no hard diagnostic was produced.
fn compile_generated(
    spec: &Value,
    diags: &mut Vec<Diag>,
    mut profile: Option<&mut GeneratedCompileProfile>,
) -> Option<Value> {
    // one prepare pass shared by validation, build and wire-diag mapping
    let validate_start = profile_start(&profile);
    let descs = validate_generated_inner(spec, diags, profile.as_deref_mut());
    profile_stage!(profile, validate_ns, validate_start);
    if diags.iter().any(|d| !d.is_warning()) {
        return None;
    }
    let (wire, descs) = build_generated_collect_inner(spec, descs, diags, profile.as_deref_mut());
    let wire = wire?;
    // wire invariants: pure check, no filesystem, no recursion into generate
    let check_start = profile_start(&profile);
    let wire_diags = crate::check::check(&wire);
    profile_stage!(profile, wire_check_ns, check_start);
    if let Some(p) = profile.as_mut() {
        p.wire_diagnostics = wire_diags.len();
    }
    if wire_diags.is_empty() {
        return Some(wire);
    }
    let remap_start = profile_start(&profile);
    let mut mapped = 0usize;
    for wd in wire_diags {
        // warnings the spec side already reports with better paths
        if matches!(
            wd.rule.as_str(),
            "warn.properties.runMode.unset"
                | "warn.properties.runMode.noTable"
                | "warn.extract.dbfield"
                | "warn.field.dataType.unknown"
        ) {
            continue;
        }
        diags.push(map_wire_diag(wd, &descs));
        mapped += 1;
    }
    profile_stage!(profile, diag_remap_ns, remap_start);
    if let Some(p) = profile {
        p.mapped_diagnostics = mapped;
    }
    if diags.iter().any(|d| !d.is_warning()) {
        None
    } else {
        Some(wire)
    }
}

/// Translate a wire `.tbl` diagnostic path into the spec path that produced
/// it. Node bodies map by wire map key; inputNodes maps to inputs, other
/// generated keys keep their tail, and payload keys route under `/config`
/// or `/raw` (`/rawNode` for verbatim node bodies).
fn map_wire_diag(wd: Diag, descs: &[NodeDesc]) -> Diag {
    let p = wd.path;
    let remap = |path: String| Diag {
        path,
        rule: wd.rule.clone(),
        source: wd.source.clone(),
        message: wd.message.clone(),
    };
    if let Some(rest) = p.strip_prefix("/dataFlow/nodes/") {
        let (wk, tail) = match rest.split_once('/') {
            Some((a, b)) => (a, Some(b)),
            None => (rest, None),
        };
        // wk is the escaped path segment from the wire pointer
        if let Some(d) = descs.iter().find(|d| ptr_escape(&d.wire_key) == wk) {
            let base = format!("/nodes/{}", d.idx);
            let spec_path = match (d.body, tail) {
                (_, None) => base,
                (NodeBody::Raw(_), Some(t)) => format!("{}/rawNode/{}", base, t),
                (NodeBody::Typed(sn), Some(t)) => {
                    let seg = t.split('/').next().unwrap_or("");
                    if seg == "inputNodes" {
                        format!("{}/inputs{}", base, &t[seg.len()..])
                    } else if GENERATED_NODE_KEYS.contains(&seg) {
                        // a wire step that decompiles to rawStep lives
                        // under steps/N/rawStep in the spec
                        if let Some((n, rest)) =
                            t.strip_prefix("steps/").and_then(|r| r.split_once('/'))
                        {
                            if let Ok(si) = n.parse::<usize>() {
                                let is_raw = sn
                                    .get("steps")
                                    .and_then(Value::as_array)
                                    .and_then(|a| a.get(si))
                                    .map(|s| s.get("rawStep").is_some())
                                    .unwrap_or(false);
                                if is_raw {
                                    return remap(format!(
                                        "{}/steps/{}/rawStep/{}",
                                        base, si, rest
                                    ));
                                }
                            }
                        }
                        format!("{}/{}", base, t)
                    } else {
                        // route by where the spec actually put the key:
                        // config first, then raw, then the type whitelist
                        let in_cfg = sn
                            .get("config")
                            .and_then(Value::as_object)
                            .map(|c| c.contains_key(seg))
                            .unwrap_or(false);
                        let in_raw = sn
                            .get("raw")
                            .and_then(Value::as_object)
                            .map(|r| r.contains_key(seg))
                            .unwrap_or(false);
                        if in_cfg
                            || (!in_raw && config_key_allowed(d.ty.as_deref().unwrap_or(""), seg))
                        {
                            format!("{}/config/{}", base, t)
                        } else {
                            format!("{}/raw/{}", base, t)
                        }
                    }
                }
            };
            return remap(spec_path);
        }
        return remap("/nodes".to_string());
    }
    if let Some(tail) = p.strip_prefix("/dataFlow/subProcesses") {
        return remap(format!("/subProcesses{}", tail));
    }
    if p.starts_with("/dataFlow") {
        return remap("/nodes".to_string());
    }
    // top-level dimensions/measures have no spec counterpart: they derive
    // from the default Output — point at the node list.
    if p.starts_with("/dimensions") || p.starts_with("/measures") {
        return remap("/nodes".to_string());
    }
    remap(p)
}

// ---------------------------------------------------------------------------
// Node preparation: keys, ids, topo
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum NodeBody<'a> {
    Typed(&'a Value),
    Raw(&'a Value),
}

struct NodeDesc<'a> {
    idx: usize,
    key: String,
    /// resolved wire map key / node id (typed nodes); for rawNode = spec key.
    /// `DwTableLoader` routes `inputNodes` through the nodes-map key, so this
    /// is the only identifier consumers may reference — a rawNode body's own
    /// `id` is verbatim payload reserved for duplicate detection only.
    wire_key: String,
    body: NodeBody<'a>,
    ty: Option<String>,
    inputs: Vec<String>,
    /// resolved wire node ids for `inputs`, filled post-resolution
    inputs_wire: Vec<String>,
    alias: Option<String>,
    /// computed output fields (wire-shaped), filled during build
    out_fields: Option<Vec<Value>>,
    /// per-step `originFieldInfo` hints for typed Refactor renames,
    /// parallel to the spec `steps` array (Select only)
    step_hints: Vec<Option<Value>>,
}

fn node_ty(spec_node: &Value) -> Option<String> {
    spec_node
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn prepare_nodes_inner<'a>(
    spec: &'a Value,
    diags: &mut Vec<Diag>,
    profile: Option<&mut GeneratedCompileProfile>,
) -> Vec<NodeDesc<'a>> {
    // borrow the spec's node array (lifetime 'a) — do not clone
    let nodes: &[Value] = spec
        .get("nodes")
        .and_then(Value::as_array)
        .map(|v| v.as_slice())
        .unwrap_or(&[]);
    let mut descs: Vec<NodeDesc> = Vec::new();
    let mut keys: HashSet<String> = HashSet::new();

    // first pass: keys
    for (i, n) in nodes.iter().enumerate() {
        let path = format!("/nodes/{}", i);
        if !n.is_object() {
            diags.push(Diag::spec(
                path,
                "structure.node",
                "node entry must be an object",
            ));
            continue;
        }
        // closed key check happens in validate_generated; here extract key
        let key = match n.get("key").and_then(Value::as_str) {
            Some(k) if !k.is_empty() => k.to_string(),
            Some(_) => {
                diags.push(Diag::spec(
                    format!("{}/key", path),
                    "structure.node.key",
                    "key must be a non-empty string",
                ));
                format!("n{:04}", i + 1)
            }
            None => format!("n{:04}", i + 1),
        };
        if !keys.insert(key.clone()) {
            diags.push(Diag::spec(
                format!("{}/key", path),
                "structure.node.key.duplicate",
                format!("duplicate node key {:?}", key),
            ));
        }
        let raw_body = n.get("rawNode");
        descs.push(NodeDesc {
            idx: i,
            key: key.clone(),
            wire_key: String::new(),
            body: raw_body.map_or(NodeBody::Typed(n), NodeBody::Raw),
            ty: node_ty(n).or_else(|| raw_body.and_then(node_ty)),
            inputs: Vec::new(),
            inputs_wire: Vec::new(),
            alias: n
                .get("alias")
                .and_then(Value::as_str)
                .or_else(|| {
                    raw_body
                        .and_then(|b| b.get("alias"))
                        .and_then(Value::as_str)
                })
                .map(str::to_string),
            out_fields: None,
            step_hints: Vec::new(),
        });
    }

    // second pass: inputs + resolved ids
    let key_set: HashSet<String> = descs.iter().map(|d| d.key.clone()).collect();
    // first declared Output index (typed only)
    let first_output_idx = descs
        .iter()
        .position(|d| matches!(d.body, NodeBody::Typed(_)) && d.ty.as_deref() == Some("Output"));
    // single owner map over every wire-visible identifier: typed resolved
    // ids, rawNode spec keys (nodes map keys) and rawNode body ids. The same
    // owner may claim the same identifier twice (e.g. key == body.id).
    let mut owners: HashMap<String, usize> = HashMap::new();
    let mut claim = |id: &str, owner: usize, path: String, diags: &mut Vec<Diag>| {
        if let Some(&prev) = owners.get(id) {
            if prev != owner {
                diags.push(Diag::spec(
                    path,
                    "structure.node.id.duplicate",
                    format!("wire node id {:?} already owned by node {}", id, prev),
                ));
            }
        } else {
            owners.insert(id.to_string(), owner);
        }
    };

    for d in descs.iter_mut() {
        match d.body {
            NodeBody::Typed(sn) => {
                // inputs
                if let Some(arr) = sn.get("inputs").and_then(Value::as_array) {
                    for (ii, v) in arr.iter().enumerate() {
                        match v.as_str() {
                            Some(s) => {
                                d.inputs.push(s.to_string());
                                if !key_set.contains(s) {
                                    diags.push(Diag::spec(
                                        format!("/nodes/{}/inputs/{}", d.idx, ii),
                                        "graph.danglingInput",
                                        format!("inputs references unknown key {:?}", s),
                                    ));
                                }
                            }
                            None => diags.push(Diag::spec(
                                format!("/nodes/{}/inputs/{}", d.idx, ii),
                                "structure.inputs",
                                "inputs entries must be strings (node keys)",
                            )),
                        }
                    }
                }
                // resolved id
                let explicit_id = sn.get("id").and_then(Value::as_str).map(str::to_string);
                let resolved =
                    if d.idx == first_output_idx.unwrap_or(usize::MAX) && explicit_id.is_none() {
                        "default".to_string()
                    } else {
                        explicit_id.unwrap_or_else(|| d.key.clone())
                    };
                d.wire_key = resolved.clone();
                claim(&resolved, d.idx, format!("/nodes/{}/id", d.idx), diags);
            }
            NodeBody::Raw(raw) => {
                // rawNode: wire map key = spec key, body untouched. The body's
                // own `id` is reserved for the duplicate-owners check only —
                // consumers route through the map key, never through body.id.
                d.wire_key = d.key.clone();
                let body_id = raw
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                claim(&d.key, d.idx, format!("/nodes/{}/key", d.idx), diags);
                if let Some(bid) = body_id {
                    if bid != d.key {
                        claim(&bid, d.idx, format!("/nodes/{}/rawNode/id", d.idx), diags);
                    }
                }
            }
        }
    }

    // resolve input keys -> wire map keys now that every wire_key is known
    {
        let key_to_wire: HashMap<String, String> = descs
            .iter()
            .map(|d| (d.key.clone(), d.wire_key.clone()))
            .collect();
        for d in descs.iter_mut() {
            d.inputs_wire = d
                .inputs
                .iter()
                .filter_map(|k| key_to_wire.get(k).cloned())
                .collect();
        }
    }

    // topo order (stable: declaration order among ready nodes)
    let topo_start = profile_start(&profile);
    topo_sort(&mut descs, diags);
    if let Some(p) = profile {
        if let Some(start) = topo_start {
            p.topo_sort_ns += start.elapsed().as_nanos();
        }
    }
    descs
}

fn topo_sort(descs: &mut Vec<NodeDesc>, diags: &mut Vec<Diag>) {
    // Kahn with declaration-order tie-break; mutates descs into topo order.
    let n = descs.len();
    let key_to_idx: HashMap<String, usize> = descs
        .iter()
        .enumerate()
        .map(|(i, d)| (d.key.clone(), i))
        .collect();
    let mut indeg = vec![0usize; n];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, d) in descs.iter().enumerate() {
        for inp in &d.inputs {
            if let Some(&j) = key_to_idx.get(inp) {
                adj[j].push(i);
                indeg[i] += 1;
            }
        }
    }
    let mut ready: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    ready.sort();
    let mut out: Vec<NodeDesc> = Vec::with_capacity(n);
    let mut emitted = vec![false; n];
    while let Some(i) = ready.first().copied() {
        ready.remove(0);
        if emitted[i] {
            continue;
        }
        emitted[i] = true;
        out.push(descs[i].clone_shallow());
        for &j in &adj[i] {
            indeg[j] -= 1;
            if indeg[j] == 0 {
                // insert keeping declaration order
                let pos = ready.iter().position(|&r| r > j).unwrap_or(ready.len());
                ready.insert(pos, j);
            }
        }
    }
    if out.len() < n {
        diags.push(Diag::spec(
            "/nodes",
            "graph.cycle",
            "node inputs contain a cycle",
        ));
        // keep remaining in declaration order so build can proceed/fail clearly
        for (i, d) in descs.iter().enumerate() {
            if !emitted[i] {
                out.push(d.clone_shallow());
            }
        }
    }
    *descs = out;
}

impl<'a> NodeDesc<'a> {
    fn clone_shallow(&self) -> NodeDesc<'a> {
        NodeDesc {
            idx: self.idx,
            key: self.key.clone(),
            wire_key: self.wire_key.clone(),
            body: self.body,
            ty: self.ty.clone(),
            inputs: self.inputs.clone(),
            inputs_wire: self.inputs_wire.clone(),
            alias: self.alias.clone(),
            out_fields: self.out_fields.clone(),
            step_hints: self.step_hints.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Spec validation
// ---------------------------------------------------------------------------

/// Validate the generated form, returning the prepared node descriptors
/// (topo-sorted, wire keys resolved) for reuse by build + diag mapping.
/// Empty when structural validation failed before preparation.
fn validate_generated_inner<'a>(
    spec: &'a Value,
    diags: &mut Vec<Diag>,
    mut profile: Option<&mut GeneratedCompileProfile>,
) -> Vec<NodeDesc<'a>> {
    let spec_start = profile_start(&profile);
    // closed top-level keys for generated form
    const ALLOWED_TOP: [&str; 8] = [
        "format",
        "version",
        "properties",
        "parameters",
        "subProcesses",
        "nodes",
        "raw",
        "wire",
    ];
    if let Some(obj) = spec.as_object() {
        for k in obj.keys() {
            if !ALLOWED_TOP.contains(&k.as_str()) {
                diags.push(Diag::spec(
                    format!("/{}", ptr_escape(k)),
                    "structure.spec.key",
                    format!("unexpected spec key {:?}; use raw for passthrough", k),
                ));
            }
        }
    }
    if let Some(v) = spec.get("version") {
        if !v.is_string() {
            diags.push(Diag::spec(
                "/version",
                "structure.version",
                "version must be a string",
            ));
        }
    }
    validate_properties(spec, diags);
    validate_wire_hints(spec.get("wire"), "/wire", None, diags);
    diags.extend(crate::expr::check_spec_expressions(spec));
    validate_parameters(spec, diags);
    validate_subprocesses(spec, diags);
    if let Some(raw) = spec.get("raw") {
        if !raw.is_object() {
            diags.push(Diag::spec("/raw", "structure.raw", "raw must be an object"));
        }
    }
    profile_stage!(profile, spec_validation_ns, spec_start);

    let nodes = spec.get("nodes").and_then(Value::as_array);
    let Some(nodes) = nodes else {
        diags.push(Diag::spec(
            "/nodes",
            "structure.nodes",
            "nodes must be an array",
        ));
        return Vec::new();
    };

    let entry_start = profile_start(&profile);
    // per-node structural validation
    for (i, n) in nodes.iter().enumerate() {
        validate_node_entry(n, i, diags);
    }
    profile_stage!(profile, node_entry_validation_ns, entry_start);

    // graph + semantic validation needs prepared descriptors
    let mut graph_diags = Vec::new();
    let prepare_start = profile_start(&profile);
    let descs = prepare_nodes_inner(spec, &mut graph_diags, profile.as_deref_mut());
    profile_stage!(profile, prepare_ns, prepare_start);
    diags.extend(graph_diags);
    let graph_start = profile_start(&profile);
    validate_graph_semantics(spec, &descs, diags);
    profile_stage!(profile, graph_semantics_ns, graph_start);
    descs
}

/// Saving-style hints never override a field value. They retain optional
/// mirrors/empty lists and omit optional derived lineage after computation.
/// Array scopes are separate because designers may omit origins in `fields`
/// while saving them in the dimensions/measures mirrors.
fn validate_wire_hints(v: Option<&Value>, path: &str, ty: Option<&str>, diags: &mut Vec<Diag>) {
    let Some(v) = v else {
        return;
    };
    let Some(obj) = v.as_object() else {
        diags.push(Diag::spec(path, "structure.wire", "wire must be an object"));
        return;
    };
    let scopes: &[&str] = if ty.is_some() {
        &["fields", "dimensions", "measures"]
    } else {
        &["dimensions", "measures"]
    };
    for (key, value) in obj {
        let p = format!("{}/{}", path, ptr_escape(key));
        let mode = value.as_str();
        let ok = match key.as_str() {
            "dimensions" | "measures" => {
                mode == Some("present") || (ty.is_some() && mode == Some("omit"))
            }
            "fields" => matches!(ty, Some("Select" | "Output")) && mode == Some("omit"),
            "steps" | "stepCount" | "inputNodes" => ty.is_some() && mode == Some("present"),
            "stepOrigins" => ty == Some("Select") && mode == Some("omit"),
            "fieldOmissions" => {
                if let Some(arrays) = value.as_object() {
                    arrays.iter().all(|(array, fields)| {
                        scopes.contains(&array.as_str())
                            && fields.as_object().is_some_and(|fs| {
                                fs.iter().all(|(name, omitted)| {
                                    !name.is_empty()
                                        && omitted.as_object().is_some_and(|keys| {
                                            !keys.is_empty()
                                                && keys.iter().all(|(k, guard)| {
                                                    (matches!(
                                                        k.as_str(),
                                                        "originalNode" | "originalField"
                                                    ) && guard.is_string())
                                                        || (matches!(
                                                            k.as_str(),
                                                            "length" | "decimal"
                                                        ) && (guard.is_i64() || guard.is_u64()))
                                                        || (ty.is_none()
                                                            && k == "inputField"
                                                            && guard.is_string())
                                                        || (matches!(
                                                            ty,
                                                            None | Some("Select" | "Output")
                                                        ) && k == "aggType"
                                                            && guard.is_string())
                                                })
                                        })
                                })
                            })
                    })
                } else {
                    false
                }
            }
            "fieldInputNodes" => {
                ty == Some("Select")
                    && value.as_object().is_some_and(|arrays| {
                        arrays.iter().all(|(array, fields)| {
                            scopes.contains(&array.as_str())
                                && fields.as_array().is_some_and(|fs| {
                                    fs.iter().all(|f| f.as_str().is_some_and(|s| !s.is_empty()))
                                })
                        })
                    })
            }
            _ => false,
        };
        if !ok {
            diags.push(Diag::spec(p, "structure.wire", "unsupported wire hint or value; hints may only retain optional serialization and derived lineage presence"));
        }
    }
}

fn validate_node_entry(n: &Value, i: usize, diags: &mut Vec<Diag>) {
    let path = format!("/nodes/{}", i);
    let Some(obj) = n.as_object() else {
        diags.push(Diag::spec(
            path,
            "structure.node",
            "node entry must be an object",
        ));
        return;
    };
    for k in obj.keys() {
        if !SPEC_NODE_KEYS.contains(&k.as_str()) {
            diags.push(Diag::spec(
                format!("{}/{}", path, ptr_escape(k)),
                "structure.node.key",
                format!("unexpected node key {:?}; use raw/rawNode", k),
            ));
        }
    }
    if let Some(rn) = n.get("rawNode") {
        // rawNode escape: only key + rawNode allowed
        for k in obj.keys() {
            if k != "key" && k != "rawNode" {
                diags.push(Diag::spec(
                    format!("{}/{}", path, ptr_escape(k)),
                    "structure.node.rawNode",
                    "rawNode entries may only carry key + rawNode",
                ));
            }
        }
        if !rn.is_object() {
            diags.push(Diag::spec(
                format!("{}/rawNode", path),
                "structure.node.rawNode",
                "rawNode must be a wire node object",
            ));
        }
        return;
    }
    // typed node
    let ty = match n.get("type").and_then(Value::as_str) {
        Some(t) => t,
        None => {
            diags.push(Diag::spec(
                format!("{}/type", path),
                "structure.node.type",
                "typed node requires type",
            ));
            return;
        }
    };
    if !NODE_TYPES.contains(&ty) {
        diags.push(Diag::spec(
            format!("{}/type", path),
            "enum.nodeType",
            format!("unknown node type {:?}; use rawNode for non-enum types", ty),
        ));
        return;
    }
    if !node_supported(ty) {
        diags.push(Diag::spec(
            format!("{}/type", path),
            "coverage.node.unknown",
            format!("node type {} has no typed semantics; use rawNode", ty),
        ));
        return;
    }
    validate_wire_hints(n.get("wire"), &format!("{}/wire", path), Some(ty), diags);
    if let Some(policy) = n.get("originPolicy") {
        if ty != "Output" || policy.as_str() != Some("creation") {
            diags.push(Diag::spec(
                format!("{}/originPolicy", path),
                "structure.node.originPolicy",
                "originPolicy is only valid on Output and must be \"creation\"",
            ));
        }
    }
    for k in ["key", "alias", "id"] {
        if let Some(v) = n.get(k) {
            if !v.is_string() {
                diags.push(Diag::spec(
                    format!("{}/{}", path, k),
                    "structure.node",
                    format!("{} must be a string", k),
                ));
            }
        }
    }
    if let Some(v) = n.get("inputs") {
        validate_str_array(v, &format!("{}/inputs", path), "inputs", diags);
    }
    if let Some(v) = n.get("fields") {
        // Join fields may be name-only references resolved against the
        // inputs at build time (metadata is merged from the predecessor);
        // every other node type declares complete fields.
        validate_field_array(v, &format!("{}/fields", path), ty == "Join", diags);
    }
    if let Some(v) = n.get("originalFields") {
        validate_field_array(v, &format!("{}/originalFields", path), false, diags);
    }
    if let Some(v) = n.get("config") {
        validate_config(v, ty, &format!("{}/config", path), diags);
    }
    if let Some(v) = n.get("steps") {
        if ty != "Select" {
            diags.push(Diag::spec(
                format!("{}/steps", path),
                "structure.node.steps",
                "steps are only valid on Select nodes",
            ));
        } else {
            validate_steps(v, &format!("{}/steps", path), diags);
        }
    }
    if let Some(v) = n.get("raw") {
        if !v.is_object() {
            diags.push(Diag::spec(
                format!("{}/raw", path),
                "structure.node.raw",
                "raw must be an object",
            ));
        }
    }
}

fn validate_str_array(v: &Value, path: &str, what: &str, diags: &mut Vec<Diag>) {
    match v.as_array() {
        Some(arr) => {
            for (i, e) in arr.iter().enumerate() {
                if !e.is_string() {
                    diags.push(Diag::spec(
                        format!("{}/{}", path, i),
                        "structure.array",
                        format!("{} entries must be strings", what),
                    ));
                }
            }
        }
        None => diags.push(Diag::spec(
            path,
            "structure.array",
            format!("{} must be an array", what),
        )),
    }
}

fn validate_field_array(v: &Value, path: &str, partial: bool, diags: &mut Vec<Diag>) {
    let Some(arr) = v.as_array() else {
        diags.push(Diag::spec(
            path,
            "structure.fields",
            "fields must be an array",
        ));
        return;
    };
    for (i, f) in arr.iter().enumerate() {
        validate_field(f, &format!("{}/{}", path, i), partial, diags);
    }
}

fn validate_field(f: &Value, path: &str, partial: bool, diags: &mut Vec<Diag>) {
    let Some(obj) = f.as_object() else {
        diags.push(Diag::spec(
            path,
            "structure.field",
            "field must be an object",
        ));
        return;
    };
    for k in obj.keys() {
        if !field_key_allowed(k) {
            diags.push(Diag::spec(
                format!("{}/{}", path, ptr_escape(k)),
                "structure.field.key",
                format!("unexpected field key {:?}", k),
            ));
        }
    }
    for k in ["name", "dataType"] {
        // partial declarations (Join field refs) require only `name`;
        // dataType/isDimension merge from the resolved predecessor.
        if partial && k == "dataType" {
            continue;
        }
        match f.get(k).and_then(Value::as_str) {
            Some(s) if !s.is_empty() => {}
            _ => diags.push(Diag::spec(
                format!("{}/{}", path, k),
                "field.required",
                format!("field.{} must be a non-empty string", k),
            )),
        }
    }
    validate_field_scalars(f, path, diags);
}

/// Field metadata typing, shared with field-shaped AddField payloads.
fn validate_field_scalars(f: &Value, path: &str, diags: &mut Vec<Diag>) {
    validate_field_scalar_values(f, path, diags);
    if let Some(modifications) = f.get("modifiedInfo") {
        validate_field_modifications(modifications, &format!("{path}/modifiedInfo"), diags);
    }
}

pub(crate) fn validate_field_modifications(
    modifications: &Value,
    path: &str,
    diags: &mut Vec<Diag>,
) {
    let Some(object) = modifications.as_object() else {
        diags.push(Diag::spec(
            path,
            "structure.field.type",
            "field.modifiedInfo must be an object",
        ));
        return;
    };
    for key in object.keys() {
        if !FIELD_MODIFICATION_KEYS.contains(&key.as_str()) {
            diags.push(Diag::spec(
                format!("{path}/{}", ptr_escape(key)),
                "structure.field.key",
                format!("unsupported modifiedInfo key {key:?}"),
            ));
        }
    }
    for key in ["name", "dataType"] {
        if modifications.get(key).and_then(Value::as_str) == Some("") {
            diags.push(Diag::spec(
                format!("{path}/{key}"),
                "field.required",
                format!("modifiedInfo.{key}, when present, must be non-empty"),
            ));
        }
    }
    if let Some(aggregate) = modifications.get("aggType").and_then(Value::as_str) {
        if !FIELD_AGGREGATION_TYPES.contains(&aggregate) {
            diags.push(Diag::spec(
                format!("{path}/aggType"),
                "field.aggType.domain",
                "modifiedInfo.aggType must be a supported uppercase aggregation name",
            ));
        }
    }
    // Do not recurse: nested modifiedInfo and arbitrary payloads are not
    // supported local edits. Unknown keys above are rejected as-is.
    validate_field_scalar_values(modifications, path, diags);
}

fn validate_field_scalar_values(f: &Value, path: &str, diags: &mut Vec<Diag>) {
    for k in [
        "name",
        "dataType",
        "dbfield",
        "inputField",
        "inputNode",
        "originalField",
        "originalNode",
        "exp",
        "dateFormat",
        "dateKeyValueFormat",
        "periodType",
        "aggType",
        "desc",
    ] {
        if let Some(v) = f.get(k) {
            if !v.is_string() {
                diags.push(Diag::spec(
                    format!("{}/{}", path, k),
                    "structure.field.type",
                    format!("field.{} must be a string", k),
                ));
            }
        }
    }
    for k in [
        "isDimension",
        "extractable",
        "hidden",
        "isPrimaryKey",
        "isAggFun",
    ] {
        if let Some(v) = f.get(k) {
            if !v.is_boolean() {
                diags.push(Diag::spec(
                    format!("{}/{}", path, k),
                    "structure.field.type",
                    format!("field.{} must be a boolean", k),
                ));
            }
        }
    }
    for k in ["length", "decimal"] {
        if let Some(v) = f.get(k) {
            if !(v.is_i64() || v.is_u64()) {
                diags.push(Diag::spec(
                    format!("{}/{}", path, k),
                    "structure.field.type",
                    format!("field.{} must be an integer", k),
                ));
            }
        }
    }
    if let Some(dt) = f.get("dataType").and_then(Value::as_str) {
        validate_data_type_domain(dt, &format!("{}/dataType", path), diags);
    }
}

fn validate_data_type_domain(value: &str, path: &str, diags: &mut Vec<Diag>) {
    const MODEL_TYPES: [char; 10] = ['C', 'N', 'I', 'D', 'T', 'P', 'M', 'X', 'J', 'U'];
    let mut chars = value.chars();
    let Some(first) = chars.next() else { return };
    if chars.next().is_some() {
        diags.push(Diag::spec(
            path,
            "field.dataType.domain",
            format!(
                "field.dataType {:?} is not a single platform type code; the loader silently uses only '{}'",
                value, first
            ),
        ));
    } else if !MODEL_TYPES.contains(&first) {
        diags.push(Diag::spec(
            path,
            "warn.field.dataType.unknown",
            format!(
                "field.dataType '{}' is outside the platform model type domain {:?}; the server preserves it but type behavior is undefined",
                first, MODEL_TYPES
            ),
        ));
    }
}

fn compact_expr(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Validate the editor's two Join clause representations without treating
/// `exp` as a third truth. `clauseType: 0` is a structured comparison;
/// `clauseType: 5` is a free expression. Legacy dual-written clauses are
/// accepted only when both sides encode the same simple comparison.
fn validate_join_clause_shape(
    co: &serde_json::Map<String, Value>,
    cp: &str,
    diags: &mut Vec<Diag>,
) {
    let exp = co
        .get("exp")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let left = co
        .get("leftExp")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let right = co
        .get("rightExp")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let structured = left.is_some() && right.is_some();
    let any_structured_key = ["leftExp", "rightExp", "operator"]
        .iter()
        .any(|k| co.contains_key(*k));
    let ctype = co.get("clauseType").and_then(Value::as_i64);
    if let Some(ct) = ctype {
        if ct != 0 && ct != 5 {
            diags.push(Diag::spec(
                format!("{}/clauseType", cp),
                "join.clause.type",
                "clauseType must be 0 (comparison) or 5 (expression)",
            ));
        }
    }
    match ctype.unwrap_or(if structured { 0 } else { 5 }) {
        0 => {
            for (k, present) in [("leftExp", left.is_some()), ("rightExp", right.is_some())] {
                if !present {
                    diags.push(Diag::spec(
                        format!("{}/{}", cp, k),
                        "field.required",
                        format!("clause.{} must be a non-empty string", k),
                    ));
                }
            }
            if let (Some(e), Some(l), Some(r)) = (exp, left, right) {
                let op = co.get("operator").and_then(Value::as_str).unwrap_or("=");
                let simple = format!("{}{}{}", l, op, r);
                if compact_expr(e) != compact_expr(&simple) {
                    diags.push(Diag::spec(
                        format!("{}/exp", cp),
                        "join.clause.conflict",
                        "exp conflicts with leftExp/operator/rightExp",
                    ));
                }
            }
        }
        _ => {
            if exp.is_none() {
                diags.push(Diag::spec(
                    format!("{}/exp", cp),
                    "field.required",
                    "expression clauses must carry a non-empty exp",
                ));
            }
            if any_structured_key {
                diags.push(Diag::spec(
                    cp.to_string(),
                    "join.clause.conflict",
                    "expression clauses must not also carry comparison keys",
                ));
            }
        }
    }
}

/// Canonicalize typed Join clauses to the shape the designer saves:
/// comparisons are `{leftExp, operator, rightExp, clauseType: 0}` and free
/// expressions are `{exp, clauseType: 5}`. A consistent legacy dual-written
/// comparison is collapsed to the structured form so `exp` cannot go stale.
fn canonicalize_join_conditions(v: &Value) -> Value {
    let Some(arr) = v.as_array() else {
        return v.clone();
    };
    let out: Vec<Value> = arr
        .iter()
        .map(|cond| {
            let Some(cm) = cond.as_object() else {
                return cond.clone();
            };
            let mut cond_out = cm.clone();
            if let Some(clauses) = cm.get("clauses").and_then(Value::as_array) {
                let cs: Vec<Value> = clauses
                    .iter()
                    .map(|clause| {
                        let Some(m) = clause.as_object() else {
                            return clause.clone();
                        };
                        let mut x = m.clone();
                        let has_struct = x
                            .get("leftExp")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty())
                            && x.get("rightExp")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.trim().is_empty());
                        if has_struct {
                            x.remove("exp");
                            x.insert("clauseType".into(), Value::from(0));
                        } else if x
                            .get("exp")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty())
                        {
                            x.remove("leftExp");
                            x.remove("rightExp");
                            x.remove("operator");
                            x.insert("clauseType".into(), Value::from(5));
                        }
                        Value::Object(x)
                    })
                    .collect();
                cond_out.insert("clauses".into(), Value::Array(cs));
            }
            Value::Object(cond_out)
        })
        .collect();
    Value::Array(out)
}

fn validate_config(v: &Value, ty: &str, path: &str, diags: &mut Vec<Diag>) {
    let Some(obj) = v.as_object() else {
        diags.push(Diag::spec(
            path,
            "structure.config",
            "config must be an object",
        ));
        return;
    };
    for (k, kv) in obj {
        let kpath = format!("{}/{}", path, ptr_escape(k));
        // scalar keys (common + per-type)
        if CONFIG_KEYS_COMMON.contains(&k.as_str()) || config_scalar_keys(ty).contains(&k.as_str())
        {
            let kind = config_scalar_kind(ty, k);
            let ok = match kind {
                ScalarKind::Str => kv.is_string(),
                ScalarKind::Num => kv.is_number(),
                ScalarKind::Bool => kv.is_boolean(),
                ScalarKind::AnyScalar => kv.is_string() || kv.is_number() || kv.is_boolean(),
            };
            if !ok {
                diags.push(Diag::spec(
                    kpath,
                    "structure.config.type",
                    format!("config.{} must be a {:?} scalar", k, kind),
                ));
            }
            continue;
        }
        // plain string-array keys (distinctFields)
        if config_strarray_keys(ty).contains(&k.as_str()) {
            match kv.as_array() {
                Some(arr) => {
                    for (i, e) in arr.iter().enumerate() {
                        if !e.is_string() {
                            diags.push(Diag::spec(
                                format!("{}/{}", kpath, i),
                                "structure.config",
                                "string-array config entries must be strings",
                            ));
                        }
                    }
                }
                None => diags.push(Diag::spec(
                    kpath,
                    "structure.config",
                    "config value must be an array of strings",
                )),
            }
            continue;
        }
        // closed object/array payloads (per-type only)
        if let Some((_, kind)) = config_closed_keys(ty)
            .iter()
            .find(|(ck, _)| *ck == k.as_str())
        {
            validate_closed_config(kv, *kind, &kpath, diags);
            continue;
        }
        diags.push(Diag::spec(
            kpath,
            "structure.config.key",
            format!("config key {:?} not allowed on {} nodes; use raw", k, ty),
        ));
    }
}

fn validate_closed_config(v: &Value, kind: ClosedKind, path: &str, diags: &mut Vec<Diag>) {
    match kind {
        ClosedKind::StrArray => {
            if let Some(arr) = v.as_array() {
                for (i, e) in arr.iter().enumerate() {
                    if !e.is_string() {
                        diags.push(Diag::spec(
                            format!("{}/{}", path, i),
                            "structure.config",
                            "entries must be strings",
                        ));
                    }
                }
            } else {
                diags.push(Diag::spec(
                    path,
                    "structure.config",
                    "expected array of strings",
                ));
            }
        }
        ClosedKind::StrMap => match v.as_object() {
            Some(obj) => {
                for (mk, mv) in obj {
                    if !mv.is_string() {
                        diags.push(Diag::spec(
                            format!("{}/{}", path, ptr_escape(mk)),
                            "structure.config",
                            "groupFieldsMap values must be strings",
                        ));
                    }
                }
            }
            None => diags.push(Diag::spec(
                path,
                "structure.config",
                "expected object of string->string",
            )),
        },
        ClosedKind::Sorts => {
            let Some(arr) = v.as_array() else {
                diags.push(Diag::spec(
                    path,
                    "structure.config",
                    "distinctSorts must be an array",
                ));
                return;
            };
            for (i, item) in arr.iter().enumerate() {
                let ip = format!("{}/{}", path, i);
                let Some(o) = item.as_object() else {
                    diags.push(Diag::spec(
                        ip,
                        "structure.config",
                        "distinctSorts entries must be objects",
                    ));
                    continue;
                };
                for k in o.keys() {
                    if !["exp", "type"].contains(&k.as_str()) {
                        diags.push(Diag::spec(
                            format!("{}/{}", ip, ptr_escape(k)),
                            "structure.config.key",
                            "unexpected distinctSorts key",
                        ));
                    }
                }
                for k in ["exp", "type"] {
                    if o.get(k)
                        .and_then(Value::as_str)
                        .map(|s| s.is_empty())
                        .unwrap_or(true)
                    {
                        diags.push(Diag::spec(
                            format!("{}/{}", ip, k),
                            "field.required",
                            format!("distinctSorts.{} must be a non-empty string", k),
                        ));
                    }
                }
            }
        }
        ClosedKind::JoinConditions => {
            let Some(arr) = v.as_array() else {
                diags.push(Diag::spec(
                    path,
                    "structure.config",
                    "joinConditions must be an array",
                ));
                return;
            };
            for (i, item) in arr.iter().enumerate() {
                let ip = format!("{}/{}", path, i);
                let Some(o) = item.as_object() else {
                    diags.push(Diag::spec(
                        ip,
                        "structure.config",
                        "joinConditions entries must be objects",
                    ));
                    continue;
                };
                for k in o.keys() {
                    if !["leftTable", "rightTable", "joinType", "exp", "clauses"]
                        .contains(&k.as_str())
                    {
                        diags.push(Diag::spec(
                            format!("{}/{}", ip, ptr_escape(k)),
                            "structure.config.key",
                            "unexpected joinConditions key",
                        ));
                    }
                }
                for k in ["leftTable", "rightTable"] {
                    if o.get(k)
                        .and_then(Value::as_str)
                        .map(|s| s.is_empty())
                        .unwrap_or(true)
                    {
                        diags.push(Diag::spec(
                            format!("{}/{}", ip, k),
                            "field.required",
                            format!("joinConditions.{} must be a non-empty string", k),
                        ));
                    }
                }
                for k in ["joinType", "exp"] {
                    if let Some(x) = o.get(k) {
                        if !x.is_string() {
                            diags.push(Diag::spec(
                                format!("{}/{}", ip, k),
                                "structure.config.type",
                                format!("joinConditions.{} must be a string", k),
                            ));
                        }
                    }
                }
                if let Some(cl) = o.get("clauses") {
                    let Some(carr) = cl.as_array() else {
                        diags.push(Diag::spec(
                            format!("{}/clauses", ip),
                            "structure.config",
                            "clauses must be an array",
                        ));
                        continue;
                    };
                    for (ci, c) in carr.iter().enumerate() {
                        let cp = format!("{}/clauses/{}", ip, ci);
                        let Some(co) = c.as_object() else {
                            diags.push(Diag::spec(
                                cp,
                                "structure.config",
                                "clause entries must be objects",
                            ));
                            continue;
                        };
                        for k in co.keys() {
                            if !["leftExp", "rightExp", "operator", "exp", "clauseType"]
                                .contains(&k.as_str())
                            {
                                diags.push(Diag::spec(
                                    format!("{}/{}", cp, ptr_escape(k)),
                                    "structure.config.key",
                                    "unexpected clause key",
                                ));
                            } else if k == "clauseType" {
                                if !(co[k].is_i64() || co[k].is_u64()) {
                                    diags.push(Diag::spec(
                                        format!("{}/{}", cp, k),
                                        "structure.config.type",
                                        "clause.clauseType must be an integer",
                                    ));
                                }
                            } else if !co[k].is_string() {
                                diags.push(Diag::spec(
                                    format!("{}/{}", cp, k),
                                    "structure.config.type",
                                    format!("clause.{} must be a string", k),
                                ));
                            }
                        }
                        validate_join_clause_shape(co, &cp, diags);
                    }
                }
            }
        }
        ClosedKind::Clauses => {
            // incrementRange[]: clause objects; the loader accepts arbitrary
            // keys per clause (ClauseFilterImpl.loadJsonMap). Typed specs
            // reject null — only the wire tolerates it as absence.
            let Some(arr) = v.as_array() else {
                diags.push(Diag::spec(
                    path,
                    "structure.config",
                    "incrementRange must be an array of clause objects",
                ));
                return;
            };
            for (i, item) in arr.iter().enumerate() {
                if !item.is_object() {
                    diags.push(Diag::spec(
                        format!("{}/{}", path, i),
                        "structure.config",
                        "incrementRange entries must be objects",
                    ));
                }
            }
        }
        ClosedKind::Condition => {
            // filter object: {matchAll?,enabled?,clauses?:[object]}.
            // Typed specs reject null — only the wire tolerates it.
            let Some(o) = v.as_object() else {
                diags.push(Diag::spec(
                    path,
                    "structure.config",
                    "filter must be an object",
                ));
                return;
            };
            for k in o.keys() {
                if !["matchAll", "enabled", "clauses"].contains(&k.as_str()) {
                    diags.push(Diag::spec(
                        format!("{}/{}", path, ptr_escape(k)),
                        "structure.config.key",
                        "unexpected filter key",
                    ));
                }
            }
            for k in ["matchAll", "enabled"] {
                if let Some(x) = o.get(k) {
                    if !x.is_boolean() {
                        diags.push(Diag::spec(
                            format!("{}/{}", path, k),
                            "structure.config.type",
                            format!("filter.{} must be a boolean", k),
                        ));
                    }
                }
            }
            if let Some(cl) = o.get("clauses") {
                match cl.as_array() {
                    Some(arr) => {
                        for (i, item) in arr.iter().enumerate() {
                            if !item.is_object() {
                                diags.push(Diag::spec(
                                    format!("{}/clauses/{}", path, i),
                                    "structure.config",
                                    "filter.clauses entries must be objects",
                                ));
                            }
                        }
                    }
                    None => diags.push(Diag::spec(
                        format!("{}/clauses", path),
                        "structure.config",
                        "filter.clauses must be an array",
                    )),
                }
            }
        }
        ClosedKind::UnionMapArray => {
            let Some(arr) = v.as_array() else {
                diags.push(Diag::spec(
                    path,
                    "structure.config",
                    "unionMapArray must be an array",
                ));
                return;
            };
            for (i, item) in arr.iter().enumerate() {
                let ip = format!("{}/{}", path, i);
                let Some(o) = item.as_object() else {
                    diags.push(Diag::spec(
                        ip,
                        "structure.config",
                        "unionMapArray entries must be objects",
                    ));
                    continue;
                };
                for k in o.keys() {
                    if !["visible", "values"].contains(&k.as_str()) {
                        diags.push(Diag::spec(
                            format!("{}/{}", ip, ptr_escape(k)),
                            "structure.config.key",
                            "unexpected unionMapArray key",
                        ));
                    }
                }
                if let Some(vis) = o.get("visible") {
                    if !vis.is_boolean() {
                        diags.push(Diag::spec(
                            format!("{}/visible", ip),
                            "structure.config.type",
                            "unionMapArray.visible must be a boolean",
                        ));
                    }
                }
                match o.get("values") {
                    Some(Value::Array(vals)) => {
                        for (vi, vv) in vals.iter().enumerate() {
                            if !(vv.is_string() || vv.is_null()) {
                                diags.push(Diag::spec(
                                    format!("{}/values/{}", ip, vi),
                                    "structure.config.type",
                                    "unionMapArray.values entries must be strings or null",
                                ));
                            }
                        }
                    }
                    _ => diags.push(Diag::spec(
                        format!("{}/values", ip),
                        "field.required",
                        "unionMapArray.values must be an array",
                    )),
                }
            }
        }
        ClosedKind::ColToRowInfo => {
            let Some(o) = v.as_object() else {
                diags.push(Diag::spec(
                    path,
                    "structure.config",
                    "colToRowInfo must be an object",
                ));
                return;
            };
            for k in o.keys() {
                if !["headers", "valuesArray"].contains(&k.as_str()) {
                    diags.push(Diag::spec(
                        format!("{}/{}", path, ptr_escape(k)),
                        "structure.config.key",
                        "unexpected colToRowInfo key",
                    ));
                }
            }
            match o.get("headers") {
                Some(Value::Array(h)) => {
                    for (i, hv) in h.iter().enumerate() {
                        if !hv.is_string() {
                            diags.push(Diag::spec(
                                format!("{}/headers/{}", path, i),
                                "structure.config",
                                "headers entries must be strings",
                            ));
                        }
                    }
                }
                _ => diags.push(Diag::spec(
                    format!("{}/headers", path),
                    "field.required",
                    "colToRowInfo.headers must be an array of strings",
                )),
            }
            match o.get("valuesArray") {
                Some(Value::Array(rows)) => {
                    for (ri, row) in rows.iter().enumerate() {
                        let rp = format!("{}/valuesArray/{}", path, ri);
                        let Some(rarr) = row.as_array() else {
                            diags.push(Diag::spec(
                                rp,
                                "structure.config",
                                "valuesArray rows must be arrays",
                            ));
                            continue;
                        };
                        for (ci, cell) in rarr.iter().enumerate() {
                            let cp = format!("{}/{}", rp, ci);
                            if cell.is_string() || cell.is_null() {
                                continue;
                            }
                            let Some(co) = cell.as_object() else {
                                diags.push(Diag::spec(
                                    cp,
                                    "structure.config.type",
                                    "valuesArray cells must be string, null, or field object",
                                ));
                                continue;
                            };
                            for k in co.keys() {
                                if ![
                                    "name",
                                    "dataType",
                                    "dbfield",
                                    "length",
                                    "decimal",
                                    "inputField",
                                ]
                                .contains(&k.as_str())
                                {
                                    diags.push(Diag::spec(
                                        format!("{}/{}", cp, ptr_escape(k)),
                                        "structure.config.key",
                                        "unexpected field-reference key",
                                    ));
                                }
                            }
                            // The typed cell has an explicit field reference
                            // shape, including metadata the wire loader can omit.
                            match co.get("name").and_then(Value::as_str) {
                                Some(name) => {
                                    if let Some((rule, message)) = col_to_row_empty_name(name) {
                                        diags.push(Diag::spec(
                                            format!("{}/name", cp),
                                            rule,
                                            message,
                                        ));
                                    }
                                }
                                None => diags.push(Diag::spec(
                                    format!("{}/name", cp),
                                    "field.required",
                                    "field reference requires a string name",
                                )),
                            }
                            if !co
                                .get("dataType")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty())
                            {
                                diags.push(Diag::spec(
                                    format!("{}/dataType", cp),
                                    "field.required",
                                    "field reference requires non-empty dataType",
                                ));
                            }
                        }
                    }
                }
                _ => diags.push(Diag::spec(
                    format!("{}/valuesArray", path),
                    "field.required",
                    "colToRowInfo.valuesArray must be an array",
                )),
            }
        }
    }
}

fn validate_steps(v: &Value, path: &str, diags: &mut Vec<Diag>) {
    let Some(arr) = v.as_array() else {
        diags.push(Diag::spec(
            path,
            "structure.steps",
            "steps must be an array",
        ));
        return;
    };
    for (i, s) in arr.iter().enumerate() {
        validate_step(s, &format!("{}/{}", path, i), diags);
    }
}

fn validate_step(s: &Value, path: &str, diags: &mut Vec<Diag>) {
    let Some(obj) = s.as_object() else {
        diags.push(Diag::spec(path, "structure.step", "step must be an object"));
        return;
    };
    if let Some(rs) = obj.get("rawStep") {
        for k in obj.keys() {
            if k != "rawStep" {
                diags.push(Diag::spec(
                    format!("{}/{}", path, ptr_escape(k)),
                    "structure.step.rawStep",
                    "rawStep entries may only carry rawStep",
                ));
            }
        }
        if !rs.is_object() {
            diags.push(Diag::spec(
                format!("{}/rawStep", path),
                "structure.step.rawStep",
                "rawStep must be a wire step object",
            ));
        }
        return;
    }
    let ty = match obj.get("type").and_then(Value::as_str) {
        Some(t) => t,
        None => {
            diags.push(Diag::spec(
                format!("{}/type", path),
                "structure.step.type",
                "typed step requires type",
            ));
            return;
        }
    };
    if !STEP_TYPES.contains(&ty) {
        diags.push(Diag::spec(
            format!("{}/type", path),
            "enum.stepType",
            format!("unknown step type {:?}; use rawStep", ty),
        ));
        return;
    }
    if !step_supported(ty) {
        diags.push(Diag::spec(
            format!("{}/type", path),
            "coverage.step.unknown",
            format!("step type {} has no typed semantics; use rawStep", ty),
        ));
        return;
    }
    // closed step keys
    let allowed = step_allowed_keys(ty);
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            diags.push(Diag::spec(
                format!("{}/{}", path, ptr_escape(k)),
                "structure.step.key",
                format!("unexpected step key {:?} for {}", k, ty),
            ));
        }
    }
    if let Some(f) = obj.get("fields") {
        validate_str_array(f, &format!("{}/fields", path), "fields", diags);
    }
    if let Some(v) = obj.get("isRegExp") {
        if !v.is_boolean() {
            diags.push(Diag::spec(
                format!("{}/isRegExp", path),
                "structure.step",
                "isRegExp must be a boolean",
            ));
        }
    }
    // fields operand: non-empty strings, no duplicates
    if let Some(f) = obj.get("fields") {
        if let Some(arr) = f.as_array() {
            let mut seen = HashSet::new();
            for (i, e) in arr.iter().enumerate() {
                match e.as_str() {
                    Some(s) if !s.is_empty() => {
                        if !seen.insert(s.to_uppercase()) {
                            diags.push(Diag::spec(
                                format!("{}/fields/{}", path, i),
                                "structure.step.fields",
                                "duplicate field in step.fields",
                            ));
                        }
                    }
                    _ => diags.push(Diag::spec(
                        format!("{}/fields/{}", path, i),
                        "structure.step.fields",
                        "step.fields entries must be non-empty strings",
                    )),
                }
            }
        }
    }
    // this step type's own payload: closed keys + typed values; the
    // function appends the actual payload name exactly once.
    validate_step_payload(s, ty, path, diags);
    // prerequisites that hold even when explicit node fields are supplied
    validate_step_prereqs(s, ty, path, diags);
}

/// Validate the payload object of a typed step (`refactor`, `addField`,
/// `split`, `subString`, `replace`, `trim`, `text2id`,
/// `transformFieldInfo`, scalar `filter`).
fn validate_step_payload(obj: &Value, ty: &str, path: &str, diags: &mut Vec<Diag>) {
    // DeleteSpechars.spechars is a top-level step key read via getString
    // (DataFlowSelectNodeStepImpl.java:133) — strictly a string. Checked before
    // the payload-name early return since spechars is not a payload object.
    if ty == "DeleteSpechars" {
        if let Some(v) = obj.get("spechars") {
            if !v.is_string() {
                diags.push(Diag::spec(
                    format!("{}/spechars", path),
                    "structure.step.payload.type",
                    "DeleteSpechars.spechars must be a string",
                ));
            }
        }
    }
    let pname = match step_payload_name(ty) {
        Some(p) => p,
        None => return,
    };
    // payload base path: <step path>/<payload name> — appended exactly once
    let pbase = format!("{}/{}", path, pname);
    // Filter's payload is a scalar expression string, not an object.
    if pname == "filter" {
        match obj.get("filter") {
            Some(v) if v.as_str().map(|s| !s.is_empty()).unwrap_or(false) => {}
            _ => diags.push(Diag::spec(
                format!("{}/filter", path),
                "field.required",
                "Filter step requires a non-empty filter expression",
            )),
        }
        return;
    }
    let pv = match obj.get(pname) {
        Some(v) => v,
        None => {
            diags.push(Diag::spec(
                pbase.clone(),
                "field.required",
                format!("{} step requires a {} payload object", ty, pname),
            ));
            return;
        }
    };
    let Some(pobj) = pv.as_object() else {
        diags.push(Diag::spec(
            pbase.clone(),
            "structure.step.payload",
            format!("{}.{} must be an object", ty, pname),
        ));
        return;
    };
    let Some(keys) = step_payload_keys(pname) else {
        return;
    };
    for k in pobj.keys() {
        if !keys.contains(&k.as_str()) {
            diags.push(Diag::spec(
                format!("{}/{}", pbase, ptr_escape(k)),
                "structure.step.payload.key",
                format!("unexpected {} key {:?}", pname, k),
            ));
        }
    }
    // per-payload required keys + scalar types
    let req_str: &[&str] = match pname {
        "addField" => &["name", "dataType", "exp"],
        "transformFieldInfo" => &["exp", "dataType"],
        _ => &[],
    };
    for k in req_str {
        if pobj
            .get(*k)
            .and_then(Value::as_str)
            .map(|s| s.is_empty())
            .unwrap_or(true)
        {
            diags.push(Diag::spec(
                format!("{}/{}", pbase, k),
                "field.required",
                format!("{}.{} must be a non-empty string", pname, k),
            ));
        }
    }
    // addField is field-shaped: share the field scalar typing (string/bool/int
    // per key) plus the required role/type/name checks above.
    if pname == "addField" {
        validate_field_scalars(pv, &pbase, diags);
    }
    // addField.isDimension must be a declared boolean role
    if pname == "addField"
        && !pobj
            .get("isDimension")
            .map(Value::is_boolean)
            .unwrap_or(false)
    {
        diags.push(Diag::spec(
            format!("{}/isDimension", pbase),
            "field.required",
            "addField.isDimension must be a boolean (dimension/measure role is never guessed)",
        ));
    }
    // typed scalar checks per payload
    let str_keys: &[&str] = match pname {
        "refactor" => &["rename", "desc", "dataType"],
        "text2id" => &[
            "mapTablePath",
            "textField",
            "idField",
            "synonym",
            "sortField",
            "srcField",
        ],
        "trim" => &["trimPosition"],
        "subString" => &["type", "boundaryType", "headChar", "footChar"],
        "split" => &["splitString", "splitOff", "splitType", "resultOrderField"],
        "replace" => &["replace"],
        _ => &[],
    };
    for k in str_keys {
        if let Some(x) = pobj.get(*k) {
            if !x.is_string() {
                diags.push(Diag::spec(
                    format!("{}/{}", pbase, k),
                    "structure.step.payload.type",
                    format!("{}.{} must be a string", pname, k),
                ));
            }
        }
    }
    // integer scalars: getIntValue reads — must be JSON integers
    let int_keys: &[&str] = match pname {
        "subString" => &["count", "start", "end"],
        "split" => &["splitFieldsCount"],
        _ => &[],
    };
    for k in int_keys {
        if let Some(x) = pobj.get(*k) {
            if !(x.is_i64() || x.is_u64()) {
                diags.push(Diag::spec(
                    format!("{}/{}", pbase, k),
                    "structure.step.payload.type",
                    format!("{}.{} must be an integer", pname, k),
                ));
            }
        }
    }
    let bool_keys: &[&str] = match pname {
        "subString" => &["includeBoundary"],
        "trim" => &["trimAllBlank"],
        "split" => &["showSplitResultOrder"],
        _ => &[],
    };
    for k in bool_keys {
        if let Some(x) = pobj.get(*k) {
            if !x.is_boolean() {
                diags.push(Diag::spec(
                    format!("{}/{}", pbase, k),
                    "structure.step.payload.type",
                    format!("{}.{} must be a boolean", pname, k),
                ));
            }
        }
    }
    // enum-valued strings: Java does Enum.valueOf -> invalid values throw
    // (DataFlowSelectNodeStepImpl.java:115-116,152-153,160-161)
    let enums: &[(&str, &[&str], bool)] = match pname {
        // (key, allowed, blank_is_null)
        "trim" => &[(
            "trimPosition",
            &["Front", "End", "FrontAndEnd", "All"][..],
            false,
        )],
        "split" => &[
            ("splitOff", &["First", "Last", "All"][..], true),
            ("splitType", &["Column", "Row"][..], true),
        ],
        "subString" => &[
            ("type", &["Left", "Right", "Mid"][..], true),
            ("boundaryType", &["Index", "Char"][..], true),
        ],
        _ => &[],
    };
    for (k, allowed, blank_ok) in enums {
        if let Some(x) = pobj.get(*k).and_then(Value::as_str) {
            if x.is_empty() && *blank_ok {
                continue;
            }
            if !allowed.contains(&x) {
                diags.push(Diag::spec(
                    format!("{}/{}", pbase, k),
                    "structure.step.payload.enum",
                    format!(
                        "{}.{} value {:?} not in {:?} (Java valueOf would throw)",
                        pname, k, x, allowed
                    ),
                ));
            }
        }
    }
    // array members must be arrays of strings (Java casts List<String>)
    let strarr_keys: &[&str] = match pname {
        "split" => &["childFields"],
        "replace" => &["replaceValues"],
        "groupNumber" => &["intervalCaption"],
        _ => &[],
    };
    for k in strarr_keys {
        if let Some(x) = pobj.get(*k) {
            let ok = x
                .as_array()
                .map(|a| a.iter().all(|e| e.is_string()))
                .unwrap_or(false);
            if !ok {
                diags.push(Diag::spec(
                    format!("{}/{}", pbase, k),
                    "structure.step.payload.type",
                    format!("{}.{} must be an array of strings", pname, k),
                ));
            }
        }
    }
    // groupNumber.interval is List<Integer>
    if pname == "groupNumber" {
        if let Some(x) = pobj.get("interval") {
            let ok = x
                .as_array()
                .map(|a| a.iter().all(|e| e.is_i64() || e.is_u64()))
                .unwrap_or(false);
            if !ok {
                diags.push(Diag::spec(
                    format!("{}/interval", pbase),
                    "structure.step.payload.type",
                    "groupNumber.interval must be an array of integers",
                ));
            }
        }
    }
}

/// Step prerequisites independent of node-level field derivation:
/// every step but AddField needs a non-empty fields operand (Java applies a
/// step once per operand, so an empty one silently skips it);
/// AddField's `fields` must agree with `addField.name`; Refactor rename is a
/// single string applied to exactly one selected field.
fn validate_step_prereqs(obj: &Value, ty: &str, path: &str, diags: &mut Vec<Diag>) {
    let fields: Vec<String> = obj
        .get("fields")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if ty != "AddField" && fields.is_empty() {
        diags.push(Diag::spec(
            format!("{}/fields", path),
            "field.required",
            format!(
                "{} step requires a non-empty fields operand (Java skips the step otherwise)",
                ty
            ),
        ));
    }
    match ty {
        "AddField" => {
            // fields is the platform's own operand selection: omitted is
            // synthesized as [addField.name] at emission; an explicit
            // non-empty array is preserved verbatim (it may legitimately
            // differ — the wire checker only requires it be non-empty).
            if let Some(Value::Array(a)) = obj.get("fields") {
                if a.is_empty() {
                    diags.push(Diag::spec(
                        format!("{}/fields", path),
                        "field.required",
                        "AddField.fields must be non-empty when present",
                    ));
                }
            }
        }
        "Refactor" => {
            let has_rename = obj
                .pointer("/refactor/rename")
                .and_then(Value::as_str)
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            if has_rename && fields.len() != 1 {
                diags.push(Diag::spec(
                    format!("{}/fields", path),
                    "field.required",
                    "Refactor rename applies to exactly one selected field",
                ));
            }
        }
        _ => {}
    }
}

fn validate_properties(spec: &Value, diags: &mut Vec<Diag>) {
    let empty = Map::new();
    let obj = match spec.get("properties") {
        None => &empty,
        Some(p) => match p.as_object() {
            Some(o) => o,
            None => {
                diags.push(Diag::spec(
                    "/properties",
                    "structure.properties",
                    "properties must be an object",
                ));
                return;
            }
        },
    };
    for (k, v) in obj {
        if k == "raw" {
            continue;
        }
        let path = format!("/properties/{}", ptr_escape(k));
        match prop_kind(k) {
            None => diags.push(Diag::spec(
                path,
                "structure.properties.key",
                format!(
                    "{:?} is not a typed model property; put it under properties.raw to copy it verbatim",
                    k
                ),
            )),
            Some(kind) if !prop_value_fits(kind, v) => diags.push(Diag::spec(
                path,
                if kind == PropKind::ModelDataType {
                    "structure.properties.modelDataType"
                } else {
                    "structure.properties"
                },
                format!("properties.{} must be {}", k, prop_kind_desc(kind)),
            )),
            Some(_) => {}
        }
    }
    let raw = match obj.get("raw") {
        None => None,
        Some(r) => match r.as_object() {
            Some(ro) => Some(ro),
            None => {
                diags.push(Diag::spec(
                    "/properties/raw",
                    "structure.properties.raw",
                    "properties.raw must be an object",
                ));
                None
            }
        },
    };
    // A typed key may also appear in raw (e.g. a copied properties block);
    // it is only an error when both places disagree.
    if let Some(ro) = raw {
        for (k, v) in ro {
            if let Some(typed) = obj.get(k).filter(|_| prop_kind(k).is_some()) {
                if typed != v {
                    diags.push(Diag::spec(
                        format!("/properties/raw/{}", ptr_escape(k)),
                        "structure.properties.raw.conflict",
                        format!(
                            "properties.raw.{k} ({}) conflicts with properties.{k} ({}); keep only properties.{k}",
                            v, typed
                        ),
                    ));
                }
            }
        }
    }
    let lookup = |k: &str| obj.get(k).or_else(|| raw.and_then(|r| r.get(k)));
    run_mode_warnings(
        lookup("extractDataEnabled"),
        lookup("dbTableName"),
        "/properties",
        diags,
    );
}

/// Run-mode diagnostics shared by spec and wire checks. `extractDataEnabled`
/// selects ETL (output written to dbTableName) vs query logic (graph compiled
/// to SQL at query time); the loader defaults a missing key to false, and an
/// extracted model without dbTableName is treated as not extracted.
pub fn run_mode_warnings(
    extract: Option<&Value>,
    table: Option<&Value>,
    base: &str,
    diags: &mut Vec<Diag>,
) {
    let source = "DwTableLoader#loadProperties; QueryUtils#isExtractDataEnabled";
    let blank_table = table
        .and_then(Value::as_str)
        .map(|s| s.trim().is_empty())
        .unwrap_or(true);
    match extract.and_then(Value::as_bool) {
        None if extract.is_none() => diags.push(Diag::new(
            format!("{}/extractDataEnabled", base),
            "warn.properties.runMode.unset",
            source,
            "extractDataEnabled is not set, so the platform loads this model as query logic \
             (not extracted; queries compile the graph to SQL). Set true for ETL output to \
             dbTableName, or false to make query logic explicit",
        )),
        Some(true) if blank_table => diags.push(Diag::new(
            format!("{}/dbTableName", base),
            "warn.properties.runMode.noTable",
            source,
            "extractDataEnabled is true but dbTableName is blank; the platform treats the \
             model as not extracted. Set dbTableName to the output table",
        )),
        _ => {}
    }
}

fn prop_kind_desc(kind: PropKind) -> &'static str {
    match kind {
        PropKind::ModelDataType => "\"DataFlow\" or \"Ods\" for generated specs",
        PropKind::Bool => "a boolean",
        PropKind::Str => "a string",
        PropKind::StrList => "an array of strings",
        PropKind::ModifyDbTable => {
            "an array of \"field\"/\"index\"/\"constraint\" (or a legacy boolean)"
        }
    }
}

fn validate_parameters(spec: &Value, diags: &mut Vec<Diag>) {
    let Some(ps) = spec.get("parameters") else {
        return;
    };
    let Some(arr) = ps.as_array() else {
        diags.push(Diag::spec(
            "/parameters",
            "structure.parameters",
            "parameters must be an array",
        ));
        return;
    };
    for (i, p) in arr.iter().enumerate() {
        let path = format!("/parameters/{}", i);
        let Some(obj) = p.as_object() else {
            diags.push(Diag::spec(
                path,
                "structure.parameter",
                "parameter must be an object",
            ));
            continue;
        };
        for k in obj.keys() {
            if !PARAMETER_KEYS.contains(&k.as_str()) {
                diags.push(Diag::spec(
                    format!("{}/{}", path, ptr_escape(k)),
                    "structure.parameter.key",
                    format!("unexpected parameter key {:?}; use raw", k),
                ));
            }
        }
        for k in ["name", "dataType"] {
            match p.get(k).and_then(Value::as_str) {
                Some(s) if !s.is_empty() => {}
                _ => diags.push(Diag::spec(
                    format!("{}/{}", path, k),
                    "field.required",
                    format!("parameter.{} must be a non-empty string", k),
                )),
            }
        }
        if let Some(r) = obj.get("raw") {
            if !r.is_object() {
                diags.push(Diag::spec(
                    format!("{}/raw", path),
                    "structure.parameter.raw",
                    "parameter.raw must be an object",
                ));
            }
        }
    }
}

fn validate_subprocesses(spec: &Value, diags: &mut Vec<Diag>) {
    let Some(sp) = spec.get("subProcesses") else {
        return;
    };
    let Some(obj) = sp.as_object() else {
        diags.push(Diag::spec(
            "/subProcesses",
            "structure.subprocesses",
            "subProcesses must be an object",
        ));
        return;
    };
    for (id, item) in obj {
        let path = format!("/subProcesses/{}", ptr_escape(id));
        let Some(iobj) = item.as_object() else {
            diags.push(Diag::spec(
                path,
                "structure.subprocess",
                "subProcesses entries must be objects",
            ));
            continue;
        };
        for k in iobj.keys() {
            if !SUBPROCESS_KEYS.contains(&k.as_str()) {
                diags.push(Diag::spec(
                    format!("{}/{}", path, ptr_escape(k)),
                    "structure.subprocess.key",
                    format!("unexpected subProcesses key {:?}; use raw", k),
                ));
            }
        }
        match item.get("rootNodeId").and_then(Value::as_str) {
            Some(s) if !s.is_empty() => {}
            _ => diags.push(Diag::spec(
                format!("{}/rootNodeId", path),
                "structure.subprocess",
                "subProcesses.rootNodeId must be a non-empty string",
            )),
        }
        match item.get("nodeIds") {
            Some(Value::Array(arr)) => {
                for (ni, v) in arr.iter().enumerate() {
                    if !v.is_string() {
                        diags.push(Diag::spec(
                            format!("{}/nodeIds/{}", path, ni),
                            "structure.subprocess",
                            "nodeIds entries must be strings",
                        ));
                    }
                }
            }
            _ => diags.push(Diag::spec(
                format!("{}/nodeIds", path),
                "structure.subprocess",
                "subProcesses.nodeIds must be an array",
            )),
        }
        if let Some(r) = iobj.get("raw") {
            if !r.is_object() {
                diags.push(Diag::spec(
                    format!("{}/raw", path),
                    "structure.subprocess.raw",
                    "subProcesses.raw must be an object",
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Graph + semantic validation (spec paths)
// ---------------------------------------------------------------------------

fn validate_graph_semantics(spec: &Value, descs: &[NodeDesc], diags: &mut Vec<Diag>) {
    // name-resolution memo shared across per-node checks
    let key_to_idx_s: HashMap<String, usize> = descs
        .iter()
        .enumerate()
        .map(|(i, d)| (d.key.clone(), i))
        .collect();
    let mut name_memo: HashMap<String, Option<Vec<String>>> = HashMap::new();
    let param_names_s: HashSet<String> = spec
        .get("parameters")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|p| p.get("name").and_then(Value::as_str))
                .map(|n| n.to_uppercase())
                .collect()
        })
        .unwrap_or_default();

    for d in descs {
        let NodeBody::Typed(sn) = d.body else {
            continue;
        };
        let ty = d.ty.as_deref().unwrap_or("");
        let n = d.inputs.len();
        // Hard input counts protect projection. Advisory topology diagnostics
        // come from the emitted wire, including for rawNode bodies.
        if let Some(message) = node_input_arity_error(ty, n) {
            diags.push(Diag::spec(
                format!("/nodes/{}/inputs", d.idx),
                NODE_INPUT_ARITY_RULE,
                message,
            ));
        }

        // fields requirement / derivability
        if sn.get("fields").is_none() {
            match ty {
                "Select" => check_select_derivable(sn, d.idx, diags),
                "Output" => {} // always derivable from its single input
                _ => diags.push(Diag::spec(
                    format!("/nodes/{}/fields", d.idx),
                    "field.required",
                    format!("{} nodes require explicit fields (no shape inference for pivot/join/agg/source types)", ty),
                )),
            }
        }

        // type-specific config requirements
        let cfg = sn.get("config").and_then(Value::as_object);
        if ty == "ModelTable" {
            let blank = cfg
                .and_then(|c| c.get("moduleTablePath"))
                .and_then(Value::as_str)
                .map(|s| s.trim().is_empty())
                .unwrap_or(true);
            if blank {
                diags.push(Diag::spec(
                    format!("/nodes/{}/config/moduleTablePath", d.idx),
                    "config.modeltable.path",
                    "ModelTable.moduleTablePath must be a non-blank string",
                ));
            }
        }
        if ty == "Union" {
            check_union_projection_widths(sn, d, diags);
        }
        if ty == "ColToRow" {
            check_spec_col_to_row_headers(sn, d.idx, diags);
        }
        if ty == "Select" {
            check_select_names(
                d,
                descs,
                &key_to_idx_s,
                &mut name_memo,
                &param_names_s,
                diags,
            );
        }

        // raw collision with generated keys AND config keys: both are
        // emitted onto the same wire object, so an overlap would silently
        // overwrite regardless of whether the values agree.
        if let Some(raw) = sn.get("raw").and_then(Value::as_object) {
            let cfg = sn.get("config").and_then(Value::as_object);
            for k in raw.keys() {
                if GENERATED_NODE_KEYS.contains(&k.as_str())
                    || cfg.is_some_and(|c| c.contains_key(k))
                {
                    diags.push(Diag::spec(
                        format!("/nodes/{}/raw/{}", d.idx, ptr_escape(k)),
                        "structure.node.raw.collision",
                        format!(
                            "raw key {:?} collides with a generated node or config key",
                            k
                        ),
                    ));
                }
            }
        }
    }

    // top-level raw collision
    if let Some(raw) = spec.get("raw").and_then(Value::as_object) {
        for k in raw.keys() {
            if GENERATED_ROOT_KEYS.contains(&k.as_str()) {
                diags.push(Diag::spec(
                    format!("/raw/{}", ptr_escape(k)),
                    "structure.raw.collision",
                    format!("raw key {:?} collides with a generated top-level key", k),
                ));
            }
        }
        if raw.contains_key("dataFlow") {
            diags.push(Diag::spec(
                "/raw/dataFlow",
                "structure.raw.dataFlow",
                "raw.dataFlow is forbidden: DataFlow has no whole-document raw bypass",
            ));
        }
    }

    // a runnable flow needs a default Output (typed or rawNode)
    if !descs.iter().any(is_default_output) {
        diags.push(Diag::spec(
            "/nodes",
            "flow.noDefaultOutput",
            "no node resolves to the default Output (id \"default\")",
        ));
    }
}

const GENERATED_NODE_KEYS: [&str; 12] = [
    "type",
    "id",
    "alias",
    "inputNodes",
    "fields",
    "originalFields",
    "dimensions",
    "measures",
    "steps",
    "stepCount",
    "hierarchies",
    "lastModifyTime",
];
const GENERATED_ROOT_KEYS: [&str; 6] = [
    "version",
    "properties",
    "parameters",
    "dimensions",
    "measures",
    "dataFlow",
];

fn check_select_derivable(sn: &Value, idx: usize, diags: &mut Vec<Diag>) {
    let Some(steps) = sn.get("steps").and_then(Value::as_array) else {
        return; // no steps: fields = input clone, derivable
    };
    for (si, s) in steps.iter().enumerate() {
        if s.get("rawStep").is_some() {
            diags.push(Diag::spec(
                format!("/nodes/{}/fields", idx),
                "field.required",
                format!("rawStep at /nodes/{}/steps/{} changes fields unpredictably; provide explicit fields", idx, si),
            ));
            continue;
        }
        let ty = s.get("type").and_then(Value::as_str).unwrap_or("");
        if matches!(ty, "SplitField" | "Text2Id") {
            diags.push(Diag::spec(
                format!("/nodes/{}/fields", idx),
                "field.required",
                format!(
                    "step {} at /nodes/{}/steps/{} changes field shape; provide explicit fields",
                    ty, idx, si
                ),
            ));
        }
    }
}

// ---------------------------------------------------------------------------
// Field-name resolution (provable shapes only) — used for operated-field
// existence checks, ColToRow source references and explicit-vs-derived
// comparison. Returns None whenever the shape cannot be proven.
// ---------------------------------------------------------------------------

fn field_names_of(fields: &Value) -> Vec<String> {
    fields
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|f| f.get("name").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Evolve a name list through one typed step (names only). Delegates to the
/// shared `evolve_names`; `Err` means a step-time name collision (reported
/// separately by the caller), `Ok(false)` means the shape is unprovable.
fn step_evolve_names(names: &mut Vec<String>, step: &Value) -> bool {
    matches!(evolve_names(names, step), Ok(true))
}

#[cfg(test)]
mod name_cache_tests;

/// Resolve a node's output field names when provable (explicit fields,
/// Output identity clone, or Select step simulation; a rawNode contributes
/// its verbatim body's `fields` when present). None = unknown.
fn resolve_field_names(
    descs: &[NodeDesc],
    key_to_idx: &HashMap<String, usize>,
    key: &str,
    memo: &mut HashMap<String, Option<Vec<String>>>,
) -> Option<Vec<String>> {
    if let Some(m) = memo.get(key) {
        return m.clone();
    }

    // Only Select and Output inherit a single predecessor's names. Walk that
    // dependency chain on the heap, then evolve/cache every node on the way
    // back. Identity nodes may never need their own checks, so the first
    // consumer can encounter an arbitrarily long uncached chain here.
    let mut pending = Vec::new();
    let mut visiting = HashSet::new();
    let mut current_key = key;
    let mut names = loop {
        if let Some(cached) = memo.get(current_key) {
            break cached.clone();
        }
        if !visiting.insert(current_key) {
            break None; // cycle guard (graph already diagnosed)
        }
        let resolved = match key_to_idx.get(current_key).map(|&i| &descs[i]) {
            Some(d) => match d.body {
                // The verbatim body's fields are the only provable names.
                NodeBody::Raw(raw) => raw.get("fields").map(field_names_of),
                NodeBody::Typed(sn) => {
                    if let Some(fields) = sn.get("fields") {
                        Some(field_names_of(fields))
                    } else if matches!(d.ty.as_deref(), Some("Select" | "Output")) {
                        if let Some(pred) = d.inputs.first() {
                            let steps = if d.ty.as_deref() == Some("Select") {
                                sn.get("steps").and_then(Value::as_array)
                            } else {
                                None
                            };
                            pending.push((current_key, steps));
                            current_key = pred;
                            continue;
                        }
                        None
                    } else {
                        None
                    }
                }
            },
            None => None,
        };
        memo.insert(current_key.to_string(), resolved.clone());
        break resolved;
    };

    while let Some((pending_key, steps)) = pending.pop() {
        if let (Some(current), Some(steps)) = (names.as_mut(), steps) {
            for step in steps {
                if !step_evolve_names(current, step) {
                    names = None;
                    break;
                }
            }
        }
        memo.insert(pending_key.to_string(), names.clone());
    }
    names
}

/// Combined Select name checks, evolved ONCE per node: the per-step
/// operated-field existence and expression-reference checks plus the
/// explicit-`fields`-vs-derived multiset comparison all read the same
/// predecessor name list walked through the typed steps. Previously two
/// separate passes re-evolved identical name lists; the merged pass keeps
/// diagnostic order (step diagnostics in step order, then at most one
/// `field.mismatch`) and every early-exit condition of both checks.
fn check_select_names(
    d: &NodeDesc,
    descs: &[NodeDesc],
    key_to_idx: &HashMap<String, usize>,
    memo: &mut HashMap<String, Option<Vec<String>>>,
    param_names: &HashSet<String>,
    diags: &mut Vec<Diag>,
) {
    let NodeBody::Typed(sn) = d.body else { return };
    let Some(pred_key) = d.inputs.first() else {
        return;
    };
    let explicit = sn.get("fields").and_then(Value::as_array);
    let steps = sn.get("steps").and_then(Value::as_array);
    // A leading rawStep stops step checking immediately and makes the name
    // derivation unprovable, so neither check can emit a diagnostic.
    if steps
        .and_then(|arr| arr.first())
        .map(|s| s.get("rawStep").is_some())
        .unwrap_or(false)
    {
        return;
    }
    let has_checkable_steps = steps.map(|arr| !arr.is_empty()).unwrap_or(false);
    // No explicit projection and no steps to check: nothing to validate.
    // (Resolving predecessor names is a pure memo side effect with no
    // diagnostic effect, so it is skipped here.)
    if explicit.is_none() && !has_checkable_steps {
        return;
    }
    let Some(mut current) = resolve_field_names(descs, key_to_idx, pred_key, memo) else {
        return; // cannot prove the input field set
    };
    // names evolve first: collision detection + authoritative name set
    let mut derivable = true;
    if let Some(steps) = steps {
        for (si, st) in steps.iter().enumerate() {
            if st.get("rawStep").is_some() {
                derivable = false;
                break; // tracking lost
            }
            let ty = st.get("type").and_then(Value::as_str).unwrap_or("");
            if step_requires_existing_fields(ty, st) {
                if let Some(fl) = st.get("fields").and_then(Value::as_array) {
                    for (fi, fv) in fl.iter().enumerate() {
                        if let Some(name) = fv.as_str() {
                            if !current.iter().any(|c| field_eq(c, name)) {
                                diags.push(Diag::spec(
                                    format!("/nodes/{}/steps/{}/fields/{}", d.idx, si, fi),
                                    STEP_FIELD_NOT_FOUND,
                                    format!("step {} references unknown field {:?}", ty, name),
                                ));
                            }
                        }
                    }
                }
            }
            // conservative expression check: bracket refs in
            // filter/addField.exp/transformFieldInfo.exp must resolve to a
            // current field or a declared parameter (unqualified,
            // case-insensitive). Qualified refs and unparseable grammar are
            // skipped — never guessed.
            for (exp, epath) in [
                (st.get("filter").and_then(Value::as_str), "filter"),
                (
                    st.pointer("/addField/exp").and_then(Value::as_str),
                    "addField/exp",
                ),
                (
                    st.pointer("/transformFieldInfo/exp")
                        .and_then(Value::as_str),
                    "transformFieldInfo/exp",
                ),
            ] {
                let Some(exp) = exp else { continue };
                for (name, qualified) in exp_bracket_refs(exp) {
                    if qualified || name.is_empty() {
                        continue;
                    }
                    let upper = name.to_uppercase();
                    let known =
                        current.iter().any(|c| field_eq(c, &name)) || param_names.contains(&upper);
                    if !known {
                        diags.push(Diag::spec(
                            format!("/nodes/{}/steps/{}/{}", d.idx, si, epath),
                            "err.exp.ref.notfound",
                            format!(
                                "expression references unknown field/parameter {:?} (unqualified refs resolve against current fields + parameters)",
                                name
                            ),
                        ));
                    }
                }
            }
            match evolve_names(&mut current, st) {
                Ok(true) => {}
                Ok(false) => {
                    derivable = false;
                    break; // tracking lost
                }
                Err(tag) => {
                    // step-time name collision (AddField/Refactor rename):
                    // the platform would produce two fields with the same
                    // name
                    diags.push(Diag::spec(
                        format!("/nodes/{}/steps/{}/{}", d.idx, si, tag),
                        "field.duplicate",
                        format!("step {} creates a duplicate field name", ty),
                    ));
                    derivable = false;
                    break;
                }
            }
        }
    }
    // Compare a Select's explicit `fields` against the provable derivation:
    // name multiset (order-insensitive, Unicode-aware field_eq) — mirrors
    // QueryImpl name semantics (toUpperCase). Display/other attributes are
    // never required to match.
    let Some(explicit) = explicit else { return };
    if !derivable {
        return;
    }
    let exp_names: Vec<String> = explicit
        .iter()
        .filter_map(|f| f.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    if !name_multiset_eq(&exp_names, &current) {
        diags.push(Diag::spec(
            format!("/nodes/{}/fields", d.idx),
            "field.mismatch",
            format!(
                "explicit fields {:?} do not match derivable output {:?}",
                exp_names, current
            ),
        ));
    }
}

/// Projection indexes input aliases by the positions in each effective row.
fn check_union_projection_widths(sn: &Value, d: &NodeDesc, diags: &mut Vec<Diag>) {
    let Some(rows) = sn
        .pointer("/config/unionMapArray")
        .and_then(Value::as_array)
    else {
        return;
    };
    for (i, row) in rows.iter().enumerate() {
        if !union_row_is_visible(row) {
            continue;
        }
        // The closed spec shape checks that values exists and is an array.
        let Some(values) = row.get("values").and_then(Value::as_array) else {
            continue;
        };
        if let Some(message) = union_row_width_error(i, values.len(), d.inputs.len()) {
            diags.push(Diag::spec(
                format!("/nodes/{}/config/unionMapArray/{}/values", d.idx, i),
                UNION_MAP_KEY_RULE,
                message,
            ));
        }
    }
}

/// The typed spec requires pivot headers to be declared as output fields.
/// Row widths and source references are checked on the emitted wire.
fn check_spec_col_to_row_headers(sn: &Value, idx: usize, diags: &mut Vec<Diag>) {
    let Some(info) = sn
        .get("config")
        .and_then(|c| c.get("colToRowInfo"))
        .and_then(Value::as_object)
    else {
        return;
    };
    let headers = info.get("headers").and_then(Value::as_array);
    let values = info.get("valuesArray").and_then(Value::as_array);
    let (Some(h), Some(v)) = (headers, values) else {
        return;
    };
    if h.is_empty() || v.is_empty() {
        return;
    }
    // every header must name a declared output field
    let field_names: HashSet<String> = sn
        .get("fields")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|f| f.get("name").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    for (i, hv) in h.iter().enumerate() {
        if let Some(name) = hv.as_str() {
            if !name.is_empty() && !field_names.is_empty() && !field_names.contains(name) {
                diags.push(Diag::spec(
                    format!("/nodes/{}/config/colToRowInfo/headers/{}", idx, i),
                    "field.name",
                    format!(
                        "colToRowInfo.headers[{}] {:?} has no matching output field",
                        i, name
                    ),
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Archive / rawTable forms
// ---------------------------------------------------------------------------

/// Borrowed archive data whose node IDs and bodies have also been validated.
struct ValidatedArchive<'a> {
    top: &'a Map<String, Value>,
    flow: &'a Map<String, Value>,
    nodes: &'a [Value],
}

fn validate_archive<'a>(
    spec: &Map<String, Value>,
    archive: &'a Value,
    diags: &mut Vec<Diag>,
) -> Option<ValidatedArchive<'a>> {
    let initial_len = diags.len();
    for k in spec.keys() {
        if k != "format" && k != "archive" {
            diags.push(Diag::spec(
                format!("/{}", ptr_escape(k)),
                "structure.archive.key",
                format!("unexpected key {:?} on archive form", k),
            ));
        }
    }
    let Some(archive) = archive.as_object() else {
        diags.push(Diag::spec(
            "/archive",
            "structure.archive",
            "archive must be an object",
        ));
        return None;
    };
    for k in archive.keys() {
        if !["top", "flow", "nodes"].contains(&k.as_str()) {
            diags.push(Diag::spec(
                format!("/archive/{}", ptr_escape(k)),
                "structure.archive.key",
                format!("unexpected archive key {:?}", k),
            ));
        }
    }
    let top = archive.get("top").and_then(Value::as_object);
    let flow = archive.get("flow").and_then(Value::as_object);
    for (k, object) in [("top", top), ("flow", flow)] {
        if object.is_none() {
            diags.push(Diag::spec(
                format!("/archive/{}", k),
                "structure.archive",
                format!("archive.{} must be an object", k),
            ));
        }
    }
    let nodes = archive.get("nodes").and_then(Value::as_array);
    match nodes {
        Some(arr) => {
            let mut ids = HashSet::new();
            for (i, e) in arr.iter().enumerate() {
                let path = format!("/archive/nodes/{}", i);
                let Some(eobj) = e.as_object() else {
                    diags.push(Diag::spec(
                        path,
                        "structure.archive.node",
                        "archive node entries must be objects",
                    ));
                    continue;
                };
                for k in eobj.keys() {
                    if k != "id" && k != "body" {
                        diags.push(Diag::spec(
                            format!("{}/{}", path, ptr_escape(k)),
                            "structure.archive.node.key",
                            format!("unexpected archive node key {:?}", k),
                        ));
                    }
                }
                match eobj.get("id").and_then(Value::as_str) {
                    Some(s) if !s.is_empty() => {
                        if !ids.insert(s.to_string()) {
                            diags.push(Diag::spec(
                                format!("{}/id", path),
                                "structure.archive.node.id",
                                format!("duplicate archive node id {:?}", s),
                            ));
                        }
                    }
                    _ => diags.push(Diag::spec(
                        format!("{}/id", path),
                        "structure.archive.node.id",
                        "archive node.id must be a non-empty string",
                    )),
                }
                match eobj.get("body") {
                    Some(v) if v.is_object() => {}
                    _ => diags.push(Diag::spec(
                        format!("{}/body", path),
                        "structure.archive.node",
                        "archive node.body must be a wire node object",
                    )),
                }
            }
        }
        None => diags.push(Diag::spec(
            "/archive/nodes",
            "structure.archive.nodes",
            "archive.nodes must be an array",
        )),
    }
    // collisions: top must not contain dataFlow; flow must not contain nodes
    if let Some(top) = top {
        if top.contains_key("dataFlow") {
            diags.push(Diag::spec(
                "/archive/top/dataFlow",
                "structure.archive.collision",
                "archive.top must not contain dataFlow",
            ));
        }
    }
    if let Some(flow) = flow {
        if flow.contains_key("nodes") {
            diags.push(Diag::spec(
                "/archive/flow/nodes",
                "structure.archive.collision",
                "archive.flow must not contain nodes",
            ));
        }
    }
    if diags.len() != initial_len {
        return None;
    }
    Some(ValidatedArchive {
        top: top?,
        flow: flow?,
        nodes: nodes?,
    })
}

fn validate_rawtable<'a>(
    spec: &Map<String, Value>,
    rawtable: &'a Value,
    diags: &mut Vec<Diag>,
) -> Option<&'a Map<String, Value>> {
    let initial_len = diags.len();
    for k in spec.keys() {
        if k != "format" && k != "rawTable" {
            diags.push(Diag::spec(
                format!("/{}", ptr_escape(k)),
                "structure.rawTable.key",
                format!("unexpected key {:?} on rawTable form", k),
            ));
        }
    }
    let Some(table) = rawtable.as_object() else {
        diags.push(Diag::spec(
            "/rawTable",
            "structure.rawTable",
            "rawTable must be a .tbl object",
        ));
        return None;
    };
    (diags.len() == initial_len).then_some(table)
}

fn build_archive(archive: ValidatedArchive<'_>) -> Value {
    let mut tbl = archive.top.clone();
    let mut flow = archive.flow.clone();
    let mut nodes = Map::new();
    for node in archive.nodes {
        let id = node["id"].as_str().expect("validated archive node ID");
        nodes.insert(id.to_owned(), node["body"].clone());
    }
    flow.insert("nodes".into(), Value::Object(nodes));
    tbl.insert("dataFlow".into(), Value::Object(flow));
    Value::Object(tbl)
}

// ---------------------------------------------------------------------------
// Generated form build
// ---------------------------------------------------------------------------

/// Computed output fields for one node plus per-step emission hints.
struct ComputedNode {
    fields: Vec<Value>,
    /// `originFieldInfo` hints parallel to the spec `steps` array
    /// (Select Refactor renames only; empty for other node types)
    step_hints: Vec<Option<Value>>,
}

/// Compute output fields in topo order; returns descriptors with computed
/// `out_fields` for emission and wire-diag mapping.
fn compute_generated_fields<'a>(
    descs: Vec<NodeDesc<'a>>,
    diags: &mut Vec<Diag>,
) -> Vec<NodeDesc<'a>> {
    let key_to_idx: HashMap<String, usize> = descs
        .iter()
        .enumerate()
        .map(|(i, d)| (d.key.clone(), i))
        .collect();
    let mut descs = descs;
    for i in 0..descs.len() {
        let (cf, err) = compute_node_fields(&descs, i, &key_to_idx);
        match (cf, err) {
            (Some(c), _) => {
                descs[i].out_fields = Some(c.fields);
                descs[i].step_hints = c.step_hints;
            }
            (None, Some(e)) => diags.push(e),
            (None, None) => {}
        }
    }
    descs
}

/// Emit the wire document from descriptors with computed fields; typed
/// emission consumes `out_fields`. Returns the wire value alongside the
/// descriptors for wire-diag mapping.
fn emit_generated_wire<'a>(
    spec: &Value,
    mut descs: Vec<NodeDesc<'a>>,
    diags: &mut Vec<Diag>,
) -> (Option<Value>, Vec<NodeDesc<'a>>) {
    // Typed emission consumes `out_fields`; collect the read-only default
    // Output partition and extract warnings before that consuming pass.
    let (top_dims, top_measures, partition_diag) = default_output_partition(&descs);
    let extract_diags = extract_dbfield_diags(spec, &descs);

    // emit nodes
    let mut nodes_map = Map::new();
    let aliases: HashMap<String, String> = descs
        .iter()
        .map(|d| (d.wire_key.clone(), node_alias(d)))
        .collect();
    for d in &mut descs {
        let input_alias = d
            .inputs_wire
            .first()
            .and_then(|id| aliases.get(id))
            .map(String::as_str);
        let body = match d.body {
            NodeBody::Raw(raw) => raw.clone(), // verbatim, never mutated
            NodeBody::Typed(sn) => match emit_typed_node(sn, d, input_alias) {
                Ok(b) => b,
                Err(e) => {
                    diags.push(e);
                    continue;
                }
            },
        };
        nodes_map.insert(d.wire_key.clone(), body);
    }
    if diags.iter().any(|d| !d.is_warning()) {
        return (None, descs);
    }

    // dataFlow
    let mut flow = Map::new();
    flow.insert("nodes".into(), Value::Object(nodes_map));
    if let Some(sp) = spec.get("subProcesses") {
        let subprocesses = sp.as_object().expect("validated subProcesses is an object");
        flow.insert("subProcesses".into(), emit_subprocesses(subprocesses));
    }

    // top-level
    let mut tbl = Map::new();
    tbl.insert(
        "version".into(),
        spec.get("version")
            .cloned()
            .unwrap_or_else(|| Value::from(SAVE_VERSION)),
    );
    match emit_properties(spec) {
        Ok(v) => {
            tbl.insert("properties".into(), v);
        }
        Err(e) => {
            diags.push(e);
            return (None, descs);
        }
    }
    if let Some(p) = spec.get("parameters") {
        let parameters = p.as_array().expect("validated parameters is an array");
        tbl.insert("parameters".into(), emit_parameters(parameters));
    }
    // top dimensions/measures from the default Output; empty partitions are
    // omitted entirely (the platform writes no empty arrays)
    if let Some(d) = partition_diag {
        diags.push(d);
    }
    diags.extend(extract_diags);
    if !top_dims.is_empty() {
        tbl.insert("dimensions".into(), Value::Array(top_dims));
    }
    if !top_measures.is_empty() {
        tbl.insert("measures".into(), Value::Array(top_measures));
    }
    apply_wire_hints(spec, &mut tbl, None);
    tbl.insert("dataFlow".into(), Value::Object(flow));
    // top raw merge (collisions already validated)
    if let Some(raw) = spec.get("raw").and_then(Value::as_object) {
        for (k, v) in raw {
            tbl.insert(k.clone(), v.clone());
        }
    }
    if diags.iter().any(|d| !d.is_warning()) {
        return (None, descs);
    }
    (Some(Value::Object(tbl)), descs)
}

/// Build the wire document from already-prepared descriptors; returns the
/// wire value alongside descriptors for wire-diag mapping. Typed emission may
/// consume `out_fields`, so returned descriptors are not guaranteed to retain them.
fn build_generated_collect_inner<'a>(
    spec: &Value,
    descs: Vec<NodeDesc<'a>>,
    diags: &mut Vec<Diag>,
    mut profile: Option<&mut GeneratedCompileProfile>,
) -> (Option<Value>, Vec<NodeDesc<'a>>) {
    let field_start = profile_start(&profile);
    let descs = compute_generated_fields(descs, diags);
    profile_stage!(profile, field_compute_ns, field_start);
    if let Some(p) = profile.as_mut() {
        p.nodes = descs.len();
        p.input_edges = descs.iter().map(|d| d.inputs.len()).sum();
        p.fields = descs
            .iter()
            .map(|d| d.out_fields.as_ref().map_or(0, Vec::len))
            .sum();
        p.steps = descs
            .iter()
            .filter_map(|d| match d.body {
                NodeBody::Typed(sn) => sn.get("steps").and_then(Value::as_array),
                NodeBody::Raw(_) => None,
            })
            .map(Vec::len)
            .sum();
    }
    if diags.iter().any(|d| !d.is_warning()) {
        return (None, descs);
    }

    let emit_start = profile_start(&profile);
    let result = emit_generated_wire(spec, descs, diags);
    profile_stage!(profile, wire_emit_ns, emit_start);
    result
}

/// Resolve a spec input key to its prepared descriptor.
fn input_desc<'a>(
    d: &NodeDesc,
    descs: &'a [NodeDesc<'a>],
    key_to_idx: &HashMap<String, usize>,
    pos: usize,
) -> Option<&'a NodeDesc<'a>> {
    let key = d.inputs.get(pos)?;
    let &i = key_to_idx.get(key)?;
    Some(&descs[i])
}

/// The alias consumers see for a node (typed: `alias` or key; rawNode: body
/// alias or spec key).
fn node_alias(d: &NodeDesc) -> String {
    d.alias.clone().unwrap_or_else(|| d.key.clone())
}

/// Whether the node is a lineage source, including rawNode bodies whose
/// `type` says FileInput/ModelTable/etc.
fn node_is_source(d: &NodeDesc) -> bool {
    is_source(d.ty.as_deref().unwrap_or(""))
}

/// Proven root lineage of a predecessor field: the oldest `(node, field)`
/// pair we can stand behind. Computed fields (nonblank `exp`) and
/// pivot-born/unmatched columns carry NO origin — never fabricated. A
/// source's own fields root at the source itself, so stale explicit
/// `original*` on them is rewritten rather than trusted.
fn field_origin(f: &Value, pred: &NodeDesc, alias: Option<&str>) -> Option<(String, String)> {
    let nonblank = |k: &str| {
        f.get(k)
            .and_then(Value::as_str)
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
    };
    if has_exp(f) {
        return None;
    }
    if node_is_source(pred) {
        let name = f.get("name").and_then(Value::as_str).unwrap_or("");
        if !name.is_empty() {
            let alias = alias
                .map(str::to_string)
                .unwrap_or_else(|| node_alias(pred));
            return Some((alias, name.to_string()));
        }
        return None;
    }
    if nonblank("originalNode") && nonblank("originalField") {
        return Some((
            f["originalNode"].as_str().unwrap_or("").to_string(),
            f["originalField"].as_str().unwrap_or("").to_string(),
        ));
    }
    None
}

fn clear_field_origin(field: &mut Map<String, Value>) {
    field.remove("originalNode");
    field.remove("originalField");
}

/// Drop the root and upstream alias while keeping the field reference.
/// Callers can retain that reference or replace it with a resolved one.
fn clear_origin_and_input_node(field: &mut Map<String, Value>) {
    clear_field_origin(field);
    field.remove("inputNode");
}

/// Drop both the root origin and the entire direct input reference.
fn clear_field_lineage(field: &mut Map<String, Value>) {
    clear_origin_and_input_node(field);
    field.remove("inputField");
}

/// Reset predecessor metadata that belongs to the upstream projection.
fn clear_inherited_projection(field: &mut Map<String, Value>, retain_agg_type: bool) {
    clear_field_lineage(field);
    field.remove("exp");
    field.remove("isAggFun");
    if !retain_agg_type {
        field.remove("aggType");
    }
    field.remove("modifiedInfo");
}

/// Resolved and simulated fields share the same declaration overlay.
/// The caller assigns the name explicitly. The expression and lineage come
/// from the projection, while the declaration may supply aggType.
const ENFORCED_FIELD_KEYS: [&str; 6] = [
    "name",
    "inputField",
    "inputNode",
    "originalField",
    "originalNode",
    "exp",
];

fn overlay_declared_metadata(field: &mut Map<String, Value>, declared: &Value) {
    if let Some(metadata) = declared.as_object() {
        for (key, value) in metadata {
            if !ENFORCED_FIELD_KEYS.contains(&key.as_str()) {
                field.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Merge a declared field with its resolved predecessor field: upstream
/// metadata (dataType, dbfield, isDimension, length, ...) forms the base,
/// declared non-lineage keys override it, and direct lineage is set from the
/// resolution — `inputField` = predecessor field name, `inputNode` = input
/// alias (when `emit_input_node`), `original*` = proven origin only.
fn merge_declared(
    declared: &Value,
    pred_field: &Value,
    input_field: &str,
    input_node: Option<&str>,
    origin: Option<(String, String)>,
    retain_agg_type: bool,
) -> Value {
    let mut m = pred_field.as_object().cloned().unwrap_or_default();
    m.remove("name");
    clear_inherited_projection(&mut m, retain_agg_type);
    overlay_declared_metadata(&mut m, declared);
    if let Some(nm) = declared.get("name") {
        m.insert("name".into(), nm.clone());
    }
    m.insert("inputField".into(), Value::String(input_field.to_string()));
    if let Some(ia) = input_node {
        m.insert("inputNode".into(), Value::String(ia.to_string()));
    }
    if let Some((on, of)) = origin {
        m.insert("originalNode".into(), Value::String(on));
        m.insert("originalField".into(), Value::String(of));
    }
    Value::Object(m)
}

/// Emit a computed declaration (`exp` present), keeping its inputField but
/// dropping the root and inputNode since no single input is proven.
fn emit_computed(declared: &Value) -> Value {
    let mut m = declared.as_object().cloned().unwrap_or_default();
    clear_origin_and_input_node(&mut m);
    Value::Object(m)
}

/// Strip unproven lineage from a declared field that could not be resolved
/// (opaque reshaping shapes, hidden Union members): keep the declaration —
/// including any explicit direct refs — but drop the original* pair.
fn emit_unresolved(declared: &Value) -> Value {
    let mut m = declared.as_object().cloned().unwrap_or_default();
    clear_field_origin(&mut m);
    Value::Object(m)
}

fn field_str<'a>(f: &'a Value, k: &str) -> Option<&'a str> {
    f.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The name a field is matched by: declared `inputField` when present else
/// `name` (Join/Union/Distinct resolution semantics).
fn field_match_name(f: &Value) -> &str {
    field_str(f, "inputField")
        .or_else(|| field_str(f, "name"))
        .unwrap_or("")
}

struct ProjectionField<'a> {
    first: &'a Value,
    unique: bool,
}

/// Field resolution uses the first case-folded match. Inferring a Union
/// width additionally requires each mapped name to resolve unambiguously.
struct ProjectionLookup<'a> {
    aliases: Vec<String>,
    alias_keys: Vec<String>,
    by_alias: HashMap<String, Vec<usize>>,
    all: Vec<usize>,
    field_maps: Vec<HashMap<String, ProjectionField<'a>>>,
}

impl<'a> ProjectionLookup<'a> {
    fn new(preds: &[&NodeDesc], fields_of: &[&'a Vec<Value>]) -> Self {
        let mut aliases = Vec::with_capacity(preds.len());
        let mut alias_keys = Vec::with_capacity(preds.len());
        let mut by_alias: HashMap<String, Vec<usize>> = HashMap::new();
        let mut field_maps = Vec::with_capacity(preds.len());
        for (pi, pred) in preds.iter().enumerate() {
            let alias = node_alias(pred);
            let alias_key = alias.to_uppercase();
            by_alias.entry(alias_key.clone()).or_default().push(pi);
            aliases.push(alias);
            alias_keys.push(alias_key);

            let mut by_name: HashMap<String, ProjectionField> = HashMap::new();
            for pf in fields_of[pi] {
                if let Some(name) = pf.get("name").and_then(Value::as_str) {
                    by_name
                        .entry(name.to_uppercase())
                        .and_modify(|entry| entry.unique = false)
                        .or_insert(ProjectionField {
                            first: pf,
                            unique: true,
                        });
                }
            }
            field_maps.push(by_name);
        }
        let all = (0..preds.len()).collect();
        Self {
            aliases,
            alias_keys,
            by_alias,
            all,
            field_maps,
        }
    }

    fn unique_field(&self, pos: usize, name: &str) -> Option<&'a Value> {
        let field = self.field_maps.get(pos)?.get(&name.to_uppercase())?;
        field.unique.then_some(field.first)
    }

    fn candidates(&self, want_node_key: Option<&str>) -> &[usize] {
        match want_node_key {
            Some(key) => self.by_alias.get(key).map(Vec::as_slice).unwrap_or(&[]),
            None => &self.all,
        }
    }
}

fn compute_node_fields(
    descs: &[NodeDesc],
    i: usize,
    key_to_idx: &HashMap<String, usize>,
) -> (Option<ComputedNode>, Option<Diag>) {
    let d = &descs[i];
    let sn = match d.body {
        NodeBody::Typed(sn) => sn,
        NodeBody::Raw(raw) => {
            // Absent fields mean unknown shape; the default Output
            // partition check reports that when fields are required.
            let computed = raw.get("fields").map(|f| ComputedNode {
                fields: f.as_array().cloned().unwrap_or_default(),
                step_hints: Vec::new(),
            });
            return (computed, None);
        }
    };
    let ty = d.ty.as_deref().unwrap_or("");
    // sources: declared fields are the root of lineage — each ordinary
    // field's original* pair is seeded/rewritten to (own alias, own name);
    // computed (exp) fields shed it. FileInput additionally gets the
    // identity inputField fill; ModelTable keeps no inputField.
    if is_source(ty) || ty == "SubProcess" {
        let Some(f) = sn.get("fields") else {
            return (None, None);
        };
        let mut fields = f.as_array().cloned().unwrap_or_default();
        if is_source(ty) {
            let alias = node_alias(d);
            for f in fields.iter_mut() {
                let computed = has_exp(f);
                let Some(m) = f.as_object_mut() else {
                    continue;
                };
                let name = m
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if computed || name.is_empty() {
                    clear_field_origin(m);
                } else {
                    m.insert("originalNode".into(), Value::String(alias.clone()));
                    m.insert("originalField".into(), Value::String(name));
                }
            }
        }
        if ty == "FileInput" {
            fill_fileinput_identity(&mut fields);
        }
        return (
            Some(ComputedNode {
                fields,
                step_hints: Vec::new(),
            }),
            None,
        );
    }
    match ty {
        "Select" => compute_select_fields(sn, d, descs, key_to_idx),
        "Output" => compute_output_fields(sn, d, descs, key_to_idx),
        "Distinct" => compute_distinct_fields(sn, d, descs, key_to_idx),
        "Join" => compute_join_fields(sn, d, descs, key_to_idx),
        "Union" => compute_union_fields(sn, d, descs, key_to_idx),
        _ => compute_reshaped_fields(sn, d, descs, key_to_idx),
    }
}

/// Output: explicit fields resolve against the single input; absent fields
/// derive by cloning predecessor fields with rewritten direct lineage.
fn compute_output_fields(
    sn: &Value,
    d: &NodeDesc,
    descs: &[NodeDesc],
    key_to_idx: &HashMap<String, usize>,
) -> (Option<ComputedNode>, Option<Diag>) {
    let Some(pred) = input_desc(d, descs, key_to_idx, 0) else {
        return (
            None,
            Some(Diag::spec(
                format!("/nodes/{}/inputs", d.idx),
                "err.dataflow.node.input",
                "Output requires 1 input",
            )),
        );
    };
    if let Some(declared) = sn.get("fields").and_then(Value::as_array) {
        let Some(pred_fields) = &pred.out_fields else {
            // raw predecessor without declared fields: the Output's own
            // declarations ARE the shape — emit them unresolved
            if matches!(pred.body, NodeBody::Raw(_)) {
                let fields = declared.iter().map(emit_computed).collect();
                return (
                    Some(ComputedNode {
                        fields: output_origin_policy(sn, fields, pred),
                        step_hints: Vec::new(),
                    }),
                    None,
                );
            }
            return (
                None,
                Some(Diag::spec(
                    format!("/nodes/{}/fields", d.idx),
                    "field.required",
                    "predecessor fields not computed",
                )),
            );
        };
        match resolve_declared_fields(sn, d, &[pred], &[pred_fields], true, false) {
            Ok(fields) => {
                return (
                    Some(ComputedNode {
                        fields: output_origin_policy(sn, fields, pred),
                        step_hints: Vec::new(),
                    }),
                    None,
                );
            }
            Err(e) => return (None, Some(e)),
        }
    }
    let Some(pred_fields) = &pred.out_fields else {
        return (
            None,
            Some(Diag::spec(
                format!("/nodes/{}/fields", d.idx),
                "field.required",
                "predecessor fields not computed",
            )),
        );
    };
    let out = pred_fields
        .iter()
        .map(|f| clone_passthrough(f, pred))
        .collect();
    (
        Some(ComputedNode {
            fields: output_origin_policy(sn, out, pred),
            step_hints: Vec::new(),
        }),
        None,
    )
}

/// Optional designer provenance: the immediate producer of a field born in
/// a typed AddField/ColToRow operation. The existing root-source policy is
/// unchanged unless an Output explicitly selects this representation.
fn output_origin_policy(sn: &Value, mut fields: Vec<Value>, pred: &NodeDesc) -> Vec<Value> {
    if sn.get("originPolicy").and_then(Value::as_str) != Some("creation") {
        return fields;
    }
    let Some(predecessor_fields) = pred.out_fields.as_ref() else {
        return fields;
    };
    for field in &mut fields {
        if has_exp(field) {
            continue;
        }
        let Some(input) = field.get("inputField").and_then(Value::as_str) else {
            continue;
        };
        let matches: Vec<_> = predecessor_fields
            .iter()
            .filter(|f| {
                f.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| field_eq(name, input))
            })
            .collect();
        if matches.len() != 1 {
            continue;
        }
        let name = matches[0].get("name").and_then(Value::as_str).unwrap();
        if local_field_creator(pred, name) {
            let map = field.as_object_mut().unwrap();
            map.insert("originalNode".into(), Value::from(node_alias(pred)));
            map.insert("originalField".into(), Value::from(name));
        }
    }
    fields
}

fn local_field_creator(pred: &NodeDesc, name: &str) -> bool {
    let NodeBody::Typed(sn) = pred.body else {
        return false;
    };
    match pred.ty.as_deref() {
        Some("ColToRow") => {
            let (Some(headers), Some(rows)) = (
                sn.pointer("/config/colToRowInfo/headers")
                    .and_then(Value::as_array),
                sn.pointer("/config/colToRowInfo/valuesArray")
                    .and_then(Value::as_array),
            ) else {
                return false;
            };
            // Empty headers or mappings compile as passthrough. A header
            // only creates a field when the pivot is actually enabled;
            // normal spec/wire validation checks the cell types/references.
            !headers.is_empty()
                && !rows.is_empty()
                && rows
                    .iter()
                    .all(|row| row.as_array().is_some_and(|r| r.len() == headers.len()))
                && headers
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|h| field_eq(h, name))
        }
        Some("Select") => {
            let Some(steps) = sn.get("steps").and_then(Value::as_array) else {
                return false;
            };
            let mut created: HashSet<String> = HashSet::new();
            for step in steps {
                let ty = step.get("type").and_then(Value::as_str).unwrap_or("");
                // No guesses beyond a completely understood step sequence.
                if step.get("rawStep").is_some()
                    || !step_supported(ty)
                    || matches!(ty, "SplitField" | "Text2Id")
                {
                    return false;
                }
                let selected: Vec<String> = step
                    .get("fields")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_uppercase)
                    .collect();
                match ty {
                    "AddField" => {
                        if let Some(n) = step.pointer("/addField/name").and_then(Value::as_str) {
                            created.insert(n.to_uppercase());
                        }
                    }
                    "RemoveField" => {
                        for n in selected {
                            created.remove(&n);
                        }
                    }
                    "Refactor" => {
                        if let (Some(old), Some(new)) = (
                            selected.first(),
                            step.pointer("/refactor/rename")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty()),
                        ) {
                            if created.remove(old) {
                                created.insert(new.to_uppercase());
                            }
                        }
                    }
                    _ => {}
                }
            }
            created.contains(&name.to_uppercase())
        }
        _ => false,
    }
}

/// Identity projection for Select/Output: strip local expressions, edits and
/// lineage, but retain aggType as designer refresh does for a direct input.
/// Set inputField = predecessor name, original* = proven origin, never inputNode.
fn clone_passthrough(f: &Value, pred: &NodeDesc) -> Value {
    let mut m = f.as_object().cloned().unwrap_or_default();
    clear_inherited_projection(&mut m, true);
    let name = field_name(f, 0);
    m.insert("name".into(), Value::String(name.clone()));
    m.insert("inputField".into(), Value::String(name));
    if let Some((on, of)) = field_origin(f, pred, None) {
        m.insert("originalNode".into(), Value::String(on));
        m.insert("originalField".into(), Value::String(of));
    }
    Value::Object(m)
}

/// Resolve explicit `fields` declarations against predecessor field sets.
/// `strict` reports notfound/ambiguous; lenient reshaping nodes fall back to
/// the declaration minus original*. `emit_input_node` controls whether a
/// resolved input alias is written (Join/Union yes; Output/Distinct no).
fn resolve_declared_fields(
    sn: &Value,
    d: &NodeDesc,
    preds: &[&NodeDesc],
    fields_of: &[&Vec<Value>],
    strict: bool,
    emit_input_node: bool,
) -> Result<Vec<Value>, Diag> {
    let declared = sn
        .get("fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let lookup = ProjectionLookup::new(preds, fields_of);
    let mut out = Vec::with_capacity(declared.len());
    for (fi, df) in declared.iter().enumerate() {
        if has_exp(df) {
            out.push(emit_computed(df));
            continue;
        }
        let want = field_match_name(df);
        let want_node = field_str(df, "inputNode");
        let want_key = want.to_uppercase();
        let want_node_key = want_node.map(|s| s.to_uppercase());
        let mut matches: Vec<(usize, &NodeDesc, &Value)> = Vec::new();
        for &pi in lookup.candidates(want_node_key.as_deref()) {
            if let Some(field) = lookup.field_maps[pi].get(&want_key) {
                matches.push((pi, preds[pi], field.first));
            }
        }
        match matches.len() {
            0 => {
                if strict {
                    return Err(Diag::spec(
                        format!("/nodes/{}/fields/{}", d.idx, fi),
                        "field.notfound",
                        format!("field {:?} does not resolve to any input field", want),
                    ));
                }
                out.push(emit_unresolved(df));
            }
            1 => {
                let (pi, pred, pf) = matches[0];
                let pname = pf
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(want)
                    .to_string();
                let alias = lookup.aliases[pi].as_str();
                let in_node = if emit_input_node { Some(alias) } else { None };
                out.push(merge_declared(
                    df,
                    pf,
                    &pname,
                    in_node,
                    field_origin(pf, pred, Some(alias)),
                    d.ty.as_deref() == Some("Output"),
                ));
            }
            _ => {
                if strict {
                    return Err(Diag::spec(
                        format!("/nodes/{}/fields/{}", d.idx, fi),
                        "field.ambiguous",
                        format!("field {:?} matches multiple input fields", want),
                    ));
                }
                // never guess matches[0] on ambiguity: keep the declaration
                // minus the unproven original* pair (explicit direct refs
                // are preserved)
                out.push(emit_unresolved(df));
            }
        }
    }
    Ok(out)
}

/// Distinct: explicit fields resolve uniquely across inputs (declared
/// inputNode narrows); no inputNode is emitted (single semantic stream).
fn compute_distinct_fields(
    sn: &Value,
    d: &NodeDesc,
    descs: &[NodeDesc],
    key_to_idx: &HashMap<String, usize>,
) -> (Option<ComputedNode>, Option<Diag>) {
    let mut preds = Vec::new();
    let mut fields_of = Vec::new();
    for pos in 0..d.inputs.len() {
        let Some(pred) = input_desc(d, descs, key_to_idx, pos) else {
            continue;
        };
        let Some(pf) = &pred.out_fields else {
            return (
                None,
                Some(Diag::spec(
                    format!("/nodes/{}/fields", d.idx),
                    "field.required",
                    "predecessor fields not computed",
                )),
            );
        };
        preds.push(pred);
        fields_of.push(pf);
    }
    if preds.is_empty() {
        return (
            None,
            Some(Diag::spec(
                format!("/nodes/{}/inputs", d.idx),
                "err.dataflow.node.input",
                "Distinct requires at least 1 input",
            )),
        );
    }
    match resolve_declared_fields(sn, d, &preds, &fields_of, true, false) {
        Ok(fields) => (
            Some(ComputedNode {
                fields,
                step_hints: Vec::new(),
            }),
            None,
        ),
        Err(e) => (None, Some(e)),
    }
}

/// Join outputs project columns from independent inputs; identical source
/// dbfields collide as SQL output aliases even when the display names differ.
/// The editor disambiguates by appending 1/2/... while preserving the first
/// occurrence. Comparison is case-insensitive because unquoted SQL identifiers
/// fold case.
fn dedupe_join_dbfields(fields: &mut [Value]) {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for f in fields {
        let Some(m) = f.as_object_mut() else {
            continue;
        };
        let Some(db) = m
            .get("dbfield")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
        else {
            continue;
        };
        let key = db.to_uppercase();
        let nth = seen.get(&key).copied().unwrap_or(0);
        if nth == 0 {
            seen.insert(key, 1);
            continue;
        }
        let mut suffix = nth;
        let mut candidate = format!("{}{}", db, suffix);
        while seen.contains_key(&candidate.to_uppercase()) {
            suffix += 1;
            candidate = format!("{}{}", db, suffix);
        }
        seen.insert(candidate.to_uppercase(), 1);
        seen.insert(key, suffix + 1);
        m.insert("dbfield".into(), Value::String(candidate));
    }
}

/// Join: every declared field must resolve to exactly one predecessor
/// field; `inputNode` (an input alias) disambiguates shared names.
fn compute_join_fields(
    sn: &Value,
    d: &NodeDesc,
    descs: &[NodeDesc],
    key_to_idx: &HashMap<String, usize>,
) -> (Option<ComputedNode>, Option<Diag>) {
    let mut preds = Vec::new();
    let mut fields_of = Vec::new();
    for pos in 0..d.inputs.len() {
        let Some(pred) = input_desc(d, descs, key_to_idx, pos) else {
            continue;
        };
        let Some(pf) = &pred.out_fields else {
            return (
                None,
                Some(Diag::spec(
                    format!("/nodes/{}/fields", d.idx),
                    "field.required",
                    "predecessor fields not computed",
                )),
            );
        };
        preds.push(pred);
        fields_of.push(pf);
    }
    match resolve_declared_fields(sn, d, &preds, &fields_of, true, true) {
        Ok(mut fields) => {
            dedupe_join_dbfields(&mut fields);
            (
                Some(ComputedNode {
                    fields,
                    step_hints: Vec::new(),
                }),
                None,
            )
        }
        Err(e) => (None, Some(e)),
    }
}

struct UnionMapRow {
    key_pos: usize,
    key_alias_key: String,
    key_field: String,
    key_field_key: String,
    values: Vec<Option<String>>,
}

#[derive(Default)]
struct UnionFallbackIndex {
    by_value: HashMap<String, Vec<usize>>,
    by_value_and_alias: HashMap<String, HashMap<String, Vec<usize>>>,
}

impl UnionFallbackIndex {
    fn new(rows: &[UnionMapRow], alias_keys: &[String]) -> Self {
        let mut index = Self::default();
        for (row_idx, row) in rows.iter().enumerate() {
            for (col, (value, alias_key)) in row.values.iter().zip(alias_keys).enumerate() {
                if col == row.key_pos {
                    continue;
                }
                let Some(value) = value.as_ref().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let key = value.to_uppercase();
                let any = index.by_value.entry(key.clone()).or_default();
                let qualified = index
                    .by_value_and_alias
                    .entry(key)
                    .or_default()
                    .entry(alias_key.clone())
                    .or_default();
                // Multiple matching columns in a single row give one candidate.
                for candidates in [any, qualified] {
                    if candidates.last() != Some(&row_idx) {
                        candidates.push(row_idx);
                    }
                }
            }
        }
        index
    }

    fn matching_rows(&self, value_key: &str, alias_key: Option<&str>) -> &[usize] {
        let candidates = match alias_key {
            Some(alias) => self
                .by_value_and_alias
                .get(value_key)
                .and_then(|m| m.get(alias)),
            None => self.by_value.get(value_key),
        };
        candidates.map(Vec::as_slice).unwrap_or_default()
    }
}

/// Union: declared fields resolve through `unionMapArray` rows exactly like
/// `DwDataFlowNodeContributor_union#sortFields` — the map key is the first
/// non-empty `values[i]` paired with input i's alias; the emitted
/// inputNode/inputField are always that canonical pair. Without a map the
/// legacy per-input name lookup applies (inputField = declared name).
fn compute_union_fields(
    sn: &Value,
    d: &NodeDesc,
    descs: &[NodeDesc],
    key_to_idx: &HashMap<String, usize>,
) -> (Option<ComputedNode>, Option<Diag>) {
    let mut preds = Vec::new();
    let mut fields_of = Vec::new();
    for pos in 0..d.inputs.len() {
        let Some(pred) = input_desc(d, descs, key_to_idx, pos) else {
            continue;
        };
        let Some(pf) = &pred.out_fields else {
            return (
                None,
                Some(Diag::spec(
                    format!("/nodes/{}/fields", d.idx),
                    "field.required",
                    "predecessor fields not computed",
                )),
            );
        };
        preds.push(pred);
        fields_of.push(pf);
    }
    if preds.is_empty() {
        return (
            None,
            Some(Diag::spec(
                format!("/nodes/{}/inputs", d.idx),
                "err.dataflow.node.input",
                "Union requires at least 1 input",
            )),
        );
    }
    let lookup = ProjectionLookup::new(&preds, &fields_of);
    let map = sn
        .get("config")
        .and_then(|c| c.get("unionMapArray"))
        .and_then(Value::as_array);

    // canonical map keys: (input position of first non-empty value, alias,
    // field name) per visible row; duplicate keys are an error
    let mut rows: Vec<UnionMapRow> = Vec::new();
    let mut key_seen: HashSet<(String, String)> = HashSet::new();
    if let Some(arr) = map {
        for (ri, item) in arr.iter().enumerate() {
            if !union_row_is_visible(item) {
                continue;
            }
            let Some(vals) = item.get("values").and_then(Value::as_array) else {
                continue; // shape already diagnosed by validate_closed_config
            };
            let mut first: Option<(usize, String)> = None;
            let mut values: Vec<Option<String>> = Vec::with_capacity(vals.len());
            for (vi, v) in vals.iter().enumerate() {
                let s = v.as_str().map(str::to_string);
                values.push(s.clone());
                if first.is_none() {
                    if let Some(sv) = s.as_ref().filter(|x| !x.is_empty()) {
                        first = Some((vi, sv.clone()));
                    }
                }
            }
            let Some((kpos, kfield)) = first else {
                continue; // all empty: Java produces no map key
            };
            if kpos >= preds.len() {
                continue; // projection widths are checked before field computation
            }
            let key_alias_key = lookup.aliases[kpos].to_uppercase();
            let key_field_key = kfield.to_uppercase();
            if !key_seen.insert((key_alias_key.clone(), key_field_key.clone())) {
                return (
                    None,
                    Some(Diag::spec(
                        format!("/nodes/{}/config/unionMapArray/{}", d.idx, ri),
                        "union.mapkey",
                        "unionMapArray rows produce a duplicate map key",
                    )),
                );
            }
            rows.push(UnionMapRow {
                key_pos: kpos,
                key_alias_key,
                key_field: kfield,
                key_field_key,
                values,
            });
        }
    }

    let mut primary_by_field: HashMap<&str, Vec<usize>> = HashMap::new();
    for (ri, r) in rows.iter().enumerate() {
        primary_by_field
            .entry(r.key_field_key.as_str())
            .or_default()
            .push(ri);
    }
    // Secondary (renamed-value) indexes are built lazily on the first declared
    // field whose canonical key misses: most map rows resolve primarily.
    let mut secondary_index = None;

    let declared = sn
        .get("fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::with_capacity(declared.len());
    // canonical map keys already consumed by a visible noncomputed field —
    // two fields resolving to the same key is an ambiguous runtime
    // projection, never a legitimate duplicate
    let mut used_keys: HashSet<(String, String)> = HashSet::new();
    for (fi, df) in declared.iter().enumerate() {
        // hidden/invalid declared fields are never read at runtime: they
        // bypass map matching entirely and carry no proven origin
        let hidden = df.get("hidden").and_then(Value::as_bool) == Some(true) || skipped_field(df);
        if hidden {
            out.push(emit_unresolved(df));
            continue;
        }
        if has_exp(df) {
            out.push(emit_computed(df));
            continue;
        }
        if rows.is_empty() && map.is_none() {
            // legacy no-map resolution: inputField = declared name, origin
            // looked up in the first input
            let want = field_match_name(df);
            let want_key = want.to_uppercase();
            let origin = lookup.field_maps[0].get(&want_key).and_then(|field| {
                field_origin(field.first, preds[0], Some(lookup.aliases[0].as_str()))
            });
            let mut m = df.as_object().cloned().unwrap_or_default();
            clear_origin_and_input_node(&mut m);
            m.insert("inputField".into(), Value::String(want.to_string()));
            m.insert("inputNode".into(), Value::String(lookup.aliases[0].clone()));
            if let Some((on, of)) = origin {
                m.insert("originalNode".into(), Value::String(on));
                m.insert("originalField".into(), Value::String(of));
            }
            out.push(Value::Object(m));
            continue;
        }
        if rows.is_empty() {
            // map present but produced no keys: only computed/hidden fields
            // may remain; every visible passthrough field is an error
            return (
                None,
                Some(Diag::spec(
                    format!("/nodes/{}/fields/{}", d.idx, fi),
                    "union.mapkey",
                    "no visible unionMapArray row can produce this field",
                )),
            );
        }
        let want_field = field_match_name(df);
        let want_node = field_str(df, "inputNode");
        let want_field_key = want_field.to_uppercase();
        let want_node_key = want_node.map(|s| s.to_uppercase());
        // primary: match the canonical key (field + optional alias)
        let mut primary: Vec<&UnionMapRow> = Vec::new();
        if let Some(indices) = primary_by_field.get(want_field_key.as_str()) {
            for &ri in indices {
                let r = &rows[ri];
                if want_node_key
                    .as_ref()
                    .map(|wn| wn == r.key_alias_key.as_str())
                    .unwrap_or(true)
                {
                    primary.push(r);
                }
            }
        }
        // secondary: the field may be renamed — match any other populated
        // values[j] together with that input's alias
        if primary.is_empty() {
            let index = secondary_index
                .get_or_insert_with(|| UnionFallbackIndex::new(&rows, &lookup.alias_keys));
            primary.extend(
                index
                    .matching_rows(&want_field_key, want_node_key.as_deref())
                    .iter()
                    .map(|&ri| &rows[ri]),
            );
        }
        match primary.len() {
            1 => {
                let r = primary[0];
                let Some(pf) = lookup.field_maps[r.key_pos]
                    .get(&r.key_field_key)
                    .map(|field| field.first)
                else {
                    return (
                        None,
                        Some(Diag::spec(
                            format!("/nodes/{}/fields/{}", d.idx, fi),
                            "union.mapkey",
                            format!(
                                "unionMapArray key {:?} has no field in input {}",
                                r.key_field, r.key_pos
                            ),
                        )),
                    );
                };
                // two visible noncomputed fields resolving to the same
                // canonical map key would read the same runtime column
                if !used_keys.insert((r.key_alias_key.clone(), r.key_field_key.clone())) {
                    return (
                        None,
                        Some(Diag::spec(
                            format!("/nodes/{}/fields/{}", d.idx, fi),
                            "union.mapkey",
                            format!(
                                "field {:?} reuses unionMapArray key {:?} already claimed by another field",
                                want_field, r.key_field
                            ),
                        )),
                    );
                }
                let origin = field_origin(
                    pf,
                    preds[r.key_pos],
                    Some(lookup.aliases[r.key_pos].as_str()),
                );
                let mut field = merge_declared(
                    df,
                    pf,
                    r.key_field.as_str(),
                    Some(lookup.aliases[r.key_pos].as_str()),
                    origin,
                    false,
                );
                if field["dataType"] == "C"
                    && df.get("length").is_none()
                    && df.pointer("/modifiedInfo/length").is_none()
                {
                    let inputs = r.values.iter().enumerate().filter_map(|(pos, value)| {
                        let name = value.as_deref().filter(|name| !name.is_empty())?;
                        Some(lookup.unique_field(pos, name))
                    });
                    if let Some(length) = union_character_length(inputs) {
                        field["length"] = Value::from(length);
                    }
                }
                if field["dataType"] == "N" {
                    let inputs = r.values.iter().enumerate().filter_map(|(pos, value)| {
                        let name = value.as_deref().filter(|s| !s.is_empty())?;
                        Some(lookup.unique_field(pos, name))
                    });
                    if let Some((integral, frac)) = union_decimal_capacity(inputs) {
                        let declared =
                            |k: &str| df.get(k).or_else(|| df["modifiedInfo"].get(k)).is_some();
                        if !declared("decimal") {
                            field["decimal"] = Value::from(frac);
                        }
                        if !declared("length") {
                            let target_scale = field
                                .pointer("/modifiedInfo/decimal")
                                .or_else(|| field.get("decimal"))
                                .and_then(Value::as_u64)
                                .unwrap_or(frac);
                            let Some(precision) = integral.checked_add(target_scale) else {
                                return (
                                    None,
                                    Some(Diag::spec(
                                        format!("/nodes/{}/fields/{}", d.idx, fi),
                                        "union.precision.overflow",
                                        "exact numeric Union precision is unrepresentable",
                                    )),
                                );
                            };
                            field["length"] = Value::from(precision);
                        }
                        // The Union builder starts from the first mapped field and
                        // only maximizes length. Persist *inferred* dimensions as
                        // field-local edits; a saved fields array alone is a cache.
                        for key in ["length", "decimal"] {
                            if !declared(key) {
                                let value = field[key].clone();
                                field["modifiedInfo"][key] = value;
                            }
                        }
                    }
                }
                out.push(field);
            }
            0 => {
                return (
                    None,
                    Some(Diag::spec(
                        format!("/nodes/{}/fields/{}", d.idx, fi),
                        "union.mapkey",
                        format!("no unionMapArray row matches field {:?}", want_field),
                    )),
                );
            }
            _ => {
                return (
                    None,
                    Some(Diag::spec(
                        format!("/nodes/{}/fields/{}", d.idx, fi),
                        "union.mapkey",
                        format!("field {:?} matches multiple unionMapArray rows", want_field),
                    )),
                );
            }
        }
    }
    (
        Some(ComputedNode {
            fields: out,
            step_hints: Vec::new(),
        }),
        None,
    )
}

/// Reshaping nodes (Agg, RowToCol, ColToRow, Snapshot, Update, DbOutput,
/// SlowChanging, GeoFindLocation, Extend): explicit fields only. A unique
/// predecessor match inherits proven passthrough lineage; anything else
/// keeps the declaration minus the unproven original* pair.
fn compute_reshaped_fields(
    sn: &Value,
    d: &NodeDesc,
    descs: &[NodeDesc],
    key_to_idx: &HashMap<String, usize>,
) -> (Option<ComputedNode>, Option<Diag>) {
    let mut preds = Vec::new();
    let mut fields_of = Vec::new();
    for pos in 0..d.inputs.len() {
        if let Some(pred) = input_desc(d, descs, key_to_idx, pos) {
            if let Some(pf) = &pred.out_fields {
                preds.push(pred);
                fields_of.push(pf);
            }
        }
    }
    // reshaping nodes never synthesize inputNode: an invented direct ref
    // would alter the runtime inputFieldExp (e.g. on pivot-born columns)
    match resolve_declared_fields(sn, d, &preds, &fields_of, false, false) {
        Ok(fields) => (
            Some(ComputedNode {
                fields,
                step_hints: Vec::new(),
            }),
            None,
        ),
        Err(e) => (None, Some(e)),
    }
}

fn field_name(f: &Value, idx: usize) -> String {
    f.get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("field{}", idx))
}

/// Sequential Select simulation: evolves the predecessor field set through
/// every step exactly like `QueryImpl` does, tracking wire-shaped field
/// values plus the `originFieldInfo` rename hints the editor writes back.
struct SimResult {
    /// field state after the last applied step — when `opaque_at` is set
    /// this is the proven state BEFORE that step
    fields: Vec<Value>,
    /// per-step originFieldInfo hints (None = no rename hint emitted)
    step_hints: Vec<Option<Value>>,
    /// index of the first step whose shape cannot be modeled
    /// (rawStep/SplitField/Text2Id/unknown); None when all applied
    opaque_at: Option<usize>,
}

/// Apply one provable step's object-level mutation to wire-shaped fields,
/// mirroring the name evolution `evolve_names` already performed on the
/// same step. Rename hints capture the CURRENT name/dataType before any
/// Refactor mutation (the editor dereferences originFieldInfo.name).
/// `explicit_fields` marks whether the Select declares `fields` — a
/// type-converting Refactor is only derivable then.
fn apply_step_mutation(
    fields: &mut Vec<Value>,
    s: &Value,
    si: usize,
    d_idx: usize,
    step_hints: &mut [Option<Value>],
    explicit_fields: bool,
) -> Result<(), Diag> {
    let ty = s.get("type").and_then(Value::as_str).unwrap_or("");
    let operands: Vec<String> = s
        .get("fields")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    match ty {
        "RemoveField" => {
            fields.retain(|f| {
                let n = f.get("name").and_then(Value::as_str).unwrap_or("");
                !operands.iter().any(|o| field_eq(o, n))
            });
        }
        "Refactor" => {
            let refactor = s.get("refactor").and_then(Value::as_object);
            let type_keys = ["dataType", "length", "decimal", "aggType", "dateFormat"];
            let has_type_conv = refactor
                .map(|o| o.keys().any(|k| type_keys.contains(&k.as_str())))
                .unwrap_or(false);
            if has_type_conv && !explicit_fields {
                return Err(Diag::spec(
                    format!("/nodes/{}/fields", d_idx),
                    "field.required",
                    "Refactor type conversion cannot infer length/decimal; provide explicit fields",
                ));
            }
            let sel = operands.first().cloned().unwrap_or_default();
            let Some(f) = fields.iter_mut().find(|f| {
                f.get("name")
                    .and_then(Value::as_str)
                    .map(|n| field_eq(n, &sel))
                    .unwrap_or(false)
            }) else {
                return Ok(());
            };
            let Some(m) = f.as_object_mut() else {
                return Ok(());
            };
            let rename = s
                .pointer("/refactor/rename")
                .and_then(Value::as_str)
                .filter(|r| !r.is_empty())
                .map(str::to_string);
            if rename.is_some() {
                // editor metadata: capture the pre-rename identity
                let prior_dt = m
                    .get("dataType")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                step_hints[si] = Some(serde_json::json!({
                    "name": m.get("name").and_then(Value::as_str).unwrap_or(""),
                    "dataType": prior_dt,
                }));
            }
            if has_type_conv {
                if let Some(ro) = refactor {
                    for (k, v) in ro {
                        if k != "rename" {
                            m.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            if let Some(rn) = rename {
                m.insert("name".into(), Value::String(rn));
            }
        }
        "AddField" => {
            let af = s.get("addField").cloned().unwrap_or(Value::Null);
            let name = af.get("name").and_then(Value::as_str).unwrap_or("");
            let dt = af.get("dataType").and_then(Value::as_str).unwrap_or("");
            let has_role = af
                .get("isDimension")
                .map(Value::is_boolean)
                .unwrap_or(false);
            if name.is_empty() || dt.is_empty() || !has_role || !has_exp(&af) {
                return Err(Diag::spec(
                    format!("/nodes/{}/steps/{}/addField", d_idx, si),
                    "field.required",
                    "AddField requires declared name, dataType, isDimension role and exp for derivation",
                ));
            }
            // the added field is born by computation: no direct lineage
            let mut m = af.as_object().cloned().unwrap_or_default();
            clear_field_lineage(&mut m);
            fields.push(Value::Object(m));
        }
        "TransformToCalculatedField" => {
            // The step edits an existing field in place. Keep the simulator's
            // direct input metadata for that field and drop its root origin.
            // The available fixtures do not establish the platform's
            // direct-reference key contract for this step.
            let tfi = s.get("transformFieldInfo").cloned().unwrap_or(Value::Null);
            let exp = tfi
                .get("exp")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if exp.is_empty() {
                return Err(Diag::spec(
                    format!("/nodes/{}/steps/{}/transformFieldInfo", d_idx, si),
                    "field.required",
                    "TransformToCalculatedField requires transformFieldInfo.exp for derivation",
                ));
            }
            let dt = tfi
                .get("dataType")
                .and_then(Value::as_str)
                .map(str::to_string);
            for f in fields.iter_mut() {
                let hit = f
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|n| operands.iter().any(|o| field_eq(o, n)))
                    .unwrap_or(false);
                if !hit {
                    continue;
                }
                if let Some(m) = f.as_object_mut() {
                    m.insert("exp".into(), Value::String(exp.clone()));
                    clear_field_origin(m);
                    if let Some(dtv) = &dt {
                        m.insert("dataType".into(), Value::String(dtv.clone()));
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Run the Select step simulation over wire-shaped fields. Hard errors
/// (name collisions, invalid required payloads) are `Err`; an unmodelable
/// step stops simulation and is reported via `SimResult::opaque_at`.
fn simulate_select(
    sn: &Value,
    d: &NodeDesc,
    pred: &NodeDesc,
    pred_fields: &[Value],
    explicit_fields: bool,
) -> Result<SimResult, Diag> {
    let mut work: Vec<Value> = pred_fields
        .iter()
        .map(|f| clone_passthrough(f, pred))
        .collect();
    let empty_steps: &[Value] = &[];
    let steps: &[Value] = sn
        .get("steps")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(empty_steps);
    let mut step_hints: Vec<Option<Value>> = vec![None; steps.len()];
    if steps.is_empty() {
        // no evolution to prove: skip the name-list mirror entirely
        return Ok(SimResult {
            fields: work,
            step_hints,
            opaque_at: None,
        });
    }
    // names mirror `work` across the whole simulation: `evolve_names` and
    // `apply_step_mutation` apply the same name effects to the same step, so
    // one carried list replaces the previous per-step rebuild from `work`.
    let mut names: Vec<String> = work
        .iter()
        .enumerate()
        .map(|(i, f)| field_name(f, i))
        .collect();
    let mut opaque_at = None;
    for (si, s) in steps.iter().enumerate() {
        // names evolve first: collision detection + authoritative name set
        match evolve_names(&mut names, s) {
            Ok(true) => {}
            Ok(false) => {
                opaque_at = Some(si);
                break;
            }
            Err(tag) => {
                return Err(Diag::spec(
                    format!("/nodes/{}/steps/{}/{}", d.idx, si, tag),
                    "field.duplicate",
                    format!(
                        "step at /nodes/{}/steps/{} creates a duplicate field name",
                        d.idx, si
                    ),
                ));
            }
        }
        apply_step_mutation(&mut work, s, si, d.idx, &mut step_hints, explicit_fields)?;
    }
    Ok(SimResult {
        fields: work,
        step_hints,
        opaque_at,
    })
}

/// Backwards suffix pass over the steps AFTER the last opaque step (or ALL
/// steps when the predecessor shape is unknown). `fields` are the FINAL
/// declarations (emit_computed/emit_unresolved applied): their length and
/// order never change. Walking the suffix in reverse recovers the
/// step-time metadata that is still provable — a Transform's exp/dataType,
/// an AddField's birth exp — and rejects declarations the suffix provably
/// contradicts. Nothing is manufactured: no lineage is synthesized through
/// the opaque step and no rename hint is guessed (the pre-rename
/// dataType is unknowable at this point).
fn apply_escape_steps(
    d: &NodeDesc,
    steps: &[Value],
    fields: &mut [Value],
    start: usize,
) -> Result<(), Diag> {
    let mismatch =
        |msg: String| Diag::spec(format!("/nodes/{}/fields", d.idx), "field.mismatch", msg);
    // slot.name = the name the field carried at the current reverse
    // frontier; alive=false once a reverse AddField consumed its birth
    let mut slots: Vec<(String, bool)> = fields
        .iter()
        .map(|f| {
            (
                f.get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_uppercase(),
                true,
            )
        })
        .collect();
    let mut killed: HashSet<String> = HashSet::new();
    let mut exp_bound: HashSet<usize> = HashSet::new();
    let mut born: HashMap<usize, Value> = HashMap::new();
    let mut transformed: HashMap<usize, Value> = HashMap::new();
    for si in (start..steps.len()).rev() {
        let s = &steps[si];
        let ty = s.get("type").and_then(Value::as_str).unwrap_or("");
        if s.get("rawStep").is_some() || matches!(ty, "SplitField" | "Text2Id") {
            break;
        }
        let operands: Vec<String> = s
            .get("fields")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        match ty {
            "RemoveField" => {
                for o in &operands {
                    let uo = o.to_uppercase();
                    // a declared field this step removes is a
                    // contradiction (re-births were consumed by the
                    // reverse AddField already)
                    if slots.iter().any(|(n, a)| *a && *n == uo) {
                        return Err(mismatch(format!(
                            "field {:?} is removed by step {} but still declared",
                            o, si
                        )));
                    }
                    killed.insert(uo);
                }
            }
            "Refactor" => {
                // only rename changes names; type conversions carry no
                // recoverable prior metadata
                if let Some(rn) = s
                    .pointer("/refactor/rename")
                    .and_then(Value::as_str)
                    .filter(|r| !r.is_empty())
                {
                    let urn = rn.to_uppercase();
                    if let Some(pos) = slots.iter().position(|(n, a)| *a && *n == urn) {
                        if let Some(sel) = operands.first() {
                            slots[pos].0 = sel.to_uppercase();
                        }
                    } else if killed.contains(&urn) {
                        // renamed then killed later: the pre-rename name
                        // is dead at this frontier too
                        if let Some(sel) = operands.first() {
                            killed.insert(sel.to_uppercase());
                        }
                    }
                }
            }
            "TransformToCalculatedField" => {
                let tfi = s.get("transformFieldInfo").cloned().unwrap_or(Value::Null);
                for o in &operands {
                    let uo = o.to_uppercase();
                    if let Some(idx) = slots.iter().position(|(n, a)| *a && *n == uo) {
                        // reverse order => first hit per field is the
                        // LATEST transform; earlier ones must not override
                        if !exp_bound.contains(&idx) {
                            transformed.insert(idx, tfi.clone());
                            exp_bound.insert(idx);
                        }
                    }
                }
            }
            "AddField" => {
                let af = s.get("addField").cloned().unwrap_or(Value::Null);
                let na = af
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_uppercase();
                if let Some(idx) = slots.iter().position(|(n, a)| *a && *n == na) {
                    // birth of a surviving declared field: bind the
                    // addField payload, consume the slot
                    born.insert(idx, af.clone());
                    slots[idx].1 = false;
                    exp_bound.insert(idx);
                } else if !killed.contains(&na) {
                    return Err(mismatch(format!(
                        "step {} adds field {:?} which the explicit fields omit",
                        si, na
                    )));
                }
                // na in killed: born then removed later — allowed
            }
            _ => {}
        }
    }
    for (idx, f) in fields.iter_mut().enumerate() {
        let Some(m) = f.as_object_mut() else {
            continue;
        };
        let added_field = born.get(&idx);
        if added_field.is_some() {
            clear_field_lineage(m);
        } else {
            clear_origin_and_input_node(m);
        }
        if let Some(tfi) = transformed.get(&idx) {
            if let Some(e) = tfi.get("exp").and_then(Value::as_str) {
                m.insert("exp".into(), Value::String(e.to_string()));
            }
            if let Some(dt) = tfi.get("dataType").and_then(Value::as_str) {
                m.insert("dataType".into(), Value::String(dt.to_string()));
            }
        }
        if let Some(af) = added_field {
            if !transformed.contains_key(&idx) {
                if let Some(e) = af.get("exp").and_then(Value::as_str) {
                    m.insert("exp".into(), Value::String(e.to_string()));
                }
            }
        }
    }
    Ok(())
}

/// Multiset equality of field names under the platform's Unicode-aware
/// `field_eq` folding (order-insensitive).
fn name_multiset_eq(a: &[String], b: &[String]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    // Counts, not a set: folded-name multiplicity must match exactly. With
    // equal lengths, matching every `a` entry consumes all `b` counts.
    let mut counts: HashMap<String, usize> = HashMap::with_capacity(b.len());
    for y in b {
        *counts.entry(y.to_uppercase()).or_insert(0) += 1;
    }
    for x in a {
        let key = x.to_uppercase();
        let Some(count) = counts.get_mut(&key) else {
            return false;
        };
        if *count == 0 {
            return false;
        }
        *count -= 1;
    }
    true
}

/// Select field computation: the sequential simulation provides lineage,
/// expressions and rename hints. A provable result is checked against the
/// declared name multiset directly; explicit `fields` keep their order and
/// presentation while simulated input/exp/origin is enforced by name. An
/// unmodelable step falls back to the declarations (minus unproven
/// original*) with whatever later steps remain provable on those names.
fn compute_select_fields(
    sn: &Value,
    d: &NodeDesc,
    descs: &[NodeDesc],
    key_to_idx: &HashMap<String, usize>,
) -> (Option<ComputedNode>, Option<Diag>) {
    if d.inputs.is_empty() {
        return (
            None,
            Some(Diag::spec(
                format!("/nodes/{}/inputs", d.idx),
                "err.dataflow.node.input",
                "Select requires 1 input",
            )),
        );
    }
    let Some(pred) = input_desc(d, descs, key_to_idx, 0) else {
        return (
            None,
            Some(Diag::spec(
                format!("/nodes/{}/inputs/{}", d.idx, 0),
                "graph.danglingInput",
                "unknown input key",
            )),
        );
    };
    let declared = sn.get("fields").and_then(Value::as_array);
    let Some(pred_fields) = &pred.out_fields else {
        // unknown predecessor shape (rawNode without fields): the explicit
        // declarations ARE the contract — recover provable step metadata by
        // walking every step backwards; absent declarations stay an error
        let Some(decl) = declared else {
            return (
                None,
                Some(Diag::spec(
                    format!("/nodes/{}/fields", d.idx),
                    "field.required",
                    "predecessor fields not computed",
                )),
            );
        };
        let steps: &[Value] = sn
            .get("steps")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut fields: Vec<Value> = decl
            .iter()
            .map(|df| {
                if has_exp(df) {
                    emit_computed(df)
                } else {
                    emit_unresolved(df)
                }
            })
            .collect();
        if let Err(e) = apply_escape_steps(d, steps, &mut fields, 0) {
            return (None, Some(e));
        }
        return (
            Some(ComputedNode {
                fields,
                step_hints: vec![None; steps.len()],
            }),
            None,
        );
    };
    let res = match simulate_select(sn, d, pred, pred_fields, declared.is_some()) {
        Ok(r) => r,
        Err(e) => return (None, Some(e)),
    };
    match declared {
        Some(decl) => {
            if let Some(oi) = res.opaque_at {
                // unmodelable step: declarations are the escape path —
                // emit them minus unproven lineage (computed fields also
                // shed inputNode), keep the hints proven before the opaque
                // step, then recover provable suffix metadata by walking
                // the later steps backwards
                let mut fields: Vec<Value> = decl
                    .iter()
                    .map(|df| {
                        if has_exp(df) {
                            emit_computed(df)
                        } else {
                            emit_unresolved(df)
                        }
                    })
                    .collect();
                let hints = res.step_hints;
                let steps: &[Value] = sn
                    .get("steps")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if let Err(e) = apply_escape_steps(d, steps, &mut fields, oi + 1) {
                    return (None, Some(e));
                }
                return (
                    Some(ComputedNode {
                        fields,
                        step_hints: hints,
                    }),
                    None,
                );
            }
            // provable: declared names must equal the simulated multiset —
            // a mismatch is a spec error, never an unresolved declaration
            let decl_names: Vec<String> = decl.iter().map(|f| field_name(f, 0)).collect();
            let sim_names: Vec<String> = res
                .fields
                .iter()
                .enumerate()
                .map(|(i, f)| field_name(f, i))
                .collect();
            if !name_multiset_eq(&decl_names, &sim_names) {
                return (
                    None,
                    Some(Diag::spec(
                        format!("/nodes/{}/fields", d.idx),
                        "field.mismatch",
                        format!(
                            "explicit fields {:?} do not match derivable output {:?}",
                            decl_names, sim_names
                        ),
                    )),
                );
            }
            // First folded-name index preserves the previous linear scan's
            // first match; declared order still determines output order.
            let mut sim_by_name: HashMap<String, usize> = HashMap::with_capacity(res.fields.len());
            for (si, sf) in res.fields.iter().enumerate() {
                if let Some(name) = sf.get("name").and_then(Value::as_str) {
                    sim_by_name.entry(name.to_uppercase()).or_insert(si);
                }
            }
            // project each declaration onto its simulated field: declared
            // order + presentation keys, simulated
            // inputField/exp/original* enforced by name
            let mut out = Vec::with_capacity(decl.len());
            for df in decl {
                let dn = df.get("name").and_then(Value::as_str).unwrap_or("");
                if let Some(&si) = sim_by_name.get(&dn.to_uppercase()) {
                    let sf = &res.fields[si];
                    let mut m = sf.as_object().cloned().unwrap_or_default();
                    overlay_declared_metadata(&mut m, df);
                    m.insert(
                        "name".into(),
                        df.get("name").cloned().unwrap_or(Value::Null),
                    );
                    out.push(Value::Object(m));
                } else {
                    out.push(emit_unresolved(df));
                }
            }
            (
                Some(ComputedNode {
                    fields: out,
                    step_hints: res.step_hints,
                }),
                None,
            )
        }
        None => {
            if let Some(si) = res.opaque_at {
                let steps: &[Value] = sn
                    .get("steps")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let ty = steps
                    .get(si)
                    .and_then(|s| s.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("rawStep");
                return (
                    None,
                    Some(Diag::spec(
                        format!("/nodes/{}/fields", d.idx),
                        "field.required",
                        format!(
                            "step {} at /nodes/{}/steps/{} changes fields unpredictably; provide explicit fields",
                            ty, d.idx, si
                        ),
                    )),
                );
            }
            (
                Some(ComputedNode {
                    fields: res.fields,
                    step_hints: res.step_hints,
                }),
                None,
            )
        }
    }
}

/// DwDataFlowContext#getFileTempFields (206-229) builds the temp-field map
/// ONLY from fields with a nonblank `inputField`; unmatched input columns
/// get setExtractable(false). For a typed FileInput, a spec field that omits
/// `inputField` and has no `exp` refers to the physical column of the same
/// name, so we fill the identity mapping. Explicit inputField aliases and
/// exp-bearing fields are preserved.
fn fill_fileinput_identity(fields: &mut [Value]) {
    for f in fields.iter_mut() {
        let Some(m) = f.as_object_mut() else {
            continue;
        };
        if m.contains_key("inputField") || m.contains_key("exp") {
            continue;
        }
        if let Some(nm) = m.get("name").and_then(Value::as_str) {
            m.insert("inputField".into(), Value::String(nm.to_string()));
        }
    }
}

fn emit_typed_node(sn: &Value, d: &mut NodeDesc, input_alias: Option<&str>) -> Result<Value, Diag> {
    let ty = d.ty.as_deref().unwrap_or("");
    let mut body = Map::new();
    body.insert("type".into(), Value::String(ty.to_string()));
    body.insert("id".into(), Value::String(d.wire_key.clone()));
    let alias = d.alias.clone().unwrap_or_else(|| d.key.clone());
    body.insert("alias".into(), Value::String(alias));
    if !d.inputs.is_empty() {
        // resolve keys -> wire keys
        let mut ids = Vec::new();
        // need descs lookup — handled by caller via emit pass; we stored wire keys
        // in d.inputs_wire during build (see below)
        for wk in &d.inputs_wire {
            ids.push(Value::String(wk.clone()));
        }
        body.insert("inputNodes".into(), Value::Array(ids));
    }
    // fields partition: fields:[] is retained for known-empty outputs, but
    // empty dimensions/measures lists are omitted entirely. The computed
    // fields are moved into the wire body; partitions still need owned copies.
    let mut fileinput_original_fields = None;
    if let Some(fields) = d.out_fields.take() {
        let (dims, meas) = partition_fields(&fields);
        if sn.get("originalFields").is_none() && ty == "FileInput" {
            fileinput_original_fields = Some(fields.clone());
        }
        body.insert("fields".into(), Value::Array(fields));
        if !dims.is_empty() {
            body.insert("dimensions".into(), Value::Array(dims));
        }
        if !meas.is_empty() {
            body.insert("measures".into(), Value::Array(meas));
        }
    }
    if let Some(of) = sn.get("originalFields") {
        body.insert("originalFields".into(), of.clone());
    } else if let Some(fields) = fileinput_original_fields {
        // source nodes copy source fields into originalFields by default
        body.insert("originalFields".into(), Value::Array(fields));
    }
    if ty == "Select" {
        // steps: typed verbatim / rawStep verbatim; empty lists omitted.
        // Refactor rename hints (originFieldInfo) are regenerated from the
        // sequential simulation — never trusted from the spec.
        if let Some(steps) = sn.get("steps").and_then(Value::as_array) {
            if !steps.is_empty() {
                let mut out_steps = Vec::new();
                for (si, s) in steps.iter().enumerate() {
                    if let Some(rs) = s.get("rawStep") {
                        out_steps.push(rs.clone());
                    } else {
                        let mut step = s.clone();
                        // AddField's fields operand is the platform's own
                        // selection: a missing operand is synthesized as
                        // [addField.name]; an explicit operand — even a
                        // differing singleton — is preserved verbatim.
                        if s.get("type").and_then(Value::as_str) == Some("AddField")
                            && !s
                                .as_object()
                                .map(|o| o.contains_key("fields"))
                                .unwrap_or(false)
                        {
                            if let Some(nm) = s.pointer("/addField/name").and_then(Value::as_str) {
                                if !nm.is_empty() {
                                    if let Some(m) = step.as_object_mut() {
                                        m.insert(
                                            "fields".into(),
                                            Value::Array(vec![Value::String(nm.to_string())]),
                                        );
                                    }
                                }
                            }
                        }
                        if s.get("rawStep").is_none() {
                            if let Some(hint) = d.step_hints.get(si).and_then(|h| h.as_ref()) {
                                if let Some(m) = step.as_object_mut() {
                                    m.insert("originFieldInfo".into(), hint.clone());
                                }
                            }
                        }
                        out_steps.push(step);
                    }
                }
                body.insert("steps".into(), Value::Array(out_steps));
            }
        }
        // stepCount is only meaningful when it exceeds the real step count
        let len = sn
            .get("steps")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0) as u64;
        let cfg_sc = sn
            .pointer("/config/stepCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if cfg_sc > len {
            body.insert("stepCount".into(), Value::from(cfg_sc));
        }
    }
    // config verbatim
    if let Some(cfg) = sn.get("config").and_then(Value::as_object) {
        for (k, v) in cfg {
            // stepCount already handled for Select; emit others verbatim
            if ty == "Select" && k == "stepCount" {
                continue;
            }
            if ty == "Join" && k == "joinConditions" {
                body.insert(k.clone(), canonicalize_join_conditions(v));
            } else {
                body.insert(k.clone(), v.clone());
            }
        }
    }
    // raw merge (collisions validated)
    if let Some(raw) = sn.get("raw").and_then(Value::as_object) {
        for (k, v) in raw {
            body.insert(k.clone(), v.clone());
        }
    }
    apply_wire_hints(sn, &mut body, input_alias);
    Ok(Value::Object(body))
}

/// Apply serialization choices only after the complete semantic fields have
/// been computed. Guard values can suppress unchanged derived metadata;
/// neither field arrays nor lineage values can be overwritten by a hint.
fn apply_wire_hints(spec: &Value, body: &mut Map<String, Value>, input_alias: Option<&str>) {
    let Some(hints) = spec.get("wire").and_then(Value::as_object) else {
        return;
    };
    if let Some(arrays) = hints.get("fieldOmissions").and_then(Value::as_object) {
        for (array, omissions) in arrays {
            let Some(fields) = body.get_mut(array).and_then(Value::as_array_mut) else {
                continue;
            };
            for field in fields {
                let Some(name) = field.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let Some(keys) = omissions.get(name).and_then(Value::as_object) else {
                    continue;
                };
                if let Some(f) = field.as_object_mut() {
                    // A changed derivation invalidates the saving-style
                    // omission, so edited metadata is never silently lost.
                    for (key, guard) in keys {
                        if f.get(key) == Some(guard) {
                            f.remove(key);
                        }
                    }
                }
            }
        }
    }
    if let (Some(alias), Some(arrays)) = (
        input_alias,
        hints.get("fieldInputNodes").and_then(Value::as_object),
    ) {
        for (array, names) in arrays {
            let Some(names) = names.as_array() else {
                continue;
            };
            let Some(fields) = body.get_mut(array).and_then(Value::as_array_mut) else {
                continue;
            };
            for field in fields {
                let selected = field.get("name").is_some_and(|n| names.contains(n));
                if selected
                    && field
                        .get("inputField")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                    && !has_exp(field)
                {
                    field
                        .as_object_mut()
                        .unwrap()
                        .insert("inputNode".into(), Value::from(alias));
                }
            }
        }
    }
    for key in ["fields", "dimensions", "measures", "steps", "inputNodes"] {
        match hints.get(key).and_then(Value::as_str) {
            Some("omit") => {
                body.remove(key);
            }
            Some("present") => {
                body.entry(key).or_insert_with(|| Value::Array(Vec::new()));
            }
            _ => {}
        }
    }
    if hints.get("stepCount").and_then(Value::as_str) == Some("present") {
        let count = body
            .get("steps")
            .and_then(Value::as_array)
            .map_or(0, Vec::len) as u64;
        let requested = spec
            .pointer("/config/stepCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        body.insert("stepCount".into(), Value::from(count.max(requested)));
    }
    if hints.get("stepOrigins").and_then(Value::as_str) == Some("omit") {
        if let (Some(declared), Some(emitted)) = (
            spec.get("steps").and_then(Value::as_array),
            body.get_mut("steps").and_then(Value::as_array_mut),
        ) {
            for (d, e) in declared.iter().zip(emitted) {
                if d.get("type").and_then(Value::as_str) == Some("Refactor") {
                    if let Some(step) = e.as_object_mut() {
                        step.remove("originFieldInfo");
                    }
                }
            }
        }
    }
}

pub(crate) fn partition_fields(fields: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let mut dims = Vec::new();
    let mut meas = Vec::new();
    for f in fields {
        let is_dim = f
            .get("isDimension")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_dim {
            dims.push(f.clone());
        } else {
            meas.push(f.clone());
        }
    }
    (dims, meas)
}

/// The default Output may be typed or a rawNode; its fields drive the
/// top-level dimensions/measures partition. The loader routes by the
/// nodes-map key, so `key == "default"` + `type == "Output"` decides for
/// both forms — a raw body's own `id` is payload, not routing.
fn is_default_output(d: &NodeDesc) -> bool {
    d.wire_key == "default" && d.ty.as_deref() == Some("Output")
}

fn default_output_partition(descs: &[NodeDesc]) -> (Vec<Value>, Vec<Value>, Option<Diag>) {
    for d in descs {
        if is_default_output(d) {
            return match &d.out_fields {
                Some(fields) => {
                    let (dims, meas) = partition_fields(fields);
                    (dims, meas, None)
                }
                None => (
                    vec![],
                    vec![],
                    Some(Diag::spec(
                        if matches!(d.body, NodeBody::Raw(_)) {
                            format!("/nodes/{}/rawNode/fields", d.idx)
                        } else {
                            format!("/nodes/{}/fields", d.idx)
                        },
                        "field.required",
                        "default Output fields are required to build the top-level partition",
                    )),
                ),
            };
        }
    }
    (vec![], vec![], None)
}

/// Extraction needs a physical column name per top field; the wire check
/// flags it on /dimensions//measures — report it here on the spec side,
/// routed to the default Output's fields.
fn extract_dbfield_diags(spec: &Value, descs: &[NodeDesc]) -> Vec<Diag> {
    let mut diags = Vec::new();
    let extract = spec
        .pointer("/properties/extractDataEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !extract {
        return diags;
    }
    if let Some(d) = descs.iter().find(|d| is_default_output(d)) {
        if let Some(fields) = &d.out_fields {
            for (fi, f) in fields.iter().enumerate() {
                if !has_ascii_dbfield(f) {
                    diags.push(Diag::spec(
                        format!("/nodes/{}/fields/{}/dbfield", d.idx, fi),
                        "warn.extract.dbfield",
                        "extractDataEnabled is set but this output field has no ASCII dbfield",
                    ));
                }
            }
        }
    }
    diags
}

fn emit_properties(spec: &Value) -> Result<Value, Diag> {
    let mut m = Map::new();
    if let Some(p) = spec.get("properties").and_then(Value::as_object) {
        // raw first so typed keys win (equal values were validated)
        if let Some(raw) = p.get("raw").and_then(Value::as_object) {
            for (k, v) in raw {
                m.insert(k.clone(), v.clone());
            }
        }
        for (k, _) in TYPED_PROPERTIES {
            if let Some(v) = p.get(*k) {
                m.insert((*k).into(), v.clone());
            }
        }
    }
    let model_type = spec
        .pointer("/properties/modelDataType")
        .and_then(Value::as_str)
        .unwrap_or("DataFlow");
    m.insert("modelDataType".into(), Value::from(model_type));
    Ok(Value::Object(m))
}

fn emit_parameters(parameters: &[Value]) -> Value {
    let mut out = Vec::with_capacity(parameters.len());
    for item in parameters {
        let mut parameter = item
            .as_object()
            .expect("validated parameter is an object")
            .clone();
        if let Some(raw) = parameter.remove("raw") {
            let Value::Object(raw) = raw else {
                unreachable!("validated parameter.raw is an object");
            };
            parameter.extend(raw);
        }
        out.push(Value::Object(parameter));
    }
    Value::Array(out)
}

fn emit_subprocesses(subprocesses: &Map<String, Value>) -> Value {
    let mut out = Map::new();
    for (key, item) in subprocesses {
        let mut subprocess = item
            .as_object()
            .expect("validated subProcesses entry is an object")
            .clone();
        let raw = subprocess.remove("raw");
        // id defaults to map key
        if !subprocess.contains_key("id") {
            subprocess.insert("id".into(), Value::String(key.clone()));
        }
        if let Some(raw) = raw {
            let Value::Object(raw) = raw else {
                unreachable!("validated subProcesses entry raw is an object");
            };
            subprocess.extend(raw);
        }
        out.insert(key.clone(), Value::Object(subprocess));
    }
    Value::Object(out)
}

#[cfg(test)]
mod topology_tests;
