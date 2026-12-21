//! Valid calls through the public C surface. Inspect both strings before
//! another call on the issuing engine, never an expired host-side pointer.
use std::ffi::c_void;
use std::ptr;
use wang_embed::*;

struct Engine(*mut WangEngine);

impl Engine {
    fn new() -> Self {
        let raw = wang_embed_engine(&WangConfig::default());
        assert!(!raw.is_null());
        Self(raw)
    }

    fn next(&self, handle: u64, cursor: &mut usize) -> (WangValue, WangValue) {
        let (mut key, mut item) = (WangValue::default(), WangValue::default());
        let before = *cursor;
        assert_eq!(
            wang_embed_value_next(self.0, handle, cursor, &mut key, &mut item),
            WangStatus::Ok.as_i32()
        );
        assert_eq!(*cursor, before + 1);
        (key, item)
    }

    fn check_end_and_release(&self, handle: u64, mut cursor: usize) {
        let (mut key, mut item) = (integer(11), integer(22));
        let before = cursor;
        assert_eq!(
            wang_embed_value_next(self.0, handle, &mut cursor, &mut key, &mut item),
            WangStatus::Invalid.as_i32()
        );
        assert_eq!(cursor, before);
        assert!(is_integer(&key, 11) && is_integer(&item, 22));
        assert_eq!(
            wang_embed_value_release(self.0, handle),
            WangStatus::Ok.as_i32()
        );
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

fn text(s: &str) -> WangValue {
    WangValue {
        kind: WangValueKind::Str as i32,
        s: s.as_ptr().cast(),
        s_len: s.len(),
        ..Default::default()
    }
}

fn integer(i: i64) -> WangValue {
    WangValue {
        kind: WangValueKind::Int as i32,
        i,
        ..Default::default()
    }
}

fn is_integer(v: &WangValue, n: i64) -> bool {
    v.kind == WangValueKind::Int as i32 && v.i == n
}

fn is_text(v: &WangValue, expected: &str) -> bool {
    if v.kind != WangValueKind::Str as i32 || v.s_len != expected.len() {
        return false;
    }
    if expected.is_empty() {
        return true;
    }
    if v.s.is_null() {
        return false;
    }
    // SAFETY: only used on successful, live outputs or during the callback.
    let bytes = unsafe { std::slice::from_raw_parts(v.s.cast::<u8>(), v.s_len) };
    bytes == expected.as_bytes()
}

const FIRST: &str = "标识\0左";
const SECOND: &str = "另一条 UTF-8 字符串 / かな / embedded\0NUL / cargo";
const LAST: &str = "🌱";

#[test]
fn iterator_map_and_object_keep_both_strings_per_engine() {
    let left = Engine::new();
    let right = Engine::new();
    let (mut map, mut object) = (0, 0);
    assert_eq!(
        wang_embed_value_new_map(left.0, &mut map),
        WangStatus::Ok.as_i32()
    );
    assert_eq!(
        wang_embed_value_new_obj(right.0, b"View".as_ptr().cast(), 4, &mut object),
        WangStatus::Ok.as_i32()
    );
    for (engine, handle, key, value) in [
        (&left, map, FIRST, SECOND),
        (&right, object, "caption", LAST),
    ] {
        assert_ne!(handle, 0);
        assert_eq!(
            wang_embed_value_set_key(
                engine.0,
                handle,
                key.as_ptr().cast(),
                key.len(),
                &text(value)
            ),
            WangStatus::Ok.as_i32()
        );
    }
    let (mut a, mut b) = (0, 0);
    let (key, item) = left.next(map, &mut a);
    let (field, value) = right.next(object, &mut b);
    assert!(is_text(&field, "caption") && is_text(&value, LAST));
    assert!(is_text(&key, FIRST) && is_text(&item, SECOND));
    left.check_end_and_release(map, a);
    right.check_end_and_release(object, b);
}

#[test]
fn iterator_list_keeps_the_ordinal_beside_empty_and_nonempty_strings() {
    let engine = Engine::new();
    let mut list = 0;
    assert_eq!(
        wang_embed_value_new_list(engine.0, &mut list),
        WangStatus::Ok.as_i32()
    );
    assert_ne!(list, 0);
    let data = [SECOND, "", FIRST];
    for value in data {
        assert_eq!(
            wang_embed_value_push(engine.0, list, &text(value)),
            WangStatus::Ok.as_i32()
        );
    }
    let mut cursor = 0;
    for (index, value) in data.iter().enumerate() {
        let (key, item) = engine.next(list, &mut cursor);
        assert!(is_text(&key, &index.to_string()) && is_text(&item, value));
    }
    engine.check_end_and_release(list, cursor);
}

extern "C" fn pick(
    _user: *mut c_void,
    args: *const WangValue,
    count: usize,
    out: *mut WangValue,
) -> i32 {
    if count != 4 || args.is_null() || out.is_null() {
        return WangStatus::Invalid.as_i32();
    }
    // SAFETY: the registered host receives four arguments and a live output.
    let args = unsafe { std::slice::from_raw_parts(args, 4) };
    if !is_text(&args[3], LAST) || !is_text(&args[2], SECOND) || !is_text(&args[0], FIRST) {
        return WangStatus::Invalid.as_i32();
    }
    let index = if is_integer(&args[1], 0) {
        0
    } else if is_integer(&args[1], 1) {
        2
    } else {
        return WangStatus::Invalid.as_i32();
    };
    // SAFETY: returning an input view is valid until the engine copies it.
    unsafe { *out = args[index] };
    WangStatus::Ok.as_i32()
}

#[test]
fn callback_string_arguments_and_echo_are_live_through_conversion() {
    let engine = Engine::new();
    let source = "extern fn pick(a:string, which:int64, b:string, c:string) -> string;
        fn relay(a:string, which:int64, b:string, c:string) -> string {
            return pick(a, which, b, c);
        }";
    assert_eq!(
        wang_embed_register_host_fn(
            engine.0,
            b"pick".as_ptr().cast(),
            4,
            Some(pick),
            ptr::null_mut()
        ),
        WangStatus::Ok.as_i32()
    );
    assert_eq!(
        wang_embed_eval(
            engine.0,
            source.as_ptr().cast(),
            source.len(),
            ptr::null_mut()
        ),
        WangStatus::Ok.as_i32()
    );
    for (which, expected) in [(0, Some(FIRST)), (2, None), (1, Some(SECOND))] {
        let args = [text(FIRST), integer(which), text(SECOND), text(LAST)];
        let mut out = integer(41);
        let status = wang_embed_call(
            engine.0,
            ptr::null(),
            0,
            b"relay".as_ptr().cast(),
            5,
            args.as_ptr(),
            args.len(),
            &mut out,
        );
        if let Some(expected) = expected {
            assert_eq!(status, WangStatus::Ok.as_i32());
            assert!(is_text(&out, expected));
        } else {
            assert_eq!(status, WangStatus::Runtime.as_i32());
            assert!(is_integer(&out, 41));
        }
    }
}
