//! WBC containers carry the checked persistent schema/field registry when a
//! package declares `[package].stable_id`; without a namespace they stay empty.
use std::{fs, path::PathBuf, sync::atomic::{AtomicUsize, Ordering}};

use wang_core::driver::build_project;
use wang_core::hybrid::build::build_lib2;
use wang_core::hybrid::container::Lib2Image;
use wang_core::manifest::Project;
use wang_core::wanglib::ArchiveTarget;

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn scratch(label: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    for _ in 0..64 {
        let path = base.join(format!(
            "wbc-schema-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("create scratch: {error}"),
        }
    }
    panic!("cannot allocate scratch directory");
}

fn project(label: &str, manifest: &str, source: &str) -> PathBuf {
    let root = scratch(label);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("wang.toml"), manifest).unwrap();
    fs::write(root.join("src/main.wang"), source).unwrap();
    root
}

const SOURCE: &str = r#"
@WangSchema(id = "game.room", version = 2)
@WangReservedField(id = 2)
class Room {
    @WangField(id = 1) hp: int;
    @WangField(id = 3) label: string;
}
@WangRecord(id = "game.save", version = 1)
@WangReservedField(id = 9, wire = "int64")
class Save {
    @WangField(id = 4) count: int64;
}
fn main() {}
"#;

#[test]
fn wbc_carries_package_scoped_schema_and_field_ids_matching_query() {
    let root = project(
        "stable",
        "[package]\nname = \"app\"\nstable_id = \"test.app\"\nversion = \"2.0.0\"\nentry = \"src/main.wang\"\n",
        SOURCE,
    );
    let manifest = wang_core::manifest::Manifest::load(&root).unwrap();
    let found = Project::discover(&root).unwrap();
    let expected = wang_core::stable_symbols::query_identities(&found, None).unwrap();
    let build = build_project(&found, None).unwrap();
    let (image, bytes, _) = build_lib2(&build, ArchiveTarget::Server).unwrap();
    assert_eq!(image.schema_identities.len(), 2);
    let decoded = Lib2Image::decode(&bytes).unwrap();
    assert_eq!(decoded.schema_identities, image.schema_identities);
    assert_eq!(
        image.schema_identities
            .iter()
            .map(|entry| entry.schema_id.clone())
            .collect::<Vec<_>>(),
        expected
            .schemas
            .iter()
            .map(|entry| entry.schema_id.clone())
            .collect::<Vec<_>>()
    );
    for (wire, query) in image.schema_identities.iter().zip(&expected.schemas) {
        assert_eq!(wire.package_namespace, query.package.namespace);
        assert_eq!(wire.module, query.module);
        assert_eq!(wire.kind, query.kind);
        assert_eq!(wire.declared_id, query.declared_id);
        assert_eq!(wire.version, query.version);
        assert_eq!(wire.class, query.class);
        assert_eq!(
            wire.fields
                .iter()
                .map(|field| (&field.field_id, &field.declared_id, &field.name, &field.ty))
                .collect::<Vec<_>>(),
            query
                .fields
                .iter()
                .map(|field| (&field.field_id, &field.declared_id, &field.name, &field.ty))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            wire.reserved
                .iter()
                .map(|field| (&field.field_id, &field.declared_id, &field.wire))
                .collect::<Vec<_>>(),
            query
                .reserved
                .iter()
                .map(|field| (&field.field_id, &field.declared_id, &field.wire))
                .collect::<Vec<_>>()
        );
    }
    assert_eq!(manifest.package.stable_id.as_deref(), Some("test.app"));
}

#[test]
fn wbc_omits_identities_without_stable_id_namespace() {
    let root = project(
        "unscoped",
        "[package]\nname = \"app\"\nversion = \"1.0.0\"\nentry = \"src/main.wang\"\n",
        SOURCE,
    );
    let found = Project::discover(&root).unwrap();
    let build = build_project(&found, None).unwrap();
    let (image, bytes, _) = build_lib2(&build, ArchiveTarget::Server).unwrap();
    assert!(image.schema_identities.is_empty());
    let decoded = Lib2Image::decode(&bytes).unwrap();
    assert!(decoded.schema_identities.is_empty());
}
