//! Versioned author front end. Only resolve performs I/O.
mod contract;
mod expression;
mod relations;
pub use relations::{resolve_catalog, Catalog};
mod properties;
pub mod schema;
mod steps;
mod unpivot;
pub use expression::{bind_expr, BoundExpr, Expr, OPERATORS};
mod snapshot;
pub use contract::check_contract;
pub use snapshot::{resolve, verify_destination, Snapshot, Source};

use crate::model::{field_eq, ptr_escape, ptr_push, Diag};
use serde_json::{json, Value};
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, Diag>;
fn error(path: &str, rule: &str, message: impl Into<String>) -> Diag {
    Diag::spec(path, format!("author.{rule}"), message)
}
fn string<'a>(v: &'a Value, path: &str) -> Result<&'a str> {
    v.as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| error(path, "string", "expected nonempty string"))
}
fn array<'a>(v: &'a Value, path: &str) -> Result<&'a [Value]> {
    v.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| error(path, "array", "expected array"))
}
fn keys(v: &Value, path: &str, allowed: &[&str]) -> Result<()> {
    let obj = v
        .as_object()
        .ok_or_else(|| error(path, "object", "expected object"))?;
    if let Some(k) = obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(error(&ptr_push(path, k), "unknown", "unsupported property"));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Column {
    pub id: String,
    /// Current author-visible name. The wire name may be disambiguated by a join.
    pub binding: String,
    pub role: Option<String>,
    pub field: Value,
    pub dependencies: Vec<String>,
}
impl Column {
    pub fn name(&self) -> &str {
        self.field["name"].as_str().unwrap()
    }
    fn explain(&self) -> Value {
        json!({"id":self.id,"role":self.role,"binding":self.binding,"field":self.field,"dependencies":self.dependencies})
    }
}
#[derive(Debug, Clone, Default)]
pub struct Scope(pub Vec<Column>);
impl Scope {
    pub fn bind(&self, reference: &Value, path: &str) -> Result<&Column> {
        let (role, name) = if reference.is_object() {
            keys(reference, path, &["role", "name"])?;
            (
                Some(string(&reference["role"], &ptr_push(path, "role"))?),
                string(&reference["name"], &ptr_push(path, "name"))?,
            )
        } else {
            (None, string(reference, path)?)
        };
        let mut matches = self.0.iter().filter(|c| {
            role.is_none_or(|r| c.role.as_deref() == Some(r)) && field_eq(name, &c.binding)
        });
        let found = matches.next().ok_or_else(|| {
            error(
                path,
                "field.missing",
                format!("no visible field {reference}"),
            )
        })?;
        if matches.next().is_some() {
            return Err(error(
                path,
                "field.ambiguous",
                format!("ambiguous field {reference}; qualify its role"),
            ));
        }
        Ok(found)
    }
    fn explain(&self) -> Value {
        json!(self.0.iter().map(Column::explain).collect::<Vec<_>>())
    }
}

pub struct Compiled {
    pub spec: Value,
    pub wire: Value,
    pub explain: Value,
    pub diagnostics: Vec<Diag>,
}

/// Every entry pairs a spec node with the declaration responsible for it.
pub(crate) struct Plan {
    pub nodes: Vec<Value>,
    pub paths: Vec<String>,
    pub head: String,
    pub scope: Scope,
    pub stages: Vec<Value>,
    /// Query positions proven by typed AddField steps since the last reshape.
    /// ModelTable and declarative fields arrays do not certify query order.
    appended: BTreeMap<String, usize>,
}
impl Plan {
    fn push(&mut self, node: Value, path: &str, details: Value) {
        if node["type"] != "Select" {
            self.appended.clear();
        }
        self.head = node["key"].as_str().unwrap().to_owned();
        self.stages.push(json!({"node":self.head,"path":path,"operation":details,"columns":self.scope.explain()}));
        self.nodes.push(node);
        self.paths.push(path.to_owned());
    }
    fn source(source: &Source, role: &str) -> Self {
        let scope = source.scope(role);
        let mut plan = Self {
            nodes: vec![],
            paths: vec![],
            head: String::new(),
            scope,
            stages: vec![],
            appended: BTreeMap::new(),
        };
        plan.push(json!({"key":"s0","type":"ModelTable","alias":"s0","config":{"moduleTablePath":source.reference},"fields":source.fields}),
                  &ptr_push("/sources",role),json!({"op":"from","role":role}));
        plan
    }
}

pub fn compile(doc: &Value, snapshot: &Snapshot) -> Result<Compiled> {
    let catalog = Catalog::inline(doc)?;
    compile_with_catalog(doc, snapshot, &catalog)
}

pub fn compile_with_catalog(
    doc: &Value,
    snapshot: &Snapshot,
    catalog: &Catalog,
) -> Result<Compiled> {
    catalog.verify(doc)?;
    keys(
        doc,
        "",
        &[
            "authorVersion",
            "sources",
            "from",
            "catalog",
            "properties",
            "steps",
            "output",
            "contracts",
        ],
    )?;
    if doc["authorVersion"].as_u64() != Some(1) {
        return Err(error(
            "/authorVersion",
            "version",
            "expected authorVersion 1",
        ));
    }
    snapshot.validate(doc)?;
    let role = string(&doc["from"], "/from")?;
    let source = snapshot
        .sources
        .get(role)
        .ok_or_else(|| error("/from", "role", format!("unknown role {role:?}")))?;
    let mut plan = Plan::source(source, role);
    let mut relationships = relations::Relationships::new(catalog, snapshot, role);
    if let Some(steps) = doc.get("steps") {
        for (i, step) in array(steps, "/steps")?.iter().enumerate() {
            let path = format!("/steps/{i}");
            if step["op"] == "relate" {
                relationships.expand(&mut plan, step, &path)?;
            } else {
                steps::apply(&mut plan, step, &path)?;
            }
        }
    }
    let (mut node, top_hints, bindings) =
        contract::output(&doc["output"], &plan.scope, &plan.head)?;
    contract::prepare_output(&mut plan, &mut node, &bindings);
    let output_index = plan.nodes.len();
    plan.nodes.push(node);
    plan.paths.push("/output".into());
    let properties = doc
        .get("properties")
        .cloned()
        .unwrap_or_else(|| json!({"extractDataEnabled":false}));
    let mut spec = json!({"format":1,"properties":properties,"nodes":plan.nodes});
    if !top_hints.is_null() {
        spec["wire"] = top_hints
    }
    let (wire, mut diagnostics) = crate::generate_with_diagnostics(&spec);
    for d in &mut diagnostics {
        if let Some(rest) = d.path.strip_prefix("/nodes/") {
            let (idx, suffix) = rest.split_once('/').unwrap_or((rest, ""));
            if let Ok(i) = idx.parse::<usize>() {
                if let Some(path) = plan.paths.get(i) {
                    let old = d.path.clone();
                    d.path = if i == output_index {
                        suffix
                            .strip_prefix("fields/")
                            .map(|f| format!("/output/{f}"))
                            .unwrap_or_else(|| path.clone())
                    } else if let Some(cell) = suffix
                        .strip_prefix("steps/")
                        .and_then(|s| s.split('/').next()?.parse::<usize>().ok())
                        .and_then(|idx| {
                            let node_key = &spec["nodes"][i]["key"];
                            plan.stages
                                .iter()
                                .find(|stage| &stage["node"] == node_key)?
                                .pointer("/operation/stepPaths")?
                                .get(idx)?
                                .as_str()
                        })
                    {
                        cell.into()
                    } else if path.starts_with("/steps/")
                        && (suffix.ends_with("/exp") || suffix.ends_with("/filter"))
                    {
                        format!("{path}/expr")
                    } else {
                        path.clone()
                    };
                    d.message = format!("{} (spec {old})", d.message);
                }
            }
        }
    }
    if let Some(d) = diagnostics.iter().find(|d| !d.is_warning()) {
        return Err(d.clone());
    }
    let wire = wire.ok_or_else(|| error("", "backend", "gen produced no model"))?;
    check_contract(&doc["output"], &wire)?;
    let properties = properties::analyze(
        doc,
        &source.scope(role),
        &mut plan.stages,
        &bindings,
        &mut diagnostics,
    )?;
    Ok(Compiled {
        spec,
        wire,
        diagnostics,
        explain: json!({"authorVersion":1,"sources":snapshot.manifest(),"catalog":catalog.manifest(),"stages":plan.stages,"output":bindings,"properties":properties}),
    })
}

#[cfg(test)]
mod expression_properties;
