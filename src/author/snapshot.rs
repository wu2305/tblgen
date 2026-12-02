use super::*;
use crate::{new, project};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Source {
    pub reference: String,
    pub identity: String,
    pub fields: Vec<Value>,
}
impl Source {
    pub fn scope(&self, role: &str) -> Scope {
        Scope(
            self.fields
                .iter()
                .map(|f| Column {
                    id: format!(
                        "source/{}/{}",
                        ptr_escape(role),
                        ptr_escape(f["name"].as_str().unwrap())
                    ),
                    binding: f["name"].as_str().unwrap().into(),
                    role: Some(role.to_owned()),
                    field: f.clone(),
                    dependencies: vec![],
                })
                .collect(),
        )
    }
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub sources: BTreeMap<String, Source>,
}
impl Snapshot {
    pub fn manifest(&self) -> Value {
        self.sources
            .iter()
            .map(|(role, s)| {
                (
                    role.clone(),
                    json!({"reference":s.reference,"identity":s.identity,
            "schemaMd5":new::md5_hex(&serde_json::to_vec(&s.fields).expect("JSON values serialize")),"fields":s.fields}),
                )
            })
            .collect()
    }
    pub(super) fn validate(&self, doc: &Value) -> Result<()> {
        let declarations = sources(doc)?;
        if declarations.len() != self.sources.len() {
            return Err(error(
                "/sources",
                "snapshot",
                "source roles differ from snapshot",
            ));
        }
        for (role, r) in declarations {
            let path = ptr_push("/sources", role);
            let s = self
                .sources
                .get(role)
                .ok_or_else(|| error(&path, "snapshot", "source role absent from snapshot"))?;
            if r.as_str() != Some(&s.reference) {
                return Err(error(
                    &path,
                    "snapshot",
                    "reference differs from resolved snapshot",
                ));
            }
            validate_source(&s.fields, &path)?;
        }
        Ok(())
    }
}
fn sources(doc: &Value) -> Result<&serde_json::Map<String, Value>> {
    doc["sources"]
        .as_object()
        .filter(|m| !m.is_empty())
        .ok_or_else(|| {
            error(
                "/sources",
                "schema",
                "expected nonempty role-to-reference object",
            )
        })
}
fn validate_source(fields: &[Value], path: &str) -> Result<()> {
    if fields.is_empty() {
        return Err(error(path, "schema", "no readable upstream leaf fields"));
    }
    let mut names = std::collections::HashSet::new();
    for (i, f) in fields.iter().enumerate() {
        let p = format!("{path}/fields/{i}");
        contract::metadata(f, &p, false)?;
        if !names.insert(f["name"].as_str().unwrap().to_uppercase()) {
            return Err(error(
                &p,
                "field.ambiguous",
                format!("duplicate upstream field {}", f["name"]),
            ));
        }
    }
    Ok(())
}

fn resource(
    model_path: &Path,
    located: Option<&project::Located>,
    reference: &str,
    path: &str,
) -> Result<(String, std::path::PathBuf)> {
    Ok(if let Some(at) = located {
        let platform = project::resolve_reference(&at.platform_path, reference)
            .ok_or_else(|| error(path, "reference", "invalid project reference"))?;
        let disk = project::to_disk(&at.projects_root, &platform);
        (platform, disk)
    } else {
        if reference.starts_with('$') {
            return Err(error(
                path,
                "reference",
                "platform reference requires model path in a project",
            ));
        }
        let disk = model_path
            .parent()
            .unwrap_or(Path::new("."))
            .join(reference);
        let identity = project::normalized_new_path(&disk)
            .map_err(|e| error(path, "reference", e.to_string()))?;
        (identity.display().to_string(), disk)
    })
}

/// Ensure the model written at destination will read exactly the resources compiled at anchor.
pub fn verify_destination(doc: &Value, anchor: &Path, destination: &Path) -> Result<()> {
    let a = project::locate_new(anchor);
    let b = project::locate_new(destination);
    for (role, r) in sources(doc)? {
        let path = ptr_push("/sources", role);
        let reference = string(r, &path)?;
        let canonical = |at, located| -> Result<_> {
            let (_, disk) = resource(at, located, reference, &path)?;
            project::normalized_new_path(&disk)
                .map_err(|e| error(&path, "reference", e.to_string()))
        };
        if canonical(anchor, a.as_ref())? != canonical(destination, b.as_ref())? {
            return Err(error(&path,"relocation",format!("reference {reference:?} resolves to different sources at --model-path and -o; use the final model location")));
        }
    }
    Ok(())
}

/// model_path anchors platform-relative references at the intended output .tbl.
pub fn resolve(doc: &Value, model_path: &Path) -> Result<Snapshot> {
    let located = project::locate_new(model_path);
    let mut resolved = BTreeMap::new();
    for (role, r) in sources(doc)? {
        let path = ptr_push("/sources", role);
        if role.trim().is_empty() {
            return Err(error(&path, "role", "empty role"));
        }
        let reference = string(r, &path)?;
        let (identity, disk) = resource(model_path, located.as_ref(), reference, &path)?;
        let input = new::read_input(reference, &disk).map_err(|e| error(&path, "read", e))?;
        validate_source(&input.fields, &path)?;
        resolved.insert(
            role.clone(),
            Source {
                reference: reference.into(),
                identity,
                fields: input.fields,
            },
        );
    }
    Ok(Snapshot { sources: resolved })
}
