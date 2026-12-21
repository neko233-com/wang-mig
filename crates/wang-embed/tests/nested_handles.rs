//! Exercise the C exports on serially owned live engines. The only Rust-side
//! observation is a count of outstanding registry entries between calls.
use std::ptr;
use wang_embed::*;

struct Engine(*mut WangEngine);

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

impl Engine {
    fn new() -> Self {
        let raw = wang_embed_engine(&WangConfig::default());
        assert!(!raw.is_null());
        Self(raw)
    }

    fn eval(&self, source: &str) {
        assert_eq!(
            wang_embed_eval(self.0, source.as_ptr().cast(), source.len(), ptr::null_mut()),
            0
        );
    }

    fn call(&self, name: &str, args: &[WangValue]) -> WangValue {
        let mut out = WangValue::default();
        assert_eq!(
            wang_embed_call(
                self.0, ptr::null(), 0, name.as_ptr().cast(), name.len(),
                args.as_ptr(), args.len(), &mut out,
            ),
            0
        );
        out
    }

    fn live(&self) -> usize {
        // SAFETY: exclusive owner, no call or callback is in progress.
        unsafe { (*self.0).values_live() }
    }

    fn release(&self, token: u64) {
        assert_eq!(wang_embed_value_release(self.0, token), 0);
    }

    fn at(&self, parent: u64, index: usize, status: WangStatus) -> u64 {
        assert_ne!(parent, 0);
        let mut out = parent;
        // SAFETY: this live engine and the distinct writable slot are idle.
        let rc = unsafe { wang_embed_value_retain_index(self.0, parent, index, &mut out) };
        assert_eq!(rc, status.as_i32());
        if status == WangStatus::Ok {
            assert_ne!(out, 0);
            assert_ne!(out, parent);
        } else {
            assert_eq!(out, parent);
        }
        out
    }

    fn key(&self, parent: u64, name: &str, status: WangStatus) -> u64 {
        assert!(!name.is_empty());
        assert_ne!(parent, 0);
        let mut out = parent;
        // SAFETY: a complete sized key, separate output and idle live engine.
        let rc = unsafe {
            wang_embed_value_retain_key(self.0, parent, name.as_ptr().cast(), name.len(), &mut out)
        };
        assert_eq!(rc, status.as_i32());
        if status == WangStatus::Ok {
            assert_ne!(out, 0);
            assert_ne!(out, parent);
        } else {
            assert_eq!(out, parent);
        }
        out
    }

    fn first(&self, token: u64) -> i64 {
        let mut out = WangValue::default();
        assert_eq!(wang_embed_value_get_index(self.0, token, 0, &mut out), 0);
        assert_eq!(out.kind, WangValueKind::Int as i32);
        out.i
    }
}

fn handle(u: u64) -> WangValue {
    WangValue { kind: WangValueKind::Handle as i32, u, ..Default::default() }
}

fn integer(i: i64) -> WangValue {
    WangValue { kind: WangValueKind::Int as i32, i, ..Default::default() }
}

#[test]
fn nested_wang_inventory_shares_cells_not_slots() {
    let e = Engine::new();
    e.eval(r#"
        class Hero { bag: List<int>; hp: int8; readonly badge: int32; }
        fn party() -> List<Hero> {
            let items: List<int> = List.New();
            items.Push(21);
            let heroes: List<Hero> = List.New();
            heroes.Push(new Hero { bag: items, hp: 21, badge: 7 });
            return heroes;
        }
        fn equipped(hero: Hero) -> int { return hero.bag.Get(0); }
        fn score(hero: Hero) -> int8 { return hero.hp; }
        fn item(items: List<int>) -> int { return items.Get(0); }
    "#);
    assert_eq!(e.call("party", &[]).kind, WangValueKind::Array as i32);
    let party = wang_embed_result_handle(e.0);
    let mut view = WangValue::default();
    let mut key = WangValue::default();
    let mut cursor = 0;
    assert_eq!(wang_embed_value_get_index(e.0, party, 0, &mut view), 0);
    assert_eq!(view.kind, WangValueKind::Obj as i32);
    assert_eq!(wang_embed_value_next(e.0, party, &mut cursor, &mut key, &mut view), 0);
    assert_eq!(cursor, 1);
    assert_eq!(e.live(), 1);

    let hero = e.at(party, 0, WangStatus::Ok);
    let name = b"bag".as_ptr().cast();
    assert_eq!(wang_embed_value_get_key(e.0, hero, name, 3, &mut view), 0);
    assert_eq!(view.kind, WangValueKind::Array as i32);
    assert_eq!(e.live(), 2);
    let bag = e.key(hero, "bag", WangStatus::Ok);
    let alias = e.key(hero, "bag", WangStatus::Ok);
    assert_ne!(alias, bag);
    assert_eq!(e.live(), 4);
    assert_eq!(wang_embed_result_handle(e.0), party);

    let set = |name: &str, item: &WangValue| {
        wang_embed_value_set_key(e.0, hero, name.as_ptr().cast(), name.len(), item)
    };
    let read = |name: &str, expected| {
        let mut field = integer(-91);
        assert_eq!(wang_embed_value_get_key(
            e.0, hero, name.as_ptr().cast(), name.len(), &mut field,
        ), 0);
        assert_eq!((field.kind, field.i), (WangValueKind::Int as i32, expected));
    };
    read("hp", 21);
    assert_eq!(set("hp", &integer(42)), 0);
    read("hp", 42);
    let flag = WangValue { kind: WangValueKind::Bool as i32, i: 1, ..Default::default() };
    for (name, item) in [("hp", flag), ("hp", integer(128)), ("badge", integer(23))] {
        assert_eq!(set(name, &item), WangStatus::Invalid.as_i32(), "{name}");
        read("hp", 42);
        read("badge", 7);
        assert_eq!(e.live(), 4);
        assert_eq!(wang_embed_result_handle(e.0), party);
    }

    e.release(party);
    assert_eq!(e.call("score", &[handle(hero)]).i, 42);
    assert_eq!(wang_embed_value_set_index(e.0, bag, 0, &integer(37)), 0);
    assert_eq!(e.first(alias), 37);
    assert_eq!(e.call("equipped", &[handle(hero)]).i, 37);
    let mut replacement = 0;
    assert_eq!(wang_embed_value_new_list(e.0, &mut replacement), 0);
    assert_eq!(wang_embed_value_push(e.0, replacement, &integer(99)), 0);
    assert_eq!(wang_embed_value_set_key(e.0, hero, name, 3, &handle(replacement)), 0);
    e.release(replacement);
    let current = e.key(hero, "bag", WangStatus::Ok);
    assert_eq!(wang_embed_result_handle(e.0), 0);
    assert_eq!(e.call("equipped", &[handle(hero)]).i, 99);
    e.release(hero);
    e.release(bag);
    assert_eq!(e.live(), 2);
    assert_eq!(e.call("item", &[handle(alias)]).i, 37);
    assert_eq!(e.first(current), 99);
    e.release(alias);
    e.release(current);
    assert_eq!(e.live(), 0);
}

#[test]
fn checked_embed_class_slots_preserve_nominal_and_explicit_write_contract() {
    let e = Engine::new();
    e.eval(r#"
        interface Reader { fn Points() -> int64; }
        class Actor implements Reader {
            value: int64;
            fn Points() -> int64 { return self.value; }
        }
        class Display { value: int64; }
        class Holder {
            direct: Actor;
            view: Reader;
            readonly fixed: Actor;
            enabled: Option<bool>;
        }
        fn holder() -> Holder {
            let original = new Actor { value: 7 };
            return new Holder {
                direct: original, view: original, fixed: original, enabled: Option.Some(true)
            };
        }
        fn replacement() -> Actor { return new Actor { value: 42 }; }
        fn display() -> Display { return new Display { value: 9 }; }
        fn score(cell: Holder) -> int64 {
            let enabled: int64 = match (cell.enabled) {
                Option.Some(value) if (value) => 100,
                Option.Some(_) => 0,
                Option.None() => 0,
            };
            return cell.direct.value * 1000 + cell.view.Points() * 10 + cell.fixed.value + enabled;
        }
    "#);
    assert_eq!(e.call("holder", &[]).kind, WangValueKind::Obj as i32);
    let holder = wang_embed_result_handle(e.0);
    assert_ne!(holder, 0);
    assert_eq!(e.call("score", &[handle(holder)]).i, 7177);

    assert_eq!(e.call("replacement", &[]).kind, WangValueKind::Obj as i32);
    let replacement = wang_embed_result_handle(e.0);
    assert_eq!(e.call("display", &[]).kind, WangValueKind::Obj as i32);
    let display = wang_embed_result_handle(e.0);
    assert_ne!(replacement, 0);
    assert_ne!(display, 0);
    assert_eq!(e.live(), 3);
    let set = |field: &str, value: &WangValue| {
        wang_embed_value_set_key(e.0, holder, field.as_ptr().cast(), field.len(), value)
    };
    assert_eq!(set("direct", &handle(replacement)), WangStatus::Ok.as_i32());
    assert_eq!(set("view", &handle(replacement)), WangStatus::Ok.as_i32());
    assert_eq!(wang_embed_result_handle(e.0), display);

    let flag = WangValue { kind: WangValueKind::Bool as i32, i: 0, ..Default::default() };
    for (field, item, status) in [
        ("direct", handle(display), WangStatus::Invalid),
        ("view", handle(display), WangStatus::Invalid),
        ("fixed", handle(replacement), WangStatus::Invalid),
        ("enabled", flag, WangStatus::UnsupportedValue),
    ] {
        assert_eq!(set(field, &item), status.as_i32(), "{field}");
        assert_eq!(wang_embed_result_handle(e.0), display);
        assert_eq!(e.live(), 3);
    }
    assert_eq!(e.call("score", &[handle(holder)]).i, 42527);
    for token in [display, replacement, holder] { e.release(token); }
    assert_eq!(e.live(), 0);
}

#[test]
fn released_result_handle_is_not_republished() {
    let e = Engine::new();
    e.eval("fn item() -> List<int> { let out: List<int> = List.New(); out.Push(37); return out; }");
    e.call("item", &[]);
    let older = wang_embed_result_handle(e.0);
    e.call("item", &[]);
    let still_owned = wang_embed_result_handle(e.0);
    e.call("item", &[]);
    let current = wang_embed_result_handle(e.0);
    assert_ne!(older, 0);
    assert_ne!(still_owned, 0);
    assert_ne!(current, 0);
    assert_ne!(older, current);
    assert_ne!(older, still_owned);
    assert_ne!(current, still_owned);

    e.release(older);
    assert_eq!(wang_embed_result_handle(e.0), current);
    assert_eq!(
        wang_embed_value_release(e.0, older),
        WangStatus::StaleHandle.as_i32()
    );
    assert_eq!(wang_embed_result_handle(e.0), current);
    assert_eq!(e.first(current), 37);

    e.release(current);
    assert_eq!(wang_embed_result_handle(e.0), 0);
    assert_eq!(e.live(), 1);
    assert_eq!(e.first(still_owned), 37);
    e.release(still_owned);
    assert_eq!(wang_embed_result_handle(e.0), 0);
    assert_eq!(e.live(), 0);
}

#[test]
fn class_collection_fields_survive_owner_release() {
    let e = Engine::new();
    e.eval(r#"
        class Loadout {
            stats: Map<string, int>;
            badges: Set<int>;
            waiting: Queue<int>;
        }
        fn gear() -> Loadout {
            let stats: Map<string, int> = Map.New();
            let badges: Set<int> = Set.New();
            let waiting: Queue<int> = Queue.New();
            stats.Set("hp", 64);
            badges.Add(8);
            waiting.Enqueue(3);
            return new Loadout { stats: stats, badges: badges, waiting: waiting };
        }
    "#);
    assert_eq!(e.call("gear", &[]).kind, WangValueKind::Obj as i32);
    let owner = wang_embed_result_handle(e.0);
    let stats = e.key(owner, "stats", WangStatus::Ok);
    let badges = e.key(owner, "badges", WangStatus::Ok);
    let waiting = e.key(owner, "waiting", WangStatus::Ok);
    e.release(owner);
    let mut hp = WangValue::default();
    assert_eq!(wang_embed_value_get_key(e.0, stats, b"hp".as_ptr().cast(), 2, &mut hp), 0);
    assert_eq!((hp.kind, hp.i), (WangValueKind::Int as i32, 64));
    assert_eq!(e.first(badges), 8);
    assert_eq!(e.first(waiting), 3);
    for child in [stats, badges, waiting] {
        e.release(child);
    }
    assert_eq!(e.live(), 0);
}

#[test]
fn map_keys_distinguish_sized_text_c_strings_and_empty_keys() {
    let e = Engine::new();
    let mut map = 0;
    assert_eq!(wang_embed_value_new_map(e.0, &mut map), 0);
    for (key, n) in [("a\0甲", 11), ("a", 22), ("", 33)] {
        let mut list = 0;
        assert_eq!(wang_embed_value_new_list(e.0, &mut list), 0);
        assert_eq!(wang_embed_value_push(e.0, list, &integer(n)), 0);
        let data = if key.is_empty() { ptr::null() } else { key.as_ptr().cast() };
        assert_eq!(wang_embed_value_set_key(e.0, map, data, key.len(), &handle(list)), 0);
        e.release(list);
    }
    assert_eq!(e.live(), 1);
    let sized = e.key(map, "a\0甲", WangStatus::Ok);
    let (mut terminated, mut empty) = (0, 0);
    // SAFETY: valid terminated input or the explicit NULL+0 empty key.
    // The writable outputs are disjoint from the inputs and the live engine.
    unsafe {
        assert_eq!(
            wang_embed_value_retain_key(e.0, map, b"a\0".as_ptr().cast(), 0, &mut terminated),
            0
        );
        assert_eq!(wang_embed_value_retain_key(e.0, map, ptr::null(), 0, &mut empty), 0);
    }
    e.release(map);
    for (token, expected) in [(sized, 11), (terminated, 22), (empty, 33)] {
        assert_eq!(e.first(token), expected);
        e.release(token);
    }
    assert_eq!(e.live(), 0);
}

#[test]
fn refused_children_preserve_ownership_and_issued_tokens_are_independent() {
    let e = Engine::new();
    let other = Engine::new();
    e.eval(r#"
        fn rows() -> [[int]] { return [[42]]; }
        fn documents() -> List<json> {
            let docs: List<json> = List.New();
            docs.Push(Json.Array());
            return docs;
        }
    "#);
    e.call("documents", &[]);
    let docs = wang_embed_result_handle(e.0);
    e.at(docs, 0, WangStatus::UnsupportedValue);
    e.release(docs);
    e.call("rows", &[]);
    let rows = wang_embed_result_handle(e.0);
    let row = e.at(rows, 0, WangStatus::Ok);
    let mut map = 0;
    assert_eq!(wang_embed_value_new_map(e.0, &mut map), 0);
    assert_eq!(wang_embed_value_set_key(e.0, map, b"n".as_ptr().cast(), 1, &integer(3)), 0);
    e.key(map, "n", WangStatus::UnsupportedValue);
    e.key(map, "missing", WangStatus::Invalid);
    e.at(row, 0, WangStatus::UnsupportedValue);
    e.at(rows, 1, WangStatus::Invalid);
    e.at(map, 0, WangStatus::Invalid);
    e.key(rows, "n", WangStatus::Invalid);
    other.at(rows, 0, WangStatus::StaleHandle);
    other.key(map, "n", WangStatus::StaleHandle);
    assert_eq!(wang_embed_value_release(other.0, row), WangStatus::StaleHandle.as_i32());
    assert_eq!(other.live(), 0);
    assert_eq!(e.live(), 3);
    assert_eq!(wang_embed_result_handle(e.0), rows);

    for _ in 0..64 {
        let temporary = e.at(rows, 0, WangStatus::Ok);
        assert_eq!(e.live(), 4);
        e.release(temporary);
        assert_eq!(e.live(), 3);
    }
    e.release(rows);
    e.release(map);
    e.key(map, "n", WangStatus::StaleHandle);
    e.at(rows, 0, WangStatus::StaleHandle);
    assert_eq!(e.first(row), 42);
    e.release(row);
    assert_eq!(wang_embed_value_release(e.0, row), WangStatus::StaleHandle.as_i32());
    assert_eq!(e.live(), 0);
}

#[test]
fn host_set_writes_preserve_wang_uniqueness_and_ordinal_order() {
    let e = Engine::new();
    e.eval(r#"
        fn badges() -> Set<int> {
            let values: Set<int> = Set.New();
            values.Add(8);
            values.Add(13);
            return values;
        }
        fn remove_once(values: Set<int>) -> bool {
            return values.Remove(8) && !values.Has(8);
        }
    "#);
    assert_eq!(e.call("badges", &[]).kind, WangValueKind::Array as i32);
    let set = wang_embed_result_handle(e.0);
    assert_ne!(set, 0);
    let at = |index, expected| {
        let mut out = WangValue::default();
        assert_eq!(wang_embed_value_get_index(e.0, set, index, &mut out), 0);
        assert_eq!((out.kind, out.i), (WangValueKind::Int as i32, expected));
    };
    let len = |expected| {
        let mut out = usize::MAX;
        assert_eq!(wang_embed_value_len(e.0, set, &mut out), 0);
        assert_eq!(out, expected);
    };

    assert_eq!(wang_embed_value_push(e.0, set, &integer(8)), 0);
    assert_eq!(wang_embed_value_push(e.0, set, &integer(21)), 0);
    assert_eq!(wang_embed_value_set_index(e.0, set, 1, &integer(13)), 0);
    assert_eq!(
        wang_embed_value_set_index(e.0, set, 1, &integer(8)),
        WangStatus::Invalid.as_i32()
    );
    len(3);
    at(0, 8);
    at(1, 13);
    at(2, 21);

    assert_eq!(wang_embed_value_set_index(e.0, set, 1, &integer(34)), 0);
    at(1, 34);
    let result = e.call("remove_once", &[handle(set)]);
    assert_eq!((result.kind, result.i), (WangValueKind::Bool as i32, 1));
    len(2);
    at(0, 34);
    at(1, 21);
    e.release(set);
    assert_eq!(e.live(), 0);
}
