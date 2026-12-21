//! Current code must not borrow a retired class graph from a C-owned handle.
use std::ptr;
use wang_core::{driver::build_sources, wanglib, Build};
use wang_embed::*;

fn archive(source: &str) -> Vec<u8> {
    let program = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    wanglib::encode_for(
        &Build::from_checked(program, ".".into(), "frame", "1"),
        "server",
    )
    .unwrap()
}

fn signed(i: i64) -> WangValue {
    WangValue {
        kind: WangValueKind::Int as i32,
        i,
        ..Default::default()
    }
}

fn token(u: u64) -> WangValue {
    WangValue {
        kind: WangValueKind::Handle as i32,
        u,
        ..Default::default()
    }
}

struct Engine(*mut WangEngine);
impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

impl Engine {
    fn call(&self, name: &str, args: &[WangValue], status: WangStatus) -> WangValue {
        let mut out = signed(-71);
        assert_eq!(
            wang_embed_call(
                self.0,
                ptr::null(),
                0,
                name.as_ptr().cast(),
                name.len(),
                args.as_ptr(),
                args.len(),
                &mut out,
            ),
            status.as_i32(),
            "{name}"
        );
        if status != WangStatus::Ok {
            assert_eq!((out.kind, out.i), (WangValueKind::Int as i32, -71));
        }
        out
    }

    fn reload(&self, image: &[u8], status: WangStatus) {
        assert_eq!(
            wang_embed_hot_reload(self.0, image.as_ptr(), image.len()),
            status.as_i32()
        );
    }

    fn child(&self, parent: u64) -> u64 {
        let mut child = 0;
        assert_eq!(
            unsafe { wang_embed_value_retain_index(self.0, parent, 0, &mut child) },
            0
        );
        assert_ne!(child, 0);
        child
    }
}

#[test]
fn retained_c_values_never_launder_an_old_graph_into_committed_code() {
    let first = r#"
        class Item { score: int; }
        hot var hits: int = 10;
        fn bundle() -> List<Item> {
            let items: List<Item> = List.New();
            items.Push(new Item { score: 7 });
            return items;
        }
        fn consume(item: Item) -> int { hits += 1; return hits + item.score; }
        fn erased(value: any) -> int { hits += 100; return hits; }
        fn current() -> int { return hits; }
    "#;
    let wrong = r#"hot var hits: bool = false; fn current() -> int { return 999; }"#;
    let next = first
        .replace("score: int;", "score: int; bonus: int;")
        .replace("score: 7", "score: 40, bonus: 2")
        .replace("hits: int = 10", "hits: int = 999");
    let config = WangConfig::default();
    let engine = Engine(wang_embed_engine(&config));
    assert!(!engine.0.is_null());
    let image = archive(first);
    assert_eq!(
        wang_embed_load_bytecode(engine.0, image.as_ptr(), image.len()),
        0
    );
    let bundle = engine.call("bundle", &[], WangStatus::Ok);
    assert_eq!(bundle.kind, WangValueKind::Array as i32);
    let old_parent = wang_embed_result_handle(engine.0);
    let old_child = engine.child(old_parent);
    assert_eq!(
        engine
            .call("consume", &[token(old_child)], WangStatus::Ok)
            .i,
        18
    );

    engine.reload(&archive(wrong), WangStatus::Runtime);
    assert_eq!(
        engine
            .call("consume", &[token(old_child)], WangStatus::Ok)
            .i,
        19
    );
    engine.reload(&archive(&next), WangStatus::Ok);

    // Retention after publication is not a new origin, including aliases
    // projected from a parent that the client already owned.
    let historical = engine.child(old_parent);
    let mut old_score = signed(-71);
    assert_eq!(
        wang_embed_value_get_key(
            engine.0,
            historical,
            b"score".as_ptr().cast(),
            5,
            &mut old_score
        ),
        0
    );
    assert_eq!(old_score.i, 7);
    engine.call("consume", &[token(old_child)], WangStatus::Invalid);
    engine.call("erased", &[token(historical)], WangStatus::Invalid);

    engine.call("bundle", &[], WangStatus::Ok);
    let current_parent = wang_embed_result_handle(engine.0);
    let current_child = engine.child(current_parent);
    assert_eq!(
        wang_embed_value_push(engine.0, current_parent, &token(historical)),
        WangStatus::Invalid.as_i32()
    );
    let mut len = 0;
    assert_eq!(wang_embed_value_len(engine.0, current_parent, &mut len), 0);
    assert_eq!(len, 1);
    assert_eq!(engine.call("current", &[], WangStatus::Ok).i, 12);
    assert_eq!(
        engine
            .call("consume", &[token(current_child)], WangStatus::Ok)
            .i,
        53
    );
    assert_eq!(
        wang_embed_value_push(engine.0, current_parent, &token(current_child)),
        0
    );
    for live in [
        old_parent,
        old_child,
        historical,
        current_parent,
        current_child,
    ] {
        assert_eq!(wang_embed_value_release(engine.0, live), 0);
    }
}
