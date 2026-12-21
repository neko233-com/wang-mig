//! Ordinary scalar module dispatch through the exported host lifecycle.

use std::{cell::RefCell, ffi::c_void, ptr::null, slice};
use wang_core::{
    driver::{Build, build_sources},
    wanglib,
};
use wang_embed::{
    WangConfig, WangEngine, WangError, WangStatus, WangValue, WangValueKind, wang_embed_call,
    wang_embed_engine, wang_embed_load_bytecode, wang_embed_shutdown,
};

type Diagnostics = RefCell<Vec<(i32, String)>>;

struct Engine(*mut WangEngine, Box<Diagnostics>);

extern "C" fn capture_error(user: *mut c_void, error: *const WangError) {
    // The engine synchronously calls the callback while both the diagnostic
    // bytes and the owning test engine's diagnostics buffer remain live.
    let diagnostics = unsafe { &*user.cast::<Diagnostics>() };
    let error = unsafe { &*error };
    let message = unsafe { slice::from_raw_parts(error.message.cast::<u8>(), error.message_len) };
    diagnostics.borrow_mut().push((error.code, String::from_utf8_lossy(message).into_owned()));
}

impl Drop for Engine {
    fn drop(&mut self) {
        wang_embed_shutdown(self.0);
    }
}

fn int(value: i64) -> WangValue {
    WangValue {
        kind: WangValueKind::Int as i32,
        i: value,
        ..WangValue::default()
    }
}

impl Engine {
    fn load(root_logic: bool, ui_first: bool) -> Self {
        let imports = if ui_first {
            ["ui/logic.wang", "combat/logic.wang"]
        } else {
            ["combat/logic.wang", "ui/logic.wang"]
        };
        let root_import = if root_logic {
            "import \"logic.wang\" as root;"
        } else {
            ""
        };
        let mut sources = vec![
            ("module-dispatch-fixture/main.wang".into(), format!(r#"
import "{}" as first;
import "{}" as second;
import "rules/unique.wang" as unique;
{root_import}
fn main() {{}}
pub fn score(delta: int64) -> int64 {{ return 400 + delta; }}
"#, imports[0], imports[1])),
        ];
        for (path, base) in [
            ("ui/logic.wang", 100),
            ("combat/logic.wang", 200),
            ("rules/unique.wang", 300),
            ("logic.wang", 500),
        ] {
            if path == "logic.wang" && !root_logic {
                continue;
            }
            sources.push((format!("module-dispatch-fixture/{path}"), format!(r#"
var calls: int64 = 0;
pub fn score(delta: int64) -> int64 {{ calls += 1; return {base} + delta; }}
pub fn visits() -> int64 {{ return calls; }}
"#)));
        }
        let project = build_sources("module-dispatch-fixture/main.wang", &sources).unwrap();
        let build = Build::from_checked(project, "module-dispatch-fixture".into(), "host-module-dispatch", "0.1.0");
        let bytes = wanglib::encode_for(&build, "server").unwrap();
        let diagnostics = Box::new(Diagnostics::default());
        let config = WangConfig {
            error_cb: Some(capture_error),
            error_user: (&raw const *diagnostics).cast_mut().cast(),
            ..WangConfig::default()
        };
        let host = Self(wang_embed_engine(&config), diagnostics);
        assert!(!host.0.is_null());
        assert_eq!(
            wang_embed_load_bytecode(host.0, bytes.as_ptr(), bytes.len()),
            WangStatus::Ok.as_i32(),
            "{:?}",
            host.1.borrow()
        );
        host
    }

    fn call(&self, module: &str, function: &str, args: &[WangValue], out: &mut WangValue) -> i32 {
        wang_embed_call(
            self.0,
            if module.is_empty() { null() } else { module.as_ptr().cast() },
            module.len(),
            function.as_ptr().cast(),
            function.len(),
            if args.is_empty() { null() } else { args.as_ptr() },
            args.len(),
            out,
        )
    }

    fn result(&self, module: &str, function: &str, args: &[WangValue]) -> i64 {
        let mut out = WangValue::default();
        assert_eq!(self.call(module, function, args, &mut out), WangStatus::Ok.as_i32(), "{module}/{function}");
        assert_eq!(out.kind, WangValueKind::Int as i32);
        out.i
    }
}

#[test]
fn ambiguous_basename_is_not_routed_to_an_arbitrary_module() {
    for ui_first in [true, false] {
        let host = Engine::load(false, ui_first);
        for name in ["logic", "logic.wang"] {
            let mut out = int(919);
            assert_eq!(host.call(name, "score", &[int(7)], &mut out), WangStatus::NoFunction.as_i32());
            assert_eq!(out.kind, WangValueKind::Int as i32);
            assert_eq!(out.i, 919);
            assert_eq!(
                host.1.borrow().last(),
                Some(&(WangStatus::NoFunction.as_i32(), format!(
                    "module `{name}` is ambiguous; use one of: `combat/logic.wang`, `ui/logic.wang`"
                )))
            );
        }
        assert_eq!(host.result("ui/logic.wang", "visits", &[]), 0);
        assert_eq!(host.result("combat/logic", "visits", &[]), 0);
        assert_eq!(host.result("ui/logic.wang", "score", &[int(7)]), 107);
        assert_eq!(host.result("combat/logic", "score", &[int(7)]), 207);
        assert_eq!(host.result("", "score", &[int(7)]), 407);
    }
}

#[test]
fn exact_root_and_normalized_explicit_paths_take_precedence() {
    let host = Engine::load(true, true);
    assert_eq!(host.result("logic", "score", &[int(7)]), 507);
    assert_eq!(host.result("logic.wang", "score", &[int(7)]), 507);
    assert_eq!(host.result(r"combat\logic", "score", &[int(7)]), 207);
    assert_eq!(host.result("unique.wang", "score", &[int(7)]), 307);
    assert_eq!(host.result("unique", "score", &[int(7)]), 307);
    assert_eq!(host.result("./logic.wang", "score", &[int(7)]), 507);
    for unresolved_path in ["./unique", "other/unique.wang"] {
        let mut out = int(919);
        assert_eq!(
            host.call(unresolved_path, "score", &[int(7)], &mut out),
            WangStatus::NoFunction.as_i32()
        );
        assert_eq!(out.i, 919);
    }
    assert_eq!(host.result("rules/unique.wang", "visits", &[]), 2);
}
