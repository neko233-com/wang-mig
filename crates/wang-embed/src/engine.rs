//! Engine state. Every piece of mutable interpreter state hangs off the
//! [`WangEngine`]; two engines do not share globals, host registries or output
//! buffers.

use std::ffi::c_void;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use wang_core::checker::CheckedProject;
use wang_core::driver::{build_embed_source, build_sources, EmbedPackageCeiling};
use wang_core::interp::{LoadFailure, Vm};
use wang_core::source::Diagnostic;
use wang_core::value::Value;
use wang_core::wanglib;

use crate::abi::{WangErrorCb, WangHostFn, WangStatus, WangValue, WangValueHandle};
use crate::host::EmbedHost;
use crate::values::{
    abi_to_value, check_call_argument, resource_signature, runtime_resource, value_to_abi,
};
use crate::values_abi::{ValueOrigin, ValueRegistry};

/// Parsed v2 host policy, mirrored onto [`EmbedHost`] and enforced at the
/// embed host boundary (FFI registration / dispatch) and again at archive
/// open / source load admission, before any initializer or callback runs.
#[derive(Clone, Default)]
pub(crate) struct EmbedPolicy {
    pub single_thread: bool,
    pub allow_ffi: bool,
    pub allow_native_pointer: bool,
    pub sandbox_root: Option<String>,
    pub allowed_paths: Vec<String>,
    pub allowed_modules: Vec<String>,
}

#[derive(Default)]
struct LastDiag {
    code: i32,
    module: String,
    path: String,
    message: String,
}

pub struct WangEngine {
    vm: Vm<EmbedHost>,
    package_ceiling: Option<EmbedPackageCeiling>,
    // Replay identity, not publisher trust. ValueOrigin is a weak program
    // identity and never keeps a retired checked program alive.
    installed_archive: Option<([u8; 32], ValueOrigin)>,
    error_cb: WangErrorCb,
    error_user: *mut c_void,
    last: LastDiag,
    /// Engine-owned scratch for returned strings; valid until the next call.
    out_str: String,
    /// Iterator keys and values must both survive the same return.
    out_key: String,
    /// Cross-boundary container / instance handles.
    values: ValueRegistry,
    /// Live handle published by the most recent container/obj result, or 0.
    last_handle: WangValueHandle,
}

impl WangEngine {
    pub fn new(host: EmbedHost, error_cb: WangErrorCb, error_user: *mut c_void) -> Box<Self> {
        Self::new_configured(host, error_cb, error_user, None)
    }

    pub(crate) fn new_configured(
        host: EmbedHost,
        error_cb: WangErrorCb,
        error_user: *mut c_void,
        package_ceiling: Option<EmbedPackageCeiling>,
    ) -> Box<Self> {
        Box::new(WangEngine {
            vm: Vm::new(host),
            package_ceiling,
            installed_archive: None,
            error_cb,
            error_user,
            last: LastDiag::default(),
            out_str: String::new(),
            out_key: String::new(),
            values: ValueRegistry::default(),
            last_handle: 0,
        })
    }

    // ---- diagnostics -----------------------------------------------------

    fn report(&mut self, status: WangStatus, module: &str, path: &str, message: impl Into<String>) {
        self.last = LastDiag {
            code: status.as_i32(),
            module: module.to_string(),
            path: path.to_string(),
            message: message.into(),
        };
        if let Some(cb) = self.error_cb {
            let err = crate::abi::WangError {
                code: status.as_i32(),
                module: self.last.module.as_ptr() as *const std::ffi::c_char,
                module_len: self.last.module.len(),
                path: self.last.path.as_ptr() as *const std::ffi::c_char,
                path_len: self.last.path.len(),
                message: self.last.message.as_ptr() as *const std::ffi::c_char,
                message_len: self.last.message.len(),
            };
            // `err` points into `self.last`, alive for this call.
            cb(self.error_user, &err);
        }
    }

    fn report_diagnostics(&mut self, status: WangStatus, diags: &[Diagnostic]) {
        let (module, path) = diags
            .first()
            .map(|d| {
                let path = d
                    .file
                    .as_ref()
                    .map(|f| f.display_path())
                    .unwrap_or_default();
                (String::new(), path)
            })
            .unwrap_or_default();
        let message = wang_core::render_diagnostics(diags);

        self.report(status, &module, &path, message);
    }

    // ---- compilation / loading -------------------------------------------

    fn compile_source(&mut self, src: &str) -> Result<Arc<CheckedProject>, WangStatus> {
        let checked = match self.package_ceiling.as_ref() {
            Some(ceiling) => build_embed_source(src, ceiling),
            None => build_sources("main.wang", &[("main.wang".to_string(), src.to_string())]),
        };
        checked.map_err(|diags| {
            self.report_diagnostics(WangStatus::Compile, &diags);
            WangStatus::Compile
        })
    }

    fn check_host_packages(&mut self, project: &CheckedProject) -> Result<(), WangStatus> {
        let checked = self.package_ceiling.as_ref().map_or(Ok(()), |ceiling| ceiling.check(project));
        checked.map_err(|diags| {
            self.report_diagnostics(WangStatus::Compile, &diags);
            WangStatus::Compile
        })
    }

    /// Whether the checked source already uses the raw native-pointer surface
    /// (`Ptr.*` / `Lib.*`) or an `extern fn` FFI declaration.
    fn source_capabilities(project: &CheckedProject) -> (bool, bool) {
        let has_native_pointer = project.resolutions.iter().any(|res| {
            matches!(res, wang_core::checker::Res::Builtin { name }
                if name.starts_with("Ptr.") || name.starts_with("Lib."))
        });
        let has_ffi = project.functions.values().any(|function| function.is_extern)
            || project.resolutions.iter().any(|res| {
                matches!(res, wang_core::checker::Res::Fn { is_extern: true, .. })
            });
        (has_native_pointer, has_ffi)
    }

    /// Read the capability tokens baked into the `.wanglib` header before the
    /// core decoder admits the archive. The wire image is MAGIC + the JSON
    /// header; `required` carries the `Ffi` / `NativePointer` tokens the
    /// checked project declared. A non-archive or unreadable header yields
    /// `None` and leaves format validation to the core open path.
    fn archive_declared_capabilities(bytes: &[u8]) -> Option<(bool, bool)> {
        const MAGIC: &[u8] = b"WANGLIB\x01";
        if bytes.len() < MAGIC.len() || &bytes[..MAGIC.len()] != MAGIC {
            return None;
        }
        let header: serde_json::Value = serde_json::from_slice(&bytes[MAGIC.len()..]).ok()?;
        let required = header.get("required")?.as_array()?;
        let tokens: Vec<&str> = required.iter().filter_map(|item| item.as_str()).collect();
        Some((
            tokens.contains(&"NativePointer"),
            tokens.contains(&"Ffi"),
        ))
    }

    /// Pre-install host capability admission. A disabled switch denies the
    /// candidate before its archive initializer, global expression or host
    /// callback can run; the old installed program keeps serving.
    fn admit_host_capabilities(
        &mut self,
        has_native_pointer: bool,
        has_ffi: bool,
    ) -> Result<(), WangStatus> {
        let host = self.vm.host();
        if !host.allow_native_pointer && has_native_pointer {
            self.report(
                WangStatus::Compile,
                "",
                "",
                "native pointer / dynamic-library capability `NativePointer` is disabled by the embed host policy (E_MODULE_DENIED)",
            );
            return Err(WangStatus::Compile);
        }
        if !host.allow_ffi && has_ffi {
            self.report(
                WangStatus::Compile,
                "",
                "",
                "extern FFI capability `Ffi` is disabled by the embed host policy (E_MODULE_DENIED)",
            );
            return Err(WangStatus::Compile);
        }
        Ok(())
    }

    fn load_initial(&mut self, project: Arc<CheckedProject>) -> Result<(), WangStatus> {
        self.check_host_packages(&project)?;
        let (has_native_pointer, has_ffi) = Self::source_capabilities(&project);
        self.admit_host_capabilities(has_native_pointer, has_ffi)?;
        self.vm.load_for_embedding(project).map_err(|failure| {
            let (status, diags) = match failure {
                LoadFailure::Preflight(diags) => (WangStatus::Compile, diags),
                LoadFailure::Initialization(diags) => (WangStatus::Runtime, diags),
            };
            self.report_diagnostics(status, &diags);
            status
        })?;
        self.installed_archive = None;
        Ok(())
    }

    /// Compile and run an in-memory source string; `out` receives `main`'s
    /// return value (void when the program has no `main`).
    pub fn eval(&mut self, src: &str, out: *mut WangValue) -> WangStatus {
        let program = match self.compile_source(src) {
            Ok(program) => program,
            Err(status) => return status,
        };
        let entry = program.entry;
        let main = program.functions.get(&format!("m{entry}::main"));
        if main.is_some_and(resource_signature) {
            self.report(WangStatus::UnsupportedValue, "", "",
                "runtime resource signatures are not part of the embedding ABI");
            return WangStatus::UnsupportedValue;
        }
        // A requested buffer or view has no ABI value carrier. Refuse
        // before installing the candidate or running initializer/main effects.
        // A null output still explicitly discards the value.
        if !out.is_null()
            && main.is_some_and(|function| matches!(
                &function.ret, wang_core::types::Type::Bytes | wang_core::types::Type::MemView
            ))
        {
            return WangStatus::UnsupportedValue;
        }
        if let Err(status) = self.load_initial(program.clone()) {
            return status;
        }
        let result = if main.is_some() {
            match self.vm.run_function(entry, "main", Vec::new()) {
                Ok(value) => value,
                Err(diags) => {
                    self.report_diagnostics(WangStatus::Runtime, &diags);
                    return WangStatus::Runtime;
                }
            }
        } else {
            Value::Void
        };
        if out.is_null() {
            WangStatus::Ok
        } else {
            self.write_out(out, &result)
        }
    }

    fn open_archive(&mut self, bytes: &[u8]) -> Result<wanglib::CheckedEmbedArchive, WangStatus> {
        // Host capability switches are admitted against the baked archive
        // tokens before the core decoder, ceiling check or any initializer
        // runs. The core decoder still owns ABI / target / baked-policy checks.
        if let Some((has_native_pointer, has_ffi)) = Self::archive_declared_capabilities(bytes) {
            self.admit_host_capabilities(has_native_pointer, has_ffi)?;
        }
        // The embed ABI v2 carries a package ceiling, not a module policy;
        // host module admission stays open until the embedder supplies one.
        wanglib::open_embed_archive_for_install(
            bytes,
            self.package_ceiling.as_ref(),
            None,
            None,
        )
            .map_err(|failure| {
                match failure {
                    wanglib::EmbedArchiveOpenError::Archive(message) => {
                        self.report(WangStatus::Compile, "", "", message);
                    }
                    wanglib::EmbedArchiveOpenError::Checked(diagnostics) => {
                        self.report_diagnostics(WangStatus::Compile, &diagnostics);
                    }
                }
                WangStatus::Compile
            })
    }

    fn install_archive(&mut self, bytes: &[u8], preserve_hot: bool) -> WangStatus {
        let checked = match self.open_archive(bytes) {
            Ok(checked) => checked,
            Err(status) => return status,
        };
        // Existing candidate decode and configured package ceiling checks
        // still run on replays. Effective module policy is installed with
        // this VM generation, not set independently on the embedding engine.
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        if preserve_hot && self.vm.project().is_some()
            && self.installed_archive.as_ref().is_some_and(|(image, origin)| {
                *image == digest && origin.same_as(&ValueOrigin::from_project(self.vm.project()))
            })
        {
            return WangStatus::Ok;
        }
        let (status, diagnostics) = match self.vm.load_checked_embed_archive_with_host(
            checked, preserve_hot, None, None,
        ) {
            Ok(()) => {
                self.installed_archive = self.vm.project().map(|project| {
                    (digest, ValueOrigin::from_project(Some(project)))
                });
                return WangStatus::Ok;
            }
            Err(LoadFailure::Preflight(diagnostics)) => {
                // Preserve the old status of other hot VM preflight errors.
                let compile = !preserve_hot || diagnostics.iter().any(|diagnostic|
                    diagnostic.code.as_deref() == Some("E_HOT_RELOAD_POLICY_WIDEN"));
                (if compile { WangStatus::Compile } else { WangStatus::Runtime }, diagnostics)
            }
            Err(LoadFailure::Initialization(diagnostics)) => (WangStatus::Runtime, diagnostics),
        };
        self.report_diagnostics(status, &diagnostics);
        status
    }

    /// Load a `.wanglib` byte image as the initial program.
    pub fn load_archive(&mut self, bytes: &[u8]) -> WangStatus {
        self.install_archive(bytes, false)
    }

    /// Hot-swap a new `.wanglib` image. On failure the previous program,
    /// globals and policy keep serving; the VM rolls back internally. A
    /// replay of the installed archive in the same generation is a no-op.
    pub fn hot_reload(&mut self, bytes: &[u8]) -> WangStatus {
        self.install_archive(bytes, true)
    }

    // ---- portable host records -------------------------------------------

    pub(crate) fn preflight_record(&self, writer: &Self, schema: &str) -> Result<(), String> {
        let source = writer.vm.project().ok_or("writer: no program loaded")?;
        let target = self.vm.project().ok_or("reader: no program loaded")?;
        wang_core::record::verify_read_compatibility(source, target, schema)
    }

    pub(crate) fn migrate_record(
        &self,
        writer: &Self,
        schema: &str,
        input: &[u8],
        seed: &[u8],
    ) -> Result<Vec<u8>, String> {
        let source = writer.vm.project().ok_or("writer: no program loaded")?;
        let target = self.vm.project().ok_or("reader: no program loaded")?;
        wang_core::record::migrate_adjacent(source, target, schema, input, seed)
    }

    pub(crate) fn invalid_record(&mut self, message: String) -> WangStatus {
        self.report(WangStatus::Invalid, "", "", message);
        WangStatus::Invalid
    }

    pub(crate) fn export_record(&mut self, module: &str, global: &str) -> Result<Vec<u8>, WangStatus> {
        let result = self.vm.project()
            .ok_or_else(|| "no program loaded".to_string())
            .and_then(|program| wang_core::record::export_global(program, self.vm.globals(), module, global));
        result.map_err(|message| {
            self.report(WangStatus::Invalid, module, "", message);
            WangStatus::Invalid
        })
    }

    pub(crate) fn import_record(&mut self, schema: &str, bytes: &[u8]) -> Result<WangValueHandle, WangStatus> {
        let result = self.vm.project()
            .ok_or_else(|| "no program loaded".to_string())
            .and_then(|program| wang_core::record::import(program, schema, bytes));
        match result {
            Ok(value) => self.value_register(value),
            Err(message) => Err(self.invalid_record(message)),
        }
    }

    // ---- calls ------------------------------------------------------------

    fn resolve_module(project: &CheckedProject, name: &str) -> Result<usize, String> {
        if name.is_empty() {
            return Ok(project.entry);
        }

        let normalized = name.replace('\\', "/");
        let qualified = normalized.contains('/');
        let path = normalized.trim_start_matches("./");
        let with_extension = (!path.ends_with(".wang")).then(|| format!("{path}.wang"));
        if let Some(module) = project.modules.iter().find(|m| m.path == path).or_else(|| {
            project.modules.iter().find(|m| with_extension.as_deref() == Some(m.path.as_str()))
        }) {
            return Ok(module.id);
        }

        if !qualified {
            let mut matches: Vec<_> = project.modules.iter().filter(|m| {
                m.path.rsplit('/').next().is_some_and(|basename| {
                    basename == path || with_extension.as_deref() == Some(basename)
                })
            }).collect();
            match matches.as_slice() {
                [module] => return Ok(module.id),
                [] => {}
                _ => {
                    matches.sort_unstable_by(|a, b| a.path.cmp(&b.path));
                    let paths = matches.iter().map(|m| format!("`{}`", m.path)).collect::<Vec<_>>();
                    return Err(format!("module `{name}` is ambiguous; use one of: {}", paths.join(", ")));
                }
            }
        }

        Err(format!("module `{name}` not found"))
    }

    pub fn call(
        &mut self,
        module: Option<&str>,
        func: &str,
        args: &[WangValue],
        out: *mut WangValue,
    ) -> WangStatus {
        let Some(project) = self.vm.project().cloned() else {
            self.report(WangStatus::NoFunction, "", "", "no program loaded");
            return WangStatus::NoFunction;
        };
        let module_id = match Self::resolve_module(&project, module.unwrap_or("")) {
            Ok(id) => id,
            Err(message) => {
                self.report(WangStatus::NoFunction, module.unwrap_or(""), "", message);
                return WangStatus::NoFunction;
            }
        };

        let key = format!("m{module_id}::{func}");
        let Some(function) = project.functions.get(&key) else {
            self.report(
                WangStatus::NoFunction,
                module.unwrap_or(""),
                "",
                format!("function `{}` not found", func),
            );
            return WangStatus::NoFunction;
        };
        if resource_signature(function) {
            self.report(WangStatus::UnsupportedValue, module.unwrap_or(""), "",
                "runtime resource signatures are not part of the embedding ABI");
            return WangStatus::UnsupportedValue;
        }
        if function.has_payload_signature() {
            self.report(WangStatus::UnsupportedValue, module.unwrap_or(""), "",
                "named payload enum signatures are not part of the embedding ABI");
            return WangStatus::UnsupportedValue;
        }
        if function.ret.contains_inline_sum()
            || function.params.iter().any(|(_, ty)| ty.contains_inline_sum())
        {
            self.report(WangStatus::UnsupportedValue, module.unwrap_or(""), "",
                "inline Option/Result values are not part of the embedding ABI");
            return WangStatus::UnsupportedValue;
        }

        let origin = ValueOrigin::from_project(Some(&project));
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            let value = if arg.kind == crate::abi::WangValueKind::Handle as i32 {
                match self.values.get_from(arg.u, &origin) {
                    Ok(value) => value.clone(),
                    Err(status) => {
                        let message = if status == WangStatus::StaleHandle {
                            "argument value handle is stale"
                        } else {
                            "argument value handle is not from the installed Wang generation"
                        };
                        self.report(status, "", "", message);
                        return status;
                    }
                }
            } else {
                match abi_to_value(arg) {
                    Ok(value) => value,
                    Err(status) => {
                        self.report(status, "", "", "argument value is not representable across the ABI");
                        return status;
                    }
                }
            };
            values.push(value);
        }

        // Preserve signature/handle/decoding errors above. Reject bad call
        // layouts before either a Wang body or an extern callback can run.
        if function.params.len() != args.len() {
            self.report(WangStatus::Invalid, module.unwrap_or(""), "", format!(
                "function `{func}` expects {} argument(s), got {}", function.params.len(), args.len()
            ));
            return WangStatus::Invalid;
        }
        for (index, (_, ty)) in function.params.iter().enumerate() {
            if let Err(reason) = check_call_argument(ty, &args[index], &mut values[index]) {
                self.report(WangStatus::Invalid, module.unwrap_or(""), "", format!(
                    "function `{func}` argument {} expects {ty}: {reason}", index + 1
                ));
                return WangStatus::Invalid;
            }
        }

        // Unlike eval, call requires a result slot, even for void. Do not
        // run an effectful body or native callback before that admission.
        if out.is_null() {
            return WangStatus::Null;
        }
        // An exact view result cannot be exported. Keep the call's existing
        // lookup, argument and null-output errors ahead of this refusal.
        if matches!(&function.ret, wang_core::types::Type::MemView) {
            return WangStatus::UnsupportedValue;
        }
        // A current-generation token proves custody, not the concrete class.
        // Keep existing lookup, handle, arity, scalar, and output-slot errors
        // ahead of this independent nominal argument check.
        for (index, (_, ty)) in function.params.iter().enumerate() {
            let wang_core::types::Type::Struct(key) = ty else { continue; };
            let Some(class) = project.structs.get(key) else { continue; };
            if class.is_value || !class.type_params.is_empty() || class.generic_instance.is_some() {
                continue;
            }
            let exact_class = args[index].kind == crate::abi::WangValueKind::Handle as i32
                && matches!(&values[index], Value::Obj(object)
                    if object.try_borrow().is_ok_and(|object|
                        object.key.as_str() == key.as_str() && !object.is_runtime_resource()));
            if !exact_class {
                self.report(WangStatus::Invalid, module.unwrap_or(""), "", format!(
                    "function {func} argument {} needs the exact declared class", index + 1
                ));
                return WangStatus::Invalid;
            }
        }
        match self.vm.run_function(module_id, func, values) {
            Ok(value) => self.write_out(out, &value),
            Err(diags) => {
                self.report_diagnostics(WangStatus::Runtime, &diags);
                WangStatus::Runtime
            }
        }
    }

    fn write_out(&mut self, out: *mut WangValue, value: &Value) -> WangStatus {
        if out.is_null() {
            return WangStatus::Null;
        }
        if runtime_resource(value) {
            return WangStatus::UnsupportedValue;
        }
        self.out_str.clear();
        let abi = value_to_abi(value, &mut self.out_str);
        let handle = match abi.kind {
            k if k == crate::abi::WangValueKind::Unsupported as i32 => {
                // Preserve the existing unsupported kind in the output slot.
                unsafe { *out = abi };
                return WangStatus::UnsupportedValue;
            }
            k if k == crate::abi::WangValueKind::Array as i32
                || k == crate::abi::WangValueKind::Obj as i32 =>
            {
                // Publish the result and its new token together, only after
                // it has entered the engine-owned registry.
                match self.value_register(value.clone()) {
                    Ok(handle) => handle,
                    Err(status) => return status,
                }
            }
            _ => 0,
        };
        // Safety: caller guarantees `out` is a valid WangValue slot.
        unsafe { *out = abi };
        self.last_handle = handle;
        WangStatus::Ok
    }

    /// Handle for the most recent published result, if it is still owned.
    pub fn result_handle(&self) -> WangValueHandle {
        self.last_handle
    }

    // ---- registry accessors used by the value ABI --------------------------

    pub fn value_register(&mut self, value: Value) -> Result<WangValueHandle, WangStatus> {
        let origin = ValueOrigin::from_project(self.vm.project());
        self.values.register_from(value, origin)
    }

    pub(crate) fn value_register_child(
        &mut self,
        parent: WangValueHandle,
        child: Value,
    ) -> Result<WangValueHandle, WangStatus> {
        let origin = self.values.origin(parent)?.clone();
        self.values.register_from(child, origin)
    }

    pub(crate) fn value_copy_for(
        &self,
        source: WangValueHandle,
        destination: WangValueHandle,
    ) -> Result<Value, WangStatus> {
        // A projected alias or a handle inserted into a differently stamped
        // cell must never become a bridge into new called Wang code.
        self.values.get(source)?;
        let origin = self.values.origin(destination)?;
        self.values.get_from(source, origin).cloned()
    }

    pub fn value_get(&self, handle: WangValueHandle) -> Result<&Value, WangStatus> {
        self.values.get(handle)
    }

    pub fn value_get_mut(
        &mut self,
        handle: WangValueHandle,
    ) -> Result<&mut Value, WangStatus> {
        self.values.get_mut(handle)
    }

    pub fn value_release(&mut self, handle: WangValueHandle) -> Result<(), WangStatus> {
        self.values.release(handle)?;
        if self.last_handle == handle {
            self.last_handle = 0;
        }
        Ok(())
    }

    pub(crate) fn value_set_key(
        &mut self,
        handle: WangValueHandle,
        key: &str,
        arg: &WangValue,
        mut value: Value,
    ) -> Result<(), WangStatus> {
        if self.set_current_class_field(handle, key, arg, &mut value)? {
            return Ok(());
        }
        crate::values_abi::value_set_key(self.value_get_mut(handle)?, key, value)
    }

    // A live token is also usable for host-created and historical values;
    // only a concrete class in the currently installed checked generation
    // has this checked field contract.
    fn set_current_class_field(
        &self,
        token: WangValueHandle,
        key: &str,
        arg: &WangValue,
        value: &mut Value,
    ) -> Result<bool, WangStatus> {
        use wang_core::reflection::{FieldWrite, FieldWriteSlot};
        use wang_core::types::Type;

        let Some(project) = self.vm.project() else { return Ok(false); };
        let origin = ValueOrigin::from_project(Some(project));
        if !self.values.origin(token)?.same_as(&origin) {
            return Ok(false);
        }
        let Value::Obj(handle) = self.values.get_from(token, &origin)? else {
            return Ok(false);
        };
        // Inspect both operands before any mutable borrow. A valid
        // reference can alias the checked receiver.
        let object = handle.try_borrow().map_err(|_| WangStatus::Invalid)?;
        let Some(class) = project.structs.get(&object.key).filter(|def|
            !object.is_runtime_resource() && !def.is_value
                && def.type_params.is_empty() && def.generic_instance.is_none())
        else { return Ok(false); };
        let field = FieldWrite::resolve(class, key).ok_or(WangStatus::Invalid)?;
        let (index, name, ty) = match field.slot {
            FieldWriteSlot::Missing => return Ok(false), // legacy dynamic field policy
            FieldWriteSlot::Readonly(_) => return Err(WangStatus::Invalid),
            FieldWriteSlot::ExplicitOnly(_) => return Err(WangStatus::UnsupportedValue),
            FieldWriteSlot::Writable { index, name, ty } => (index, name, ty),
        };
        match ty {
            Type::Bool | Type::Int(_) | Type::UInt(_) | Type::Float(_) | Type::Str => {
                check_call_argument(ty, arg, value).map_err(|_| WangStatus::Invalid)?;
            }
            Type::Struct(expected) => {
                let concrete = project.structs.get(expected).is_some_and(|definition|
                    !definition.is_value && definition.type_params.is_empty()
                        && definition.generic_instance.is_none());
                if !concrete && !project.interfaces.contains_key(expected) {
                    // A Type::Struct is not necessarily a nominal reference:
                    // keep the old path for value or generic expected layouts.
                    return Ok(false);
                }
                // resolve_arg has already admitted any Handle against the
                // destination's generation; the class/interface is separate.
                if arg.kind != crate::abi::WangValueKind::Handle as i32
                    || !FieldWrite::matches_nominal_reference(project, expected, value)
                {
                    return Err(WangStatus::Invalid);
                }
            }
            // Keep existing writable collections and other old carriers.
            _ => return Ok(false),
        }
        if !object.fields.get(index).is_some_and(|(actual, _)| actual.as_str() == name) {
            return Err(WangStatus::Invalid);
        }
        drop(object);
        // The engine is exclusively owned and there is no callback between
        // checking the exact slot and committing this one replacement.
        let mut object = handle.try_borrow_mut().map_err(|_| WangStatus::Invalid)?;
        object.fields[index].1 = std::mem::replace(value, Value::Void);
        Ok(true)
    }

    pub fn value_len(&self, handle: WangValueHandle) -> Result<usize, WangStatus> {
        self.values.len(handle)
    }

    /// Number of unreleased host-side value entries (leak diagnostics).
    pub fn values_live(&self) -> usize {
        self.values.live_count()
    }

    pub(crate) fn iteration_pair(&mut self, key: &Value, item: &Value) -> (WangValue, WangValue) {
        self.out_key.clear();
        self.out_str.clear();
        (
            value_to_abi(key, &mut self.out_key),
            value_to_abi(item, &mut self.out_str),
        )
    }

    /// Clear the returned-string scratch buffer before serializing a value.
    pub fn clear_out_str(&mut self) {
        self.out_str.clear();
    }

    /// Mutable scratch buffer for serialized returned strings.
    pub fn out_str_scratch(&mut self) -> &mut String {
        &mut self.out_str
    }

    // ---- host bindings / config ------------------------------------------

    pub fn register_host_fn(&mut self, name: &str, cb: WangHostFn, user: *mut c_void) -> WangStatus {
        let host = self.vm.host();
        if cb.is_some() && !host.allow_ffi {
            self.report(
                WangStatus::Invalid,
                "",
                "",
                format!("extern function `{name}` is disabled by the embed host policy (Ffi capability off)"),
            );
            return WangStatus::Invalid;
        }
        if cb.is_some() {
            host.register(name.to_string(), cb, user);
        } else {
            host.unbind(name);
        }
        WangStatus::Ok
    }

    pub fn set_error_cb(&mut self, cb: WangErrorCb, user: *mut c_void) {
        self.error_cb = cb;
        self.error_user = user;
    }

    // ---- test / diagnostics accessors -------------------------------------

    pub fn host_out(&mut self) -> &str {
        &self.vm.host().out
    }

    pub fn host_err(&mut self) -> &str {
        &self.vm.host().err
    }

    pub fn blocked(&mut self) -> &[String] {
        &self.vm.host().blocked
    }

    pub fn reload_count(&self) -> u64 {
        self.vm.reload_count
    }

    pub fn last_status(&self) -> i32 {
        self.last.code
    }

    pub fn last_message(&self) -> &str {
        &self.last.message
    }

    pub fn global(&self, name: &str) -> Option<Value> {
        self.vm.globals().get(name).cloned()
    }

    pub fn single_thread(&mut self) -> bool {
        self.vm.host().single_thread
    }
}
