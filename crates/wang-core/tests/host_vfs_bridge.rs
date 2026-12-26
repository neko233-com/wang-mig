#![cfg(not(target_arch = "wasm32"))]

//! A game engine/Web host can bridge sandboxed `Sys.Fs*` operations to its
//! own virtual filesystem without touching the host OS (Unity/Tuanjie style).

use std::collections::HashMap;
use serde_json::json;
use wang_core::{driver::build_sources, value::Value, Host, Vm};

#[derive(Default)]
struct VfsHost {
    files: HashMap<String, String>,
    calls: Vec<String>,
    out: String,
    err: String,
}

impl Host for VfsHost {
    fn print(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn eprint(&mut self, text: &str) {
        self.err.push_str(text);
    }

    fn now_ms(&mut self) -> i64 {
        0
    }

    fn sys_fs_bridge(&mut self, op: &str, args: &[Value]) -> Option<Result<Value, String>> {
        let text = |index: usize| match args.get(index) {
            Some(Value::Str(value)) => Some(value.to_string()),
            _ => None,
        };
        match op {
            "Sys.FsWriteText" => {
                let path = text(0)?;
                let data = text(1)?;
                self.calls.push(op.to_string());
                self.files.insert(path, data);
                Some(Ok(Value::json(json!({
                    "ok": true, "kind": "", "message": "", "path": "", "value": null
                }))))
            }
            "Sys.FsReadText" => {
                let path = text(0)?;
                self.calls.push(op.to_string());
                match self.files.get(&path) {
                    Some(data) => Some(Ok(Value::json(json!({
                        "ok": true, "kind": "", "message": "", "path": "", "value": data
                    })))),
                    None => Some(Ok(Value::json(json!({
                        "ok": false, "kind": "NotFound", "message": "missing virtual file",
                        "path": path, "value": null
                    })))),
                }
            }
            "Sys.FsExists" => {
                let path = text(0)?;
                self.calls.push(op.to_string());
                Some(Ok(Value::json(json!({
                    "ok": true, "kind": "", "message": "", "path": "",
                    "value": self.files.contains_key(&path)
                }))))
            }
            _ => None,
        }
    }
}

#[test]
fn host_vfs_bridge_intercepts_fs_operations_without_touching_native_disk() {
    let checked = build_sources(
        "main.wang",
        &[(
            "main.wang".into(),
            r#"
import fs;

fn main() {
    fs.write_text("engine:/save.json", "hp=42");
    Io.Println(fs.exists("engine:/save.json"));
    Io.Println(fs.read_text("engine:/save.json"));
}
"#
            .into(),
        )],
    )
    .unwrap();
    let mut vm = Vm::new(VfsHost::default());
    vm.load(checked, false).unwrap();
    assert_eq!(vm.run().unwrap(), 0);
    let host = vm.host();
    assert!(host.err.is_empty(), "{}", host.err);
    assert_eq!(host.out, "true\nhp=42\n");
    assert_eq!(
        host.calls,
        ["Sys.FsWriteText", "Sys.FsExists", "Sys.FsReadText"]
    );
    assert_eq!(
        host.files.get("engine:/save.json").map(String::as_str),
        Some("hp=42")
    );
}
