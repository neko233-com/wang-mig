use std::{rc::Rc, sync::Arc};

use wang_core::{driver::build_sources, BufferHost, CheckedProject, Diagnostic, Value, Vm};

fn check(source: &str) -> Result<Arc<CheckedProject>, Vec<Diagnostic>> {
    build_sources("main.wang", &[("main.wang".into(), source.into())])
}

fn checked(source: &str) -> Arc<CheckedProject> {
    check(source).unwrap()
}

fn rechecked(source: &str) -> Arc<CheckedProject> {
    check(source).unwrap()
}

const V1: &str = r#"
@WangSchema(id = "test.room", version = 1)
class Room {
    @WangField(id = 1) health: int;
    @WangField(id = 2) retired: int;
    @WangField(id = 3) buffer: bytes;
    @WangField(id = 4) document: json;
}
hot var shared_bytes: bytes = b"abc";
hot var shared_doc: json = Json.Parse("[7]");
hot var room: Room = new Room {
    health: 17, retired: 89, buffer: shared_bytes, document: shared_doc
};
hot var alias: Room = room;
fn main() {
    room.health = room.health + 1;
    Io.Println(room.health);
}
"#;

const V2: &str = r#"
@WangSchema(id = "test.room", version = 2)
@WangReservedField(id = 2)
class Room {
    @WangField(id = 5)
    @Default(41)
    health: int;
    @WangField(id = 4) payload: json;
    @WangField(id = 1) current: int;
    @WangField(id = 6) label: string;
    @WangField(id = 3) raw: bytes;
}
hot var shared_bytes: bytes = b"xyz";
hot var shared_doc: json = Json.Parse("[70]");
hot var room: Room = new Room {
    health: 88, payload: shared_doc, current: 117, label: "new init", raw: shared_bytes
};
hot var alias: Room = room;
fn main() {
    Io.Println(room.current);
    Io.Println(room.health);
    Io.Println(room.label);
    alias.raw.Set(0, 120);
    alias.payload.Set("0", Json.FromI64(51));
    Io.Println(shared_bytes.Get(0));
    Io.Println(shared_doc.Get("0").AsI64());
}
"#;

#[test]
fn rechecked_swap_preserves_stable_ids_across_renames_and_reordering() {
    let mut vm = Vm::new(BufferHost::new());
    vm.load(rechecked(V1), false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "18\n");
    let Value::Obj(old_room) = vm.globals()["m0::room"].clone() else {
        panic!("expected old Room");
    };
    let Value::Bytes(old_buf) = vm.globals()["m0::shared_bytes"].clone() else {
        panic!("expected old bytes");
    };
    let Value::Json(old_doc) = vm.globals()["m0::shared_doc"].clone() else {
        panic!("expected old JSON");
    };

    vm.load(rechecked(V2), true).unwrap();
    assert_eq!(vm.reload_count, 1);
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "18\n41\n\n120\n51\n");
    let (Value::Obj(room), Value::Obj(alias)) =
        (&vm.globals()["m0::room"], &vm.globals()["m0::alias"])
    else {
        panic!("expected migrated Room and alias");
    };
    assert!(Rc::ptr_eq(room, alias));
    assert!(!Rc::ptr_eq(room, &old_room));
    assert!(room.borrow().get("retired").is_none());
    assert!(matches!(
        old_room.borrow().get("retired"),
        Some(Value::Int(89))
    ));
    assert_eq!(&*old_buf.borrow(), b"abc");
    assert_eq!(old_doc.borrow()[0].as_i64(), Some(7));

    let reordered = V2.replace(
        "    @WangField(id = 6) label: string;\n    @WangField(id = 3) raw: bytes;",
        "    @WangField(id = 3) raw: bytes;\n    @WangField(id = 6) label: string;",
    );
    assert_ne!(V2, reordered);
    vm.load(rechecked(&reordered), true).unwrap();
    assert_eq!(vm.reload_count, 2);
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "18\n41\n\n120\n51\n");
}

#[test]
fn failed_compatible_candidate_does_not_write_through_renamed_fields() {
    let mut vm = Vm::new(BufferHost::new());
    let v1 = checked(V1);
    vm.load(v1.clone(), false).unwrap();
    let candidate = format!(
        r#"{V2}
fn initialize() -> int {{
    room.raw.Set(0, 120);
    room.payload.Set("0", Json.FromI64(51));
    Panic("candidate initialization failed");
    return 0;
}}
var invoke: int = initialize();
"#
    );
    let err = vm.load(checked(&candidate), true).unwrap_err();
    assert!(
        err[0].message.contains("candidate initialization failed"),
        "{err:?}"
    );
    assert!(Arc::ptr_eq(vm.project().unwrap(), &v1));
    assert_eq!(vm.reload_count, 0);
    assert_eq!(vm.run().unwrap(), 0);
    assert_eq!(vm.host().take_out(), "18\n");
    let Value::Bytes(old_buf) = &vm.globals()["m0::shared_bytes"] else {
        panic!("expected old bytes");
    };
    let Value::Json(old_doc) = &vm.globals()["m0::shared_doc"] else {
        panic!("expected old JSON");
    };
    assert_eq!(&*old_buf.borrow(), b"abc");
    assert_eq!(old_doc.borrow()[0].as_i64(), Some(7));
}

#[test]
fn incompatible_transitions_are_checked_before_init_even_without_live_instances() {
    let installed = r#"
@WangSchema(id = "stable.room", version = 2)
@WangReservedField(id = 2)
@WangReservedField(id = 90)
class Room { @WangField(id = 1) life: int; }
fn main() { Io.Println("still serving"); }
"#;
    let old = checked(installed);
    let mut vm = Vm::new(BufferHost::new());
    vm.load(old.clone(), false).unwrap();
    assert!(vm.globals().is_empty());

    let cases = [
        (
            installed.replace("version = 2", "version = 1"),
            "version downgraded",
        ),
        (
            installed.replace("@WangReservedField(id = 2)", ""),
            "reserved field id 2 was removed",
        ),
        (
            installed
                .replace("version = 2", "version = 3")
                .replace("@WangReservedField(id = 2)", "")
                .replace(
                    "life: int;",
                    "life: int; @WangField(id = 2) reused: string;",
                ),
            "reserved field id 2 was reused",
        ),
        (
            installed.replace("life: int", "health: int"),
            "without increasing version",
        ),
        (
            installed.replace("life: int", "life: int32"),
            "changed type",
        ),
        (
            installed.replace("stable.room", "new.room"),
            "schema id changed",
        ),
        (
            installed.replace("class Room", "class RenamedRoom"),
            "removed or renamed",
        ),
        (
            installed.replace("@WangField(id = 1) life: int;", ""),
            "must be reserved",
        ),
        (
            "class Room { life: int; }\nfn main() {}".to_string(),
            "marked and unmarked",
        ),
        ("fn main() {}".to_string(), "removed or renamed"),
    ];
    for (candidate, expected) in cases {
        let candidate = format!(
            r#"{candidate}
fn initialize() -> int {{ Io.Println("candidate ran"); return 0; }}
var probe: int = initialize();
"#
        );
        let err = vm.load(checked(&candidate), true).unwrap_err();
        assert_eq!(
            err[0].code.as_deref(),
            Some("E_HOT_SCHEMA_INCOMPATIBLE"),
            "{err:?}"
        );
        assert!(
            err[0].message.contains(expected),
            "expected {expected}: {err:?}"
        );
        assert!(
            vm.host().take_out().is_empty(),
            "candidate ran on preflight failure"
        );
        assert!(Arc::ptr_eq(vm.project().unwrap(), &old));
        assert_eq!(vm.reload_count, 0);
        assert_eq!(vm.run().unwrap(), 0);
        assert_eq!(vm.host().take_out(), "still serving\n");
    }

    // A non-preserving load deliberately starts a new schema history.
    vm.load(
        checked(&installed.replace("version = 2", "version = 1")),
        false,
    )
    .unwrap();
    assert_eq!(vm.reload_count, 1);

    let mut legacy = Vm::new(BufferHost::new());
    legacy
        .load(checked("class Room { life: int; } fn main() {}"), false)
        .unwrap();
    let err = legacy.load(checked(installed), true).unwrap_err();
    assert!(err[0].message.contains("marked and unmarked"));
}

#[test]
fn ordinary_check_rejects_invalid_schema_declarations() {
    let header = r#"@WangSchema(id = "room", version = 1)"#;
    let field = "@WangField(id = 1) life: int;";
    let cases = [
        (
            format!("{header} class Room {{ life: int; }}"),
            "requires @WangField",
        ),
        (
            format!("{header} class Room {{ {field} @WangField(id = 1) other: int; }}"),
            "duplicate field id 1",
        ),
        (
            format!("{header} @WangReservedField(id = 1) class Room {{ {field} }}"),
            "field id 1 is reserved",
        ),
        (
            format!(
                "{header} @WangReservedField(id = 5) @WangReservedField(id = 5) class Room {{}}"
            ),
            "duplicate reserved field id 5",
        ),
        (
            format!("{header} class Room {{ @WangField(id = 1.0) life: int; }}"),
            "positive uint32 id",
        ),
        (
            format!("{header} class Room {{ @WangField(id = 0) life: int; }}"),
            "positive uint32 id",
        ),
        (
            format!("{header} class Room {{ @WangField(id = 4294967296) life: int; }}"),
            "positive uint32 id",
        ),
        (
            format!("{header} class Room {{ @WangField(1) life: int; }}"),
            "positive uint32 id",
        ),
        (
            format!("{header} class Room {{ @WangField(id = 1, extra = 2) life: int; }}"),
            "positive uint32 id",
        ),
        (
            format!("{header} class Room {{ @WangField(id = 1) {field} }}"),
            "duplicate @WangField",
        ),
        (
            format!("{header} {header} class Room {{ {field} }}"),
            "duplicate @WangSchema",
        ),
        (
            format!("{header} class Room {{}} {header} class Other {{}}"),
            "duplicate hot schema id",
        ),
        (
            format!("{header} class Room {{ @WangField(id = 1) data: any; }}"),
            "unsupported hot schema field type",
        ),
        (
            format!("{header} struct Room {{ @WangField(id = 1) life: int32; }}"),
            "nongeneric classes",
        ),
        (
            format!("{header} class Room<T> {{ {field} }}"),
            "nongeneric classes",
        ),
        (format!("class Room {{ {field} }}"), "unmarked type"),
        (
            format!("{header} class Room {{ @WangReservedField(id = 5) {field} }}"),
            "belongs on the class",
        ),
        (
            "@WangReservedField(id = 1) class Room {}".to_string(),
            "requires @WangSchema",
        ),
        (
            format!("{header} fn other() {{}}"),
            "class hot schema declaration",
        ),
        (
            r#"@WangSchema(id = "bad id", version = 1) class Room {}"#.to_string(),
            "ASCII",
        ),
        (
            r#"@WangSchema(id = "room", id = "other") class Room {}"#.to_string(),
            "requires an id string",
        ),
        (
            r#"@WangSchema(id = "room", version = 0) class Room {}"#.to_string(),
            "positive uint32 version",
        ),
    ];
    for (source, message) in cases {
        let diagnostics = check(&format!("{source}\nfn main() {{}}")).unwrap_err();
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.code.as_deref() == Some("E_HOT_SCHEMA_INVALID")
                    && diagnostic.message.contains(message)
                    && diagnostic.file.is_some()
            }),
            "expected {message} for {source}: {diagnostics:?}"
        );
    }
}
