//! 主 Vm 接入 wanglib/1 模块的测试：加载、按导出名分发、热更 rebind。

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::build_sources;
    use crate::hybrid::build::build_lib2_project;
    use crate::value::values_equal;
    use crate::{BufferHost, Value};

    fn demo() -> (Vec<u8>, String) {
        let source = "pub fn fib(n: int) -> int { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\n\
pub fn add(a: int, b: int) -> int { return a + b; }\nfn main() { let _x = add(1, 2); }";
        let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
        let (_lib, bytes, _report) = build_lib2_project(project, "demo").unwrap();
        let name = _lib
            .image
            .exports
            .iter()
            .find(|e| e.name.ends_with(".fib"))
            .unwrap()
            .name
            .clone();
        (bytes, name)
    }

    #[test]
    fn main_vm_loads_calls_and_reloads_hybrid_module() {
        let (bytes, fib) = demo();
        let mut vm = crate::Vm::new(BufferHost::new());

        let summary = vm.load_hybrid_module(&bytes).unwrap();
        assert!(summary.exports.iter().any(|n| n == &fib));
        let first = vm.call_hybrid_export(&fib, &[Value::Int(10)]).unwrap();
        assert!(values_equal(&first, &Value::Int(55)));

        // 热更：方法槽表改绑到新代代码，旧调用句柄仍生效。
        let reloaded = vm.reload_hybrid_module(&bytes).unwrap();
        assert!(reloaded.rebound > 0);
        let second = vm.call_hybrid_export(&fib, &[Value::Int(10)]).unwrap();
        assert!(values_equal(&second, &Value::Int(55)));
        assert_eq!(vm.hybrid_exports().len(), summary.exports.len());
    }

    #[test]
    fn hybrid_watch_reloads_and_restarts_main_preserving_hot_globals() {
        use crate::driver::Build;
        use crate::hybrid::build::build_wbc_executable;
        use crate::wanglib::ArchiveTarget;

        let build = |limit: i32| {
            let source = format!(
                "hot var total: int = 0;\nfn main() -> int {{\n    while (total < {limit}) {{\n        total += 1;\n        Time.SleepMs(1);\n    }}\n    return total;\n}}\n"
            );
            let project = build_sources("main.wang", &[("main.wang".into(), source)]).unwrap();
            let build = Build::from_checked(project, std::path::PathBuf::from("."), "watch", "0.0.0");
            let (_image, bytes, report) =
                build_wbc_executable(&build, ArchiveTarget::Server).unwrap();
            assert!(report.aot_only.is_empty(), "{report:?}");
            bytes
        };
        let first = build(500);
        let second = build(20);
        let mut vm = crate::Vm::new(BufferHost::new());
        let summary = vm.load_hybrid_module(&first).unwrap();
        let entry = summary
            .exports
            .iter()
            .find(|name| name.ends_with(".main"))
            .cloned()
            .expect("main export");
        let slot = vm.hybrid_reload_slot();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(15));
            *slot.lock().unwrap() = Some(second);
        });
        assert_eq!(vm.run_hybrid_main_watch(&entry, &[]).unwrap(), 20);
    }

    #[test]
    fn main_vm_rejects_bad_hybrid_bytes_and_unknown_export() {
        let mut vm = crate::Vm::new(BufferHost::new());
        assert!(vm.load_hybrid_module(b"not a wanglib/1 archive").is_err());
        assert!(vm.call_hybrid_export("missing", &[]).is_err());
    }

    #[test]
    fn main_vm_reload_retires_archived_old_generation_without_inflight_frames() {
        let (bytes, fib) = demo();
        let mut vm = crate::Vm::new(BufferHost::new());
        vm.load_hybrid_module(&bytes).unwrap();
        vm.reload_hybrid_module(&bytes).unwrap();
        assert_eq!(
            vm.hybrid_archived_count(),
            0,
            "host reload outside WBC frames must retire the archived old generation"
        );
        let value = vm.call_hybrid_export(&fib, &[Value::Int(10)]).unwrap();
        assert!(values_equal(&value, &Value::Int(55)));
    }

    #[test]
    fn main_vm_hybrid_failure_does_not_corrupt_vm() {
        let (bytes, fib) = demo();
        let mut vm = crate::Vm::new(BufferHost::new());
        vm.load_hybrid_module(&bytes).unwrap();

        // 未知导出失败后，注册表与 VM 状态保持完好，后续正常调用仍走当前代代码。
        assert!(vm.call_hybrid_export("missing", &[]).is_err());
        let ok = vm.call_hybrid_export(&fib, &[Value::Int(10)]).unwrap();
        assert!(values_equal(&ok, &Value::Int(55)));
        assert_eq!(vm.hybrid_handle_count(), 0);

        // 热更后句柄表不清空；标量路径不产生跨边界句柄。
        vm.reload_hybrid_module(&bytes).unwrap();
        assert_eq!(vm.hybrid_handle_count(), 0);
        let again = vm.call_hybrid_export(&fib, &[Value::Int(10)]).unwrap();
        assert!(values_equal(&again, &Value::Int(55)));
    }
}
