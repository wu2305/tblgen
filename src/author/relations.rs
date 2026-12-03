//! Explicit, ordered expansion of named relationships. No graph search.
use super::*;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

/// Frozen relationship declarations. File I/O occurs only in resolve_catalog.
#[derive(Clone, Debug)]
pub struct Catalog {
    reference: Option<Value>,
    body: Value,
    declarations: BTreeMap<(String, String), usize>,
}

fn segment<'a>(v: &'a Value, path: &str) -> Result<&'a str> {
    let s = string(v, path)?;
    if s.contains('.') {
        return Err(error(
            path,
            "relation.role",
            "relationship path segments cannot contain '.'",
        ));
    }
    Ok(s)
}

impl Catalog {
    pub(super) fn inline(doc: &Value) -> Result<Self> {
        if doc["catalog"].is_string() {
            return Err(error(
                "/catalog",
                "catalog.resolve",
                "use resolve_catalog and compile_with_catalog for external catalogs",
            ));
        }
        Self::parse(
            doc.get("catalog"),
            doc.get("catalog")
                .cloned()
                .unwrap_or_else(|| json!({"relations":[]})),
        )
    }
    fn parse(reference: Option<&Value>, body: Value) -> Result<Self> {
        keys(&body, "/catalog", &["relations"])?;
        let mut declarations = BTreeMap::new();
        for (i, rel) in array(&body["relations"], "/catalog/relations")?
            .iter()
            .enumerate()
        {
            let path = format!("/catalog/relations/{i}");
            keys(
                rel,
                &path,
                &[
                    "name",
                    "from",
                    "to",
                    "keys",
                    "joinType",
                    "expectedCardinality",
                    "on",
                ],
            )?;
            let name = segment(&rel["name"], &ptr_push(&path, "name"))?;
            let from = string(&rel["from"], &ptr_push(&path, "from"))?;
            string(&rel["to"], &ptr_push(&path, "to"))?;
            if !matches!(rel["joinType"].as_str(), Some("LeftJoin" | "InnerJoin")) {
                return Err(error(
                    &ptr_push(&path, "joinType"),
                    "relation.type",
                    format!("relation {name}: expected LeftJoin or InnerJoin"),
                ));
            }
            if rel.get("expectedCardinality").is_some()
                && !matches!(
                    rel["expectedCardinality"].as_str(),
                    Some("one-to-one" | "many-to-one" | "one-to-many" | "many-to-many")
                )
            {
                return Err(error(
                    &ptr_push(&path, "expectedCardinality"),
                    "relation.cardinality",
                    "unknown declared cardinality",
                ));
            }
            let pairs = array(&rel["keys"], &ptr_push(&path, "keys"))?;
            if pairs.is_empty() {
                return Err(error(
                    &ptr_push(&path, "keys"),
                    "relation.keys",
                    format!("relation {name} needs at least one key pair"),
                ));
            }
            let mut seen = BTreeSet::new();
            for (j, pair) in pairs.iter().enumerate() {
                let p = format!("{path}/keys/{j}");
                keys(pair, &p, &["left", "right"])?;
                let l = string(&pair["left"], &ptr_push(&p, "left"))?;
                let r = string(&pair["right"], &ptr_push(&p, "right"))?;
                if !seen.insert((l.to_uppercase(), r.to_uppercase())) {
                    return Err(error(
                        &p,
                        "relation.keys",
                        format!("duplicate key pair in {name}"),
                    ));
                }
            }
            if declarations.insert((from.into(), name.into()), i).is_some() {
                return Err(error(
                    &path,
                    "relation.ambiguous",
                    format!("duplicate relationship {from}/{name}"),
                ));
            }
        }
        Ok(Self {
            reference: reference.cloned(),
            body,
            declarations,
        })
    }
}

/// External catalog paths are anchored at the author document, independently
/// of the .tbl model path used to resolve upstream resources.
pub fn resolve_catalog(doc: &Value, author_path: &Path) -> Result<Catalog> {
    let Some(reference) = doc["catalog"].as_str() else {
        return Catalog::inline(doc);
    };
    let file = author_path
        .parent()
        .unwrap_or(Path::new("."))
        .join(reference);
    let bytes = std::fs::read(&file).map_err(|e| {
        error(
            "/catalog",
            "catalog.read",
            format!("{}: {e}", file.display()),
        )
    })?;
    let body = serde_json::from_slice(&bytes).map_err(|e| {
        error(
            "/catalog",
            "catalog.json",
            format!("{}: {e}", file.display()),
        )
    })?;
    Catalog::parse(doc.get("catalog"), body).map_err(|mut e| {
        e.message = format!("{reference}: {}", e.message);
        e
    })
}
impl Catalog {
    pub(super) fn verify(&self, doc: &Value) -> Result<()> {
        if self.reference.as_ref() != doc.get("catalog") {
            return Err(error(
                "/catalog",
                "snapshot",
                "catalog declaration differs from snapshot",
            ));
        }
        Ok(())
    }
    pub fn manifest(&self) -> Value {
        json!({"reference":self.reference.as_ref().and_then(Value::as_str),"schemaMd5":crate::new::md5_hex(&serde_json::to_vec(&self.body).unwrap()),"declarations":self.body["relations"]})
    }
}

struct Instance {
    declaration: usize,
    extra_on: Option<Value>,
    joined_at: String,
    bindings: Vec<(String, String)>,
}

pub(super) struct Relationships<'a> {
    catalog: &'a Catalog,
    sources: &'a Snapshot,
    root: &'a str,
    instances: BTreeMap<String, Instance>,
}
impl<'a> Relationships<'a> {
    pub fn new(catalog: &'a Catalog, sources: &'a Snapshot, root: &'a str) -> Self {
        Self {
            catalog,
            sources,
            root,
            instances: BTreeMap::new(),
        }
    }
    pub fn expand(&mut self, plan: &mut Plan, step: &Value, path: &str) -> Result<()> {
        keys(step, path, &["op", "path", "as", "on"])?;
        let pieces = array(&step["path"], &ptr_push(path, "path"))?;
        if pieces.is_empty() {
            return Err(error(
                &ptr_push(path, "path"),
                "relation.path",
                "expected a nonempty relationship path",
            ));
        }
        let mut source_role = self.root;
        let mut parent_role = self.root.to_string();
        let mut prefix = vec![];
        let mut ancestors = BTreeSet::new();
        for (i, piece) in pieces.iter().enumerate() {
            let p = format!("{path}/path/{i}");
            let name = segment(piece, &p)?;
            let last = i + 1 == pieces.len();
            let label = if last && step.get("as").is_some() {
                segment(&step["as"], &ptr_push(path, "as"))?
            } else {
                name
            };
            prefix.push(label);
            let role = prefix.join(".");
            if role == self.root {
                return Err(error(
                    &p,
                    "relation.role",
                    format!("role {role} conflicts with root"),
                ));
            }
            let named = self
                .catalog
                .declarations
                .get(&(source_role.to_owned(), name.to_owned()))
                .copied();
            let existing = self.instances.get(&role);
            // A nested path can start at an explicitly named and filtered instance.
            let prefix_instance = if last { None } else { existing };
            let declaration = prefix_instance
                .map(|inst| inst.declaration)
                .or(named)
                .ok_or_else(|| {
                    error(
                        &p,
                        "relation.missing",
                        format!("no declared relationship {source_role}/{name}"),
                    )
                })?;
            if name != label
                && self
                    .catalog
                    .declarations
                    .contains_key(&(source_role.to_owned(), label.to_owned()))
            {
                return Err(error(
                    &p,
                    "relation.conflict",
                    format!("alias {label} shadows a declared relationship"),
                ));
            }
            if !ancestors.insert(declaration) {
                return Err(error(
                    &p,
                    "relation.cycle",
                    format!("repeated declaration {source_role}/{name} in path"),
                ));
            }
            let rel = &self.catalog.body["relations"][declaration];
            let extra = if last { step.get("on") } else { None };
            if let Some(inst) = self.instances.get(&role) {
                if inst.declaration != declaration || (last && inst.extra_on.as_ref() != extra) {
                    return Err(error(&p,"relation.conflict",format!("role {role} already names a different instance; give the new instance a distinct as")));
                }
                for (id, declared_at) in &inst.bindings {
                    if !plan.scope.0.iter().any(|c| c.id == *id) {
                        return Err(error(declared_at,"field.missing",format!("{source_role}/{name} at {p}: original input {id} of reused instance {role} is no longer visible")));
                    }
                }
                if !plan
                    .scope
                    .0
                    .iter()
                    .any(|c| c.role.as_deref() == Some(&role))
                {
                    return Err(error(
                        &p,
                        "relation.scope",
                        format!("instance {role} is no longer visible"),
                    ));
                }
                plan.stages.push(json!({"node":plan.head,"path":path,"operation":{"op":"reuseRelation","role":role,"join":inst.joined_at},"columns":plan.scope.explain()}));
            } else {
                let target = rel["to"].as_str().unwrap();
                let right = self.sources.sources.get(target).ok_or_else(|| {
                    error(
                        &p,
                        "relation.target",
                        format!("relationship {source_role}/{name} needs source {target}"),
                    )
                })?;
                safe_projection_names(plan, path, false);
                let lp = plan.head.clone();
                let left_schema = &self.sources.sources[source_role];
                let left = endpoint_scope(left_schema, &parent_role, &plan.scope);
                let previous = std::mem::replace(&mut plan.scope, right.scope(&role));
                let src_key = plan.next_key();
                plan.push(json!({"key":src_key,"type":"ModelTable","alias":src_key,"config":{"moduleTablePath":right.reference},"fields":right.fields}),
                    path,json!({"op":"relationSource","source":target,"role":role}));
                safe_projection_names(plan, path, true);
                let rp = plan.head.clone();
                let right_scope = std::mem::replace(&mut plan.scope, previous);
                let edge = Edge {
                    rel,
                    declaration,
                    role: &role,
                    parent_role: &parent_role,
                    left,
                    right: right_scope,
                    extra,
                    path,
                };
                let bindings = edge.lower(plan, &lp, &rp).map_err(|mut d| {
                    d.message = format!("{source_role}/{name} at {p}: {}", d.message);
                    d
                })?;
                self.instances.insert(
                    role.clone(),
                    Instance {
                        declaration,
                        extra_on: extra.cloned(),
                        joined_at: plan.head.clone(),
                        bindings,
                    },
                );
            }
            parent_role = role;
            source_role = rel["to"].as_str().unwrap();
        }
        Ok(())
    }
}

/// Join treats a bare inputField of the form [alias].[name] as a qualified
/// query reference, even with an explicit inputNode. Rename bracket-leading
/// wire names in a single-input Select, where Refactor operands are literal
/// names. Author-visible names, IDs, physical names and origin are retained.
fn safe_projection_names(plan: &mut Plan, path: &str, right_input: bool) {
    let key = plan.next_key();
    let mut used: BTreeSet<_> = plan
        .scope
        .0
        .iter()
        .map(|c| c.name().to_uppercase())
        .collect();
    let mut steps = Vec::new();
    let mut mappings = Vec::new();
    for (i, c) in plan.scope.0.iter_mut().enumerate() {
        if c.name().trim_start().starts_with('[') {
            let mut name = format!("author_{key}_col_{i}");
            while !used.insert(name.to_uppercase()) {
                name.push('_');
            }
            steps.push(json!({"type":"Refactor","fields":[c.name()],"refactor":{"rename":name}}));
            mappings.push(json!({"id":c.id,"from":c.name(),"to":name}));
            c.field["name"] = json!(name);
        }
    }
    if !steps.is_empty() {
        plan.push(
            json!({"key":key,"alias":key,"type":"Select","inputs":[plan.head],"steps":steps}),
            path,
            json!({"op":"wireRename","rightInput":right_input,"columns":mappings}),
        );
    }
}

/// Catalog keys bind to original source identities, even after a legal rename.
/// Projection or replacement of a key cannot silently rebind it to its namesake.
fn endpoint_scope(schema: &Source, role: &str, current: &Scope) -> Scope {
    let visible: HashMap<_, _> = current.0.iter().map(|c| (c.id.as_str(), c)).collect();
    Scope(
        schema
            .scope(role)
            .0
            .into_iter()
            .filter_map(|mut original| {
                original.field = visible.get(original.id.as_str())?.field.clone();
                Some(original)
            })
            .collect(),
    )
}

struct Edge<'a> {
    rel: &'a Value,
    declaration: usize,
    role: &'a str,
    parent_role: &'a str,
    left: Scope,
    right: Scope,
    extra: Option<&'a Value>,
    path: &'a str,
}
fn qualified(alias: &str, name: &str) -> String {
    format!("[{alias}].[{}]", name.replace(']', "]]"))
}
impl Edge<'_> {
    fn lower(self, plan: &mut Plan, lp: &str, rp: &str) -> Result<Vec<(String, String)>> {
        let mut bindings = Vec::new();
        let decl = format!("/catalog/relations/{}", self.declaration);
        let mut clauses = vec![];
        let mut join_keys = vec![];
        for (i, pair) in self.rel["keys"].as_array().unwrap().iter().enumerate() {
            let p = format!("{decl}/keys/{i}");
            let l = self.left.bind(&pair["left"], &ptr_push(&p, "left"))?;
            let r = self.right.bind(&pair["right"], &ptr_push(&p, "right"))?;
            if l.field["dataType"] != r.field["dataType"] {
                return Err(error(
                    &p,
                    "relation.type",
                    "join key types differ; declare matching source keys",
                ));
            }
            bindings.push((l.id.clone(), ptr_push(&p, "left")));
            bindings.push((r.id.clone(), ptr_push(&p, "right")));
            clauses.push(json!({"leftExp":qualified(lp,l.name()),"operator":"=","rightExp":qualified(rp,r.name())}));
            join_keys.push(json!({"leftId":l.id,"rightId":r.id,"left":l.name(),"right":r.name()}));
        }
        let mut on = vec![];
        let mut both = Scope::default();
        let mut aliases = HashMap::new();
        for (cols, side, alias) in [(&self.left, "left", lp), (&self.right, "right", rp)] {
            for mut c in cols.0.clone() {
                aliases.insert(c.id.clone(), alias);
                c.role = Some(side.to_owned());
                both.0.push(c);
            }
        }
        for (expr, path) in [
            (self.rel.get("on"), ptr_push(&decl, "on")),
            (self.extra, ptr_push(self.path, "on")),
        ] {
            if let Some(expr) = expr {
                let bound = bind_expr(&both, expr, &path)?;
                if bound.data_type() != "predicate" || bound.opaque() {
                    return Err(error(
                        &path,
                        "relation.on",
                        "ON must be a bound predicate over left/right columns",
                    ));
                }
                bindings.extend(
                    bound
                        .dependencies()
                        .into_iter()
                        .map(|id| (id, path.clone())),
                );
                let rendered = bound.render_with(&|id, name| qualified(aliases[id], name));
                clauses.push(json!({"clauseType":5,"exp":rendered}));
                on.push(json!({"path":path,"exp":rendered,"dependencies":bound.dependencies()}));
            }
        }
        let key = plan.next_key();
        let (scope, fields) = join_projection(std::mem::take(&mut plan.scope), self.right, lp, rp);
        plan.scope = scope;
        plan.push(json!({"key":key,"alias":key,"type":"Join","inputs":[lp,rp],"config":{"joinConditions":[{"leftTable":lp,"rightTable":rp,"joinType":self.rel["joinType"],"clauses":clauses}]},"fields":fields}),
            self.path,json!({"op":"relate","role":self.role,"parentRole":self.parent_role,"relation":self.rel["name"],"source":self.rel["to"],"declaration":decl,"joinType":self.rel["joinType"],"keys":join_keys,"on":on,"expectedCardinality":self.rel["expectedCardinality"],"cardinalityStatus":"unverified"}));
        Ok(bindings)
    }
}

/// Keep current author-visible bindings and IDs. Allocate unique wire names and
/// physical names in the binary join's output, including colliding source columns.
fn join_projection(left: Scope, right: Scope, lp: &str, rp: &str) -> (Scope, Vec<Value>) {
    let mut names = BTreeSet::new();
    let mut physical = BTreeSet::new();
    let mut joined = Scope::default();
    let mut fields = vec![];
    for (scope, alias) in [(left, lp), (right, rp)] {
        for (i, mut c) in scope.0.into_iter().enumerate() {
            let input = c.name().to_owned();
            let unique = |used: &mut BTreeSet<String>, proposed: &str| {
                let mut s = proposed.to_string();
                if !used.insert(s.to_uppercase()) {
                    s = format!("author_{alias}_{i}");
                    while !used.insert(s.to_uppercase()) {
                        s.push('_');
                    }
                }
                s
            };
            let name = unique(&mut names, &input);
            let fallback = format!("author_{alias}_{i}");
            let db = unique(
                &mut physical,
                c.field["dbfield"].as_str().unwrap_or(&fallback),
            );
            fields.push(json!({"name":name,"dbfield":db,"inputField":input,"inputNode":alias}));
            c.field["name"] = json!(name);
            c.field["dbfield"] = json!(db);
            joined.0.push(c);
        }
    }
    (joined, fields)
}
