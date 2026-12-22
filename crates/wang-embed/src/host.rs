//! Embedded host: the [`Host`] implementation every [`crate::WangEngine`]
//! owns. All state lives on the engine; there are no process-global mutable
//! tables here.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;

use wang_core::host::Host;
use wang_core::types::Type;
use wang_core::value::Value;

use crate::abi::{WangHostFn, WangValue, WangValueKind};
use crate::values::{borrowed_value, callback_result};

// A classification for an opaque container is intentional, but Unsupported
// is an internal conversion failure, never a payload for the callback.
fn callback_arguments(name: &str, args: &[Value]) -> Result<Vec<WangValue>, String> {
    args.iter()
        .enumerate()
        .map(|(i, arg)| {
            let abi = borrowed_value(arg);
            if abi.kind == WangValueKind::Unsupported as i32 {
                Err(format!(
                    "host function `{name}` argument {} is unsupported by the embedding ABI",
                    i + 1
                ))
            } else {
                Ok(abi)
            }
        })
        .collect()
}

/// One registered native function bound to an `extern fn` declaration.
pub struct HostEntry {
    pub cb: WangHostFn,
    pub user: *mut c_void,
}

pub struct EmbedHost {
    pub out: String,
    pub err: String,
    pub args: Vec<String>,
    pub env_vars: Vec<(String, String)>,
    pub single_thread: bool,
    pub sandbox_root: Option<String>,
    pub allowed_modules: Vec<String>,
    /// Virtual-path allowlist carried alongside the module ceiling.
    pub allowed_paths: Vec<String>,
    /// Capability switches; the Rust convenience default opens both, matching
    /// an unrestricted host.
    pub allow_ffi: bool,
    pub allow_native_pointer: bool,
    pub registry: HashMap<String, HostEntry>,
    /// Blocking calls that were degraded instead of executed, in single-thread
    /// mode. Read by tests / host diagnostics; never exposed as fatal alone.
    pub blocked: Vec<String>,
}

impl EmbedHost {
    pub fn new(single_thread: bool) -> Self {
        EmbedHost {
            out: String::new(),
            err: String::new(),
            args: Vec::new(),
            env_vars: Vec::new(),
            single_thread,
            sandbox_root: None,
            allowed_modules: Vec::new(),
            allowed_paths: Vec::new(),
            allow_ffi: true,
            allow_native_pointer: true,
            registry: HashMap::new(),
            blocked: Vec::new(),
        }
    }

    /// Build a host from a parsed v2 policy. The switches are honored at
    /// registration and dispatch; an unknown policy value
    /// has already been rejected by the ABI layer.
    pub(crate) fn from_policy(policy: &crate::engine::EmbedPolicy) -> Self {
        EmbedHost {
            out: String::new(),
            err: String::new(),
            args: Vec::new(),
            env_vars: Vec::new(),
            single_thread: policy.single_thread,
            sandbox_root: policy.sandbox_root.clone(),
            allowed_modules: policy.allowed_modules.clone(),
            allowed_paths: policy.allowed_paths.clone(),
            allow_ffi: policy.allow_ffi,
            allow_native_pointer: policy.allow_native_pointer,
            registry: HashMap::new(),
            blocked: Vec::new(),
        }
    }

    pub fn register(&mut self, name: String, cb: WangHostFn, user: *mut c_void) {
        if cb.is_some() {
            self.registry.insert(name, HostEntry { cb, user });
        } else {
            self.unbind(&name);
        }
    }

    /// Pre-install check for the WBC static path list. Dynamic paths remain
    /// checked per call by `resolve_fs_path`.
    pub(crate) fn admit_static_paths(&self, paths: &[String]) -> Result<(), String> {
        for path in paths {
            self.resolve_fs_path(path)?;
        }
        Ok(())
    }

    pub(crate) fn unbind(&mut self, name: &str) {
        self.registry.remove(name);
    }

    /// Normalize a `/`-separated virtual path. A `..` that would pop above
    /// the root is rejected; absolute separators are refused by the caller.
    fn normalize_path(path: &str) -> Result<Vec<String>, String> {
        let mut parts = Vec::new();
        for part in path.replace('\\', "/").split('/') {
            match part {
                "" | "." => continue,
                ".." => {
                    if parts.pop().is_none() {
                        return Err(format!("path `{path}` escapes the sandbox root"));
                    }
                }
                other => parts.push(other.to_owned()),
            }
        }
        Ok(parts)
    }

    /// Canonicalize the joined path component by component and reject any
    /// symlink or junction that resolves outside the sandbox root. The check
    /// runs before the open/write/list builtin touches the target; a missing
    /// trailing component is appended to its contained parent.
    fn contained_real_path(root: &str, rel: &[String], raw: &str) -> Result<String, String> {
        let real_root = std::fs::canonicalize(Path::new(root))
            .map_err(|e| format!("sandbox root `{root}` is not accessible: {e}"))?;
        let mut current = real_root.clone();
        for component in rel {
            let probe = current.join(component);
            if probe.exists() {
                let real = std::fs::canonicalize(&probe)
                    .map_err(|e| format!("path `{raw}` cannot be resolved: {e}"))?;
                if !real.starts_with(&real_root) {
                    return Err(format!(
                        "path `{raw}` escapes the sandbox root through a symlink or junction (SandboxViolation)"
                    ));
                }
                current = real;
            } else {
                current = probe;
            }
        }
        if !current.starts_with(&real_root) {
            return Err(format!(
                "path `{raw}` escapes the sandbox root through a symlink or junction (SandboxViolation)"
            ));
        }
        Ok(current.display().to_string())
    }
}

impl Host for EmbedHost {
    fn print(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn eprint(&mut self, text: &str) {
        self.err.push_str(text);
    }

    fn now_ms(&mut self) -> i64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn sleep_ms(&mut self, ms: u64) {
        if self.single_thread {
            // WebGL / single-thread mode must never block the host thread.
            self.blocked
                .push(format!("time.sleep_ms({ms}) degraded: blocked in single-thread mode"));
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }

    fn read_line(&mut self) -> Option<String> {
        // Embedded hosts own their input channel; stdin is never reached.
        None
    }

    fn args(&self) -> Vec<String> {
        self.args.clone()
    }

    fn env(&self, key: &str) -> Option<String> {
        self.env_vars
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }

    fn call_extern(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        self.call_extern_checked(name, args, &Type::Any)
    }

    fn call_extern_checked(
        &mut self,
        name: &str,
        args: &[Value],
        result: &Type,
    ) -> Result<Value, String> {
        if !self.allow_ffi {
            return Err(format!(
                "extern function `{name}` is disabled by the embed host policy (Ffi capability off)"
            ));
        }
        let Some(entry) = self.registry.get(name) else {
            return Err(format!("extern function `{}` is not bound by the embed host", name));
        };
        let Some(cb) = entry.cb else {
            return Err(format!("extern function `{}` has no callback", name));
        };

        if crate::values::resource_type(result) {
            return Err(format!("host function `{name}` cannot return a runtime resource"));
        }
        // Each string is backed by its own immutable argument, never by a
        // shared growable buffer. An echoed argument is copied below while
        // the original Wang values are still alive.
        let abi_args = callback_arguments(name, args)?;

        let mut out = WangValue::default();
        let status = cb(
            entry.user,
            abi_args.as_ptr(),
            abi_args.len(),
            &mut out,
        );
        if status != 0 {
            return Err(format!(
                "host function `{}` returned status {status}",
                name
            ));
        }
        callback_result(result, &out)
            .map_err(|reason| format!("host function `{name}` result expects {result}: {reason}"))
    }

    fn allow_native_pointer(&self) -> bool {
        self.allow_native_pointer
    }

    fn resolve_fs_path(&self, path: &str) -> Result<String, String> {
        if self.allowed_paths.is_empty() && self.sandbox_root.is_none() {
            return Ok(path.to_string());
        }
        if path.starts_with('/') || path.contains('\\') {
            return Err(format!("path `{path}` must be a sandbox-relative virtual path"));
        }
        let rel = Self::normalize_path(path)?;
        let rel_str = rel.join("/");
        if !self.allowed_paths.is_empty() {
            let admitted = self.allowed_paths.iter().any(|entry| {
                let Ok(allowed) = Self::normalize_path(entry) else { return false };
                let allowed_str = allowed.join("/");
                rel_str == allowed_str || rel_str.starts_with(&format!("{allowed_str}/"))
            });
            if !admitted {
                return Err(format!("path `{path}` is not admitted by the embed host filesystem policy"));
            }
        }
        let resolved = match &self.sandbox_root {
            Some(root) => Self::contained_real_path(root, &rel, path)?,
            None => rel_str,
        };
        Ok(resolved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dll_signature_gate_keeps_callback_arguments_separate() {
        // Conversion only: no registration, pointer, callback or library.
        let rejected = [Value::Int(1), Value::bytes(vec![1, 2])];
        let error = callback_arguments("observe", &rejected).err().unwrap();
        assert_eq!(
            error,
            "host function `observe` argument 2 is unsupported by the embedding ABI"
        );
        let args = [Value::str("x\0猫"), Value::list(vec![Value::Int(3)])];
        let abi = callback_arguments("observe", &args).unwrap();
        assert_eq!(abi[0].kind, WangValueKind::Str as i32);
        assert_eq!(abi[0].s_len, "x\0猫".len());
        assert_eq!(abi[1].kind, WangValueKind::Array as i32);
        assert!(abi[1].s.is_null() && abi[1].s_len == 0 && abi[1].u == 0);
    }
}
