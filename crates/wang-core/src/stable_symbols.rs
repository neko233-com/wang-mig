//! Durable identifiers for explicitly exported declarations. These are
//! read-only queries, separate from the checker's executable keys and ABI.

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path};
use std::sync::Arc;

use crate::driver::Build;

use crate::ast::{AnnoArg, AnnoValue, Annotation};
use crate::checker::{self, CheckedModule, CheckedProject, FnDef};
use crate::hot_schema::valid_id;
use crate::loader::{self, IdentityInputs};
use crate::manifest::{
    identity_lock::{self, LockedGit},
    Manifest, Project,
};
use crate::source::{Diagnostic, Span};

const ANNOTATION: &str = "WangSymbol";
const INVALID: &str = "E_STABLE_SYMBOL";

#[derive(Clone, Debug, Serialize)]
pub struct PackageIdentity {
    pub package_id: String,
    pub namespace: String,
    pub display_name: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) git: Option<LockedGit>,
}

#[derive(Serialize)]
pub struct StableSymbol {
    pub symbol_id: String,
    pub package: PackageIdentity,
    pub module: String,
    pub kind: &'static str,
    pub declared_id: String,
    pub name: String,
}

#[derive(Serialize)]
pub struct StableSchemaField {
    pub field_id: String,
    pub declared_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wire: Option<String>,
}

#[derive(Serialize)]
pub struct StableSchema {
    pub schema_id: String,
    pub package: PackageIdentity,
    pub module: String,
    pub kind: &'static str,
    pub declared_id: String,
    pub version: u32,
    pub class: String,
    pub fields: Vec<StableSchemaField>,
    pub reserved: Vec<StableSchemaField>,
}

#[derive(Serialize)]
pub struct StableIdentities {
    pub symbols: Vec<StableSymbol>,
    pub schemas: Vec<StableSchema>,
}

/// Hash length-prefixed UTF-8 parts rather than names joined by delimiters.
/// Domain byte strings and field order are the durable format.
fn identity(domain: &[u8], prefix: &str, parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    hash.update(domain);
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    format!("{prefix}{}", hex::encode(hash.finalize()))
}

pub(crate) fn module_path(module: &CheckedModule) -> Result<String, String> {
    let relative = module
        .source
        .path
        .strip_prefix(&module.package_root)
        .map_err(|_| "source module is outside its checked package root".to_string())?;
    let mut parts = Vec::new();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err("noncanonical package module path".into());
        };
        let part = part.to_str().ok_or("module path is not UTF-8")?;
        if part.is_empty() || part.contains(['\\', ':']) {
            return Err("module path contains a nonportable path component".into());
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Err("module path is empty".into());
    }
    Ok(parts.join("/"))
}

fn package(
    inputs: &IdentityInputs,
    root: &Path,
    module: &CheckedModule,
    relative: &str,
) -> Result<PackageIdentity, String> {
    let package = &module.package_root;
    let manifest = inputs
        .manifests
        .get(package)
        .ok_or("missing checked package manifest")?;
    let git = inputs.locked.get(package);
    if package != root && git.is_none() {
        return Err("path dependency has no immutable Git lock identity".into());
    }
    package_identity(manifest, git.map(|pin| LockedSource {
        pin,
        root: package,
        relative,
        bytes: module.source.text.as_bytes(),
    }))
}

struct LockedSource<'a> {
    pin: &'a LockedGit,
    root: &'a Path,
    relative: &'a str,
    bytes: &'a [u8],
}

fn package_identity(
    manifest: &Manifest,
    source: Option<LockedSource<'_>>,
) -> Result<PackageIdentity, String> {
    let namespace = manifest
        .package
        .stable_id
        .as_deref()
        .filter(|id| valid_id(id))
        .ok_or("package requires a valid [package].stable_id namespace")?;
    let version = &manifest.package.version;
    if version.is_empty()
        || version.len() > 128
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
    {
        return Err("package version is not a portable version token".into());
    }
    let git = if let Some(source) = source {
        identity_lock::verify_file(source.root, source.pin, source.relative, source.bytes)?;
        Some(source.pin)
    } else {
        None
    };
    let (origin, commit) = git.map_or(("", ""), |g| (g.origin.as_str(), g.commit.as_str()));
    let package_id = identity(
        b"WANG-PACKAGE\x01",
        "wpkg1:",
        &[namespace, version, origin, commit],
    );
    Ok(PackageIdentity {
        package_id,
        namespace: namespace.into(),
        display_name: manifest.package.name.clone(),
        version: version.clone(),
        git: git.cloned(),
    })
}

struct Decl<'a> {
    function: Option<&'a FnDef>,
    kind: &'static str,
    name: &'a str,
    module: usize,
    public_top_level: bool,
    annotations: &'a [Annotation],
}

fn declarations(project: &CheckedProject) -> Vec<Decl<'_>> {
    let mut result = Vec::new();
    for def in project.structs.values().filter(|def| def.generic_instance.is_none()) {
        result.push(Decl {
            function: None,
            kind: if def.is_value { "struct" } else { "class" },
            name: &def.name,
            module: def.module,
            public_top_level: def.is_pub,
            annotations: &def.annotations,
        });
        for (name, _, annotations) in &def.fields {
            result.push(Decl {
                function: None,
                kind: "field",
                name,
                module: def.module,
                public_top_level: false,
                annotations,
            });
        }
    }
    for def in project.functions.values().filter(|def| def.generic_instance.is_none() && !project.is_associated_backing(&def.key)) {
        let top_level = def.key == format!("m{}::{}", def.module, def.name);
        result.push(Decl {
            function: Some(def),
            kind: "fn",
            name: &def.name,
            module: def.module,
            public_top_level: def.is_pub && top_level && !def.is_extern,
            annotations: &def.annotations,
        });
    }
    for def in project.interfaces.values() {
        result.push(Decl {
            function: None,
            kind: "interface",
            name: &def.name,
            module: def.module,
            public_top_level: def.is_pub,
            annotations: &def.annotations,
        });
        for method in &def.methods {
            result.push(Decl {
                function: None,
                kind: "method",
                name: &method.name,
                module: method.module,
                public_top_level: false,
                annotations: &method.annotations,
            });
        }
    }
    for def in project.enums.values() {
        result.push(Decl {
            function: None,
            kind: "enum",
            name: &def.name,
            module: def.module,
            public_top_level: def.is_pub,
            annotations: &def.annotations,
        });
    }
    for def in project.globals.values() {
        result.push(Decl {
            function: None,
            kind: "global",
            name: &def.name,
            module: def.module,
            public_top_level: def.is_pub,
            annotations: &def.annotations,
        });
    }
    result
}

fn annotation<'a>(decl: &Decl<'a>) -> Result<Option<(&'a str, Span)>, (Span, String)> {
    let mut annotations = decl.annotations.iter().filter(|a| a.name == ANNOTATION);
    let Some(anno) = annotations.next() else {
        return Ok(None);
    };
    if let Some(duplicate) = annotations.next() {
        return Err((duplicate.span, "duplicate @WangSymbol annotation".into()));
    }
    if !decl.public_top_level {
        return Err((
            anno.span,
            format!(
                "@WangSymbol requires a public top-level Wang declaration; found {} {}",
                decl.kind, decl.name
            ),
        ));
    }
    match anno.args.as_slice() {
        [AnnoArg::Named(name, AnnoValue::Str(id))] if name == "id" && valid_id(id) => {
            Ok(Some((id, anno.span)))
        }
        _ => Err((
            anno.span,
            "@WangSymbol requires a single named ASCII id string".into(),
        )),
    }
}

pub(crate) fn schema_identity_id(namespace: &str, kind: &str, declared: &str) -> String {
    identity(
        b"WANG-SCHEMA\x01",
        "wsch1:",
        &[namespace, kind, declared],
    )
}

pub(crate) fn field_identity_id(schema_id: &str, declared: u32) -> String {
    identity(
        b"WANG-FIELD\x01",
        "wfld1:",
        &[schema_id, &declared.to_string()],
    )
}

/// Shape validation for `@WangSymbol` declarations that ordinary
/// `wang check` can enforce without package lock provenance.
pub(crate) fn annotation_shape_diagnostics(project: &CheckedProject) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    for decl in declarations(project) {
        if let Err((span, reason)) = annotation(&decl) {
            let module = &project.modules[decl.module];
            errors.push(Diagnostic::error_code(
                Some(module.source.clone()),
                span,
                INVALID,
                reason,
            ));
        }
    }
    errors
}

/// Check source projects without executing code, downloading dependencies,
/// or mutating installed Git cache entries. Old source archives do not carry
/// the provenance needed by this entry point.
pub fn query(
    project: &Project,
    profile: Option<&str>,
) -> Result<Vec<StableSymbol>, Vec<Diagnostic>> {
    let source = check_source(project, profile)?;
    collect(&source)
}

/// All explicitly opted-in public symbols plus durable schema and field
/// identities. Schema IDs are scoped by author namespace and remain stable
/// across package versions, class renames and field reordering; field IDs
/// additionally bind the declared numeric field ID so deleted IDs cannot be
/// silently reused under a new name.
pub fn query_identities(
    project: &Project,
    profile: Option<&str>,
) -> Result<StableIdentities, Vec<Diagnostic>> {
    let source = check_source(project, profile)?;
    let symbols = collect_checked(
        &source.build.program,
        |module| source.location(module),
        |_, _| {},
    )?;
    let schemas = collect_schemas_checked(
        &source.build.program,
        |module| source.location(module),
    )?;
    Ok(StableIdentities { symbols, schemas })
}

pub(crate) struct IdentitySource {
    pub(crate) build: Build,
    inputs: IdentityInputs,
}

impl IdentitySource {
    pub(crate) fn location(
        &self,
        module: &CheckedModule,
    ) -> Result<(PackageIdentity, String), String> {
        let relative = module_path(module)?;
        Ok((
            package(&self.inputs, &self.build.root, module, &relative)?,
            relative,
        ))
    }
}

pub(crate) fn check_source(
    project: &Project,
    profile: Option<&str>,
) -> Result<IdentitySource, Vec<Diagnostic>> {
    // Do not let a synthetic in-memory manifest assert a durable package identity.
    let manifest = crate::manifest::Manifest::load(&project.root).map_err(|message| {
        vec![Diagnostic::error_code(
            None,
            Span::default(),
            INVALID,
            message,
        )]
    })?;
    let project = Project {
        manifest,
        ..project.clone()
    };
    let loaded = loader::load_identity(&project, profile)?;
    let Some(inputs) = loaded.identity else {
        return Err(vec![Diagnostic::error_plain("missing identity inputs")]);
    };
    let allowed = project.manifest.modules.effective_allow(profile);
    let allowed = (!project.manifest.modules.is_default()).then_some(&allowed);
    let checked = checker::check(loaded.modules, loaded.entry, allowed)?;
    Ok(IdentitySource {
        build: Build {
            program: Arc::new(checked),
            root: loaded.root,
            name: project.manifest.package.name,
            package_version: project.manifest.package.version,
            single_file: project.single_file,
            files: loaded.files,
            watch_paths: loaded.watch_paths,
            allowed_modules: allowed.cloned(),
            pruned_modules: project.manifest.modules.effective_deny(profile),
            explicit_pruned_modules: Default::default(),
            profile: profile.map(str::to_owned),
        },
        inputs,
    })
}

pub(crate) fn collect(source: &IdentitySource) -> Result<Vec<StableSymbol>, Vec<Diagnostic>> {
    collect_checked(&source.build.program, |module| source.location(module), |_, _| {})
}

// This internal index is local to a caller-trusted closed snapshot. It is
// neither an IdentitySource nor evidence for a disk or archive query.
pub(crate) fn snapshot_exports<'a>(
    checked: &'a CheckedProject,
    manifest: &Manifest,
) -> Result<(String, BTreeMap<String, &'a FnDef>), Vec<Diagnostic>> {
    let pkg = package_identity(manifest, None)
        .map_err(|reason| vec![Diagnostic::error_code(None, Span::default(), INVALID, reason)])?;
    let mut functions = BTreeMap::new();
    collect_checked(
        checked,
        |module| Ok((pkg.clone(), module.path.clone())),
        |id, def| {
            functions.insert(id.to_owned(), def);
        },
    )?;
    Ok((pkg.package_id, functions))
}

fn collect_checked<'a>(
    checked: &'a CheckedProject,
    location: impl Fn(&CheckedModule) -> Result<(PackageIdentity, String), String>,
    mut bind: impl FnMut(&str, &'a FnDef),
) -> Result<Vec<StableSymbol>, Vec<Diagnostic>> {
    let mut decls = declarations(checked);
    decls.sort_by_key(|d| {
        (
            d.module,
            d.annotations
                .iter()
                .find(|a| a.name == ANNOTATION)
                .map(|a| a.span.start),
        )
    });
    let mut locations = HashMap::new();
    let mut tags = BTreeMap::new();
    let mut identifiers: BTreeMap<String, StableSymbol> = BTreeMap::new();
    let mut errors = Vec::new();

    for decl in decls {
        let module = &checked.modules[decl.module];
        let diag = |span, message| {
            Diagnostic::error_code(Some(module.source.clone()), span, INVALID, message)
        };
        let (declared, span) = match annotation(&decl) {
            Ok(Some(marked)) => marked,
            Ok(None) => continue,
            Err((span, reason)) => {
                errors.push(diag(span, reason));
                continue;
            }
        };
        let resolved = locations
            .entry(decl.module)
            .or_insert_with(|| location(module));
        let (pkg, relative) = match resolved {
            Ok(value) => value,
            Err(reason) => {
                errors.push(diag(span, reason.clone()));
                continue;
            }
        };
        if tags
            .insert(
                (pkg.package_id.clone(), relative.clone(), declared),
                decl.name,
            )
            .is_some()
        {
            errors.push(diag(
                span,
                format!("duplicate stable symbol id tag `{declared}` in {relative}"),
            ));
            continue;
        }
        let iid = identity(
            b"WANG-SYMBOL\x01",
            "wsym1:",
            &[&pkg.package_id, relative, decl.kind, declared],
        );
        if identifiers.contains_key(&iid) {
            errors.push(diag(span, "stable symbol identity collision".to_string()));
            continue;
        }
        if let Some(def) = decl.function {
            bind(&iid, def);
        }
        identifiers.insert(
            iid.clone(),
            StableSymbol {
                symbol_id: iid,
                package: pkg.clone(),
                module: relative.clone(),
                kind: decl.kind,
                declared_id: declared.into(),
                name: decl.name.into(),
            },
        );
    }
    if errors.is_empty() {
        Ok(identifiers.into_values().collect())
    } else {
        Err(errors)
    }
}


fn collect_schemas_checked(
    checked: &CheckedProject,
    location: impl Fn(&CheckedModule) -> Result<(PackageIdentity, String), String>,
) -> Result<Vec<StableSchema>, Vec<Diagnostic>> {
    let mut defs: Vec<_> = checked
        .structs
        .values()
        .filter(|def| !def.is_value && def.type_params.is_empty() && def.generic_instance.is_none())
        .collect();
    defs.sort_by_key(|def| (def.module, def.span.start));
    let mut locations = HashMap::new();
    let mut schemas: BTreeMap<String, StableSchema> = BTreeMap::new();
    let mut errors = Vec::new();
    for def in defs {
        for (kind, parsed) in [
            ("hot", crate::hot_schema::read(def)),
            ("record", crate::hot_schema::read_record(def)),
        ] {
            let schema = match parsed {
                Ok(Some(schema)) => schema,
                Ok(None) => continue,
                Err((span, reason)) => {
                    errors.push(Diagnostic::error_code(
                        Some(checked.modules[def.module].source.clone()),
                        span,
                        INVALID,
                        reason,
                    ));
                    continue;
                }
            };
            let resolved = locations
                .entry(def.module)
                .or_insert_with(|| location(&checked.modules[def.module]));
            let (pkg, relative) = match resolved {
                Ok(value) => value.clone(),
                Err(reason) => {
                    let span = def
                        .annotations
                        .iter()
                        .find(|a| a.name == if kind == "hot" { "WangSchema" } else { "WangRecord" })
                        .map(|a| a.span)
                        .unwrap_or(def.span);
                    errors.push(Diagnostic::error_code(
                        Some(checked.modules[def.module].source.clone()),
                        span,
                        INVALID,
                        reason.clone(),
                    ));
                    continue;
                }
            };
            let schema_id = schema_identity_id(&pkg.namespace, kind, schema.id);
            let field_id = |id: u32| field_identity_id(&schema_id, id);
            let fields = schema
                .fields
                .iter()
                .map(|(id, field)| StableSchemaField {
                    field_id: field_id(*id),
                    declared_id: *id,
                    name: Some(field.name.to_string()),
                    ty: Some(field.ty.to_string()),
                    wire: None,
                })
                .collect();
            let reserved = schema
                .reserved
                .iter()
                .map(|id| StableSchemaField {
                    field_id: field_id(*id),
                    declared_id: *id,
                    name: None,
                    ty: None,
                    wire: schema
                        .pinned_retired
                        .get(id)
                        .map(|wire| wire.name().to_string()),
                })
                .collect();
            let entry = StableSchema {
                schema_id: schema_id.clone(),
                package: pkg,
                module: relative,
                kind,
                declared_id: schema.id.to_string(),
                version: schema.version,
                class: def.name.clone(),
                fields,
                reserved,
            };
            if schemas.insert(schema_id, entry).is_some() {
                let span = def
                    .annotations
                    .iter()
                    .find(|a| a.name == if kind == "hot" { "WangSchema" } else { "WangRecord" })
                    .map(|a| a.span)
                    .unwrap_or(def.span);
                errors.push(Diagnostic::error_code(
                    Some(checked.modules[def.module].source.clone()),
                    span,
                    INVALID,
                    "stable schema identity collision".to_string(),
                ));
            }
        }
    }
    if errors.is_empty() {
        Ok(schemas.into_values().collect())
    } else {
        Err(errors)
    }
}
