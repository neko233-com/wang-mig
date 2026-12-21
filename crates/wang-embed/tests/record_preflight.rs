//! Compare installed, checked declarations only. No archives or worker jobs.
use std::ptr;
use wang_core::{driver::build_sources, record};
use wang_embed::*;

const ID: &str = "game.room";
const V1: &str = r#"
@WangRecord(id = "game.room", version = 1)
class Room {
    @WangField(id = 3) label: string;
    @WangField(id = 1) hp: int32;
    @WangField(id = 2) retired: bool;
}
"#;
const V2: &str = r#"
@WangRecord(id = "game.room", version = 2)
@WangReservedField(id = 2, wire = "bool")
class RenamedRoom {
    @WangField(id = 1) health: int32;
    @WangField(id = 3) title: string;
}
"#;
const ADDED: &str = r#"
@WangRecord(id = "game.room", version = 2)
@WangReservedField(id = 2, wire = "bool")
class NextRoom {
    @WangField(id = 9) item: int;
    @WangField(id = 1) health: int32;
    @WangField(id = 4) @Default(30) level: int;
    @WangField(id = 3) title: string;
}
"#;

fn check(src: &str) -> std::sync::Arc<wang_core::CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), src.to_string())]).unwrap()
}

#[test]
fn reader_requires_more_than_release_history_even_with_a_hot_default() {
    let writer = check(V1);
    let reader = check(ADDED);
    record::verify_evolution(&writer, &reader, ID).unwrap();
    let error = record::verify_read_compatibility(&writer, &reader, ID).unwrap_err();
    // The first absent ID in numeric order, not source order.
    assert_eq!(
        error,
        "record `game.room`: writer v1 lacks required field id 4 (`level`) for reader v2"
    );
    record::verify_read_compatibility(&writer, &check(V2), ID).unwrap();
    record::verify_read_compatibility(&writer, &check(&V1.replace("hp:", "health:")), ID).unwrap();
}

#[test]
fn reader_retains_all_history_checks_before_reporting_additions() {
    let writer = check(V1);
    for (candidate, expected) in [
        (ADDED.replace("int32", "uint32"), "changed type"),
        (ADDED.replace("\"bool\"", "\"int8\""), "does not match bool"),
        (
            ADDED.replace("version = 2", "version = 1"),
            "without increasing",
        ),
    ] {
        let reader = check(&candidate);
        let error = record::verify_read_compatibility(&writer, &reader, ID).unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert_eq!(
            error,
            record::verify_evolution(&writer, &reader, ID).unwrap_err()
        );
    }
    let upgraded = check(V2);
    let error = record::verify_read_compatibility(&upgraded, &writer, ID).unwrap_err();
    assert!(error.contains("downgraded"), "{error}");
    let lost_pin = check(
        &V2.replace("version = 2", "version = 3")
            .replace(", wire = \"bool\"", ""),
    );
    let error = record::verify_read_compatibility(&upgraded, &lost_pin, ID).unwrap_err();
    assert!(error.contains("retired wire type"), "{error}");
}

struct Engine(*mut WangEngine);
impl Engine {
    fn new(src: Option<&str>) -> Self {
        let engine = Self(wang_embed_engine(&WangConfig::default()));
        assert!(!engine.0.is_null());
        if let Some(src) = src {
            assert_eq!(
                wang_embed_eval(engine.0, src.as_ptr().cast(), src.len(), ptr::null_mut()),
                WangStatus::Ok.as_i32()
            );
        }
        engine
    }

    fn check(&self, reader: &Self, id: &[u8], expected: WangStatus) {
        assert_eq!(
            wang_embed_record_preflight(self.0, reader.0, id.as_ptr().cast(), id.len()),
            expected.as_i32()
        );
    }

    fn snapshot(&self) -> (usize, u64, String) {
        // Owned test engine, live until Drop and not in a call.
        let engine = unsafe { &*self.0 };
        (
            engine.values_live(),
            engine.reload_count(),
            engine.last_message().to_owned(),
        )
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

#[test]
fn one_or_two_live_engines_compare_without_publishing_or_loading() {
    let writer = Engine::new(Some(V1));
    let reader = Engine::new(Some(V2));
    let missing = Engine::new(Some(ADDED));
    let id = ID.as_bytes();
    writer.check(&writer, id, WangStatus::Ok);
    writer.check(&reader, id, WangStatus::Ok);
    writer.check(&missing, id, WangStatus::Invalid);
    assert!(missing.snapshot().2.contains("field id 4"));
    assert_eq!(writer.snapshot(), (0, 0, String::new()));
    assert_eq!(reader.snapshot(), (0, 0, String::new()));
    missing.check(&missing, id, WangStatus::Ok);
    reader.check(&writer, id, WangStatus::Invalid);
    assert!(writer.snapshot().2.contains("downgraded"));
    for engine in [&writer, &reader, &missing] {
        let (handles, reloads, _) = engine.snapshot();
        assert_eq!((handles, reloads), (0, 0));
    }
}

#[test]
fn preflight_requires_loaded_projects_and_a_sized_schema_id() {
    let loaded = Engine::new(Some(V1));
    let empty = Engine::new(None);
    let name = ID.as_ptr().cast();
    assert_eq!(
        wang_embed_record_preflight(ptr::null(), loaded.0, name, ID.len()),
        WangStatus::Null.as_i32()
    );
    assert_eq!(
        wang_embed_record_preflight(loaded.0, ptr::null_mut(), name, ID.len()),
        WangStatus::Null.as_i32()
    );
    assert_eq!(
        wang_embed_record_preflight(loaded.0, loaded.0, ptr::null(), 1),
        WangStatus::Null.as_i32()
    );
    empty.check(&loaded, ID.as_bytes(), WangStatus::Invalid);
    assert_eq!(loaded.snapshot().2, "writer: no program loaded");
    loaded.check(&empty, ID.as_bytes(), WangStatus::Invalid);
    assert_eq!(empty.snapshot().2, "reader: no program loaded");
    for id in [b"".as_slice(), b"game.room\0", b"absent", b"\xff"] {
        loaded.check(&loaded, id, WangStatus::Invalid);
    }
    loaded.check(&loaded, ID.as_bytes(), WangStatus::Ok);
}
