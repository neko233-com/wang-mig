//! wanglib/2 运行期模块：加载校验、导出分发、宿主适配与热更改绑。
//!
//! - [`LoadedLib`]：从 `wanglib/2` 字节流加载并校验一个库（magic/版本/摘要/镜像/栈图），
//!   解析方法表与导出表，按导出名或方法句柄经 [`bytecode::run`] 执行 WBC。
//! - [`HybridRegistry`]：主 VM 侧的模块注册表。持有 [`MethodTable`]，首次加载 `bind`、
//!   重新加载 `rebind`（代际严格递增），旧代库归档保留，供在途帧退出前解析旧代码。
//! - [`AdapterValue`]：与宿主值对象解耦的中间值形态；标量按 [`bytecode::Value`] 映射，
//!   引用类型以 `u64` 句柄键穿过边界，对象生命周期由宿主句柄表/堆管理。

use std::collections::HashMap;

use crate::hybrid::abi::{
    AbiError, FieldHandle, ImageId, MethodHandle, MethodImpl, MethodKey, MethodTable, TypeHandle,
};
use crate::hybrid::bytecode::{
    BytecodeError, CodeUnit, MethodSig, RegType, Value, VmError, VmHost, VerifyContext,
};
use crate::hybrid::container::{Lib2Error, Lib2Image};
use crate::hybrid::image::{ExportKind, WangImage};
use crate::hybrid::stackmap::StackMap;
use crate::wanglib::ArchiveTarget;

// ------------------------- 错误类型 -------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum VmModuleError {
    /// 容器解码 / 校验失败（magic、版本、摘要、镜像、栈图等）。
    Load(Lib2Error),
    /// 导出名不存在。
    ExportNotFound(String),
    /// 导出项不是方法（类型导出不可直接调用）。
    ExportNotMethod(String),
    /// 方法槽未绑定实现。
    UnboundMethod(MethodHandle),
    /// 方法存在但没有字节码实现（纯 AOT 方法）。
    NoCode(MethodHandle),
    ArgCountMismatch { expected: usize, found: usize },
    TypeFault { expected: RegType, found: RegType },
    Verify(BytecodeError),
    Run(VmError),
    /// 方法槽表操作失败（未绑定、代际回退、重复绑定等）。
    Abi(AbiError),
    /// 装载期自洽校验失败（导出悬空、代码下标越界等）。
    BadImage(String),
}

impl From<Lib2Error> for VmModuleError {
    fn from(e: Lib2Error) -> Self {
        VmModuleError::Load(e)
    }
}

impl From<BytecodeError> for VmModuleError {
    fn from(e: BytecodeError) -> Self {
        VmModuleError::Verify(e)
    }
}

impl From<AbiError> for VmModuleError {
    fn from(e: AbiError) -> Self {
        VmModuleError::Abi(e)
    }
}

impl std::fmt::Display for VmModuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for VmModuleError {}

// ------------------------- 中间值形态 -------------------------

/// 与宿主 Value 解耦的适配值。跨边界转换由宿主侧完成；这里只做 WBC 标量/引用映射。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AdapterValue {
    Void,
    Bool(bool),
    I32(i32),
    I64(i64),
    F64(f64),
    /// 宿主对象句柄键；`0` 表示空引用。
    Ref(u64),
}

impl AdapterValue {
    pub fn from_bc(v: Value) -> Self {
        match v {
            Value::I32(i) => AdapterValue::I32(i),
            Value::I64(i) => AdapterValue::I64(i),
            Value::F64(x) => AdapterValue::F64(x),
            Value::Bool(b) => AdapterValue::Bool(b),
            Value::Ref(r) => AdapterValue::Ref(r),
        }
    }

    pub fn to_bc(self) -> Value {
        match self {
            AdapterValue::Void => Value::I64(0),
            AdapterValue::Bool(b) => Value::Bool(b),
            AdapterValue::I32(i) => Value::I32(i),
            AdapterValue::I64(i) => Value::I64(i),
            AdapterValue::F64(x) => Value::F64(x),
            AdapterValue::Ref(r) => Value::Ref(r),
        }
    }

    pub fn reg_type(&self) -> RegType {
        match self {
            AdapterValue::Void => RegType::Void,
            AdapterValue::Bool(_) => RegType::Bool,
            AdapterValue::I32(_) => RegType::I32,
            AdapterValue::I64(_) => RegType::I64,
            AdapterValue::F64(_) => RegType::F64,
            AdapterValue::Ref(_) => RegType::Ref,
        }
    }
}

// ------------------------- 已加载库 -------------------------

/// 一个装载完成、可直接分发调用的 wanglib/2 库。
#[derive(Debug, Clone)]
pub struct LoadedLib {
    target: ArchiveTarget,
    image: WangImage,
    code: CodeUnit,
    stackmaps: Vec<StackMap>,
    source: Option<String>,
    /// 导出名 → (句柄, 导出种类)。
    exports: HashMap<String, (MethodHandle, ExportKind)>,
}

impl LoadedLib {
    /// 解码并校验字节流。
    pub fn decode(bytes: &[u8]) -> Result<Self, VmModuleError> {
        let lib = Lib2Image::decode(bytes)?;
        Self::from_image(lib)
    }

    pub fn from_image(lib: Lib2Image) -> Result<Self, VmModuleError> {
        // 导出表自洽：方法导出必须能在方法表中解析。
        let mut exports = HashMap::new();
        for e in &lib.image.exports {
            let handle = MethodHandle(e.handle);
            if e.kind == ExportKind::Method
                && lib.image.method_by_handle(handle).is_none()
            {
                return Err(VmModuleError::BadImage(format!(
                    "export `{}` points to missing method {}",
                    e.name, e.handle
                )));
            }
            exports.insert(e.name.clone(), (handle, e.kind));
        }
        // 代码下标自洽：有 code 引用的方法必须落在代码单元范围内。
        for m in &lib.image.methods {
            if let Some(code) = m.code {
                if code.method as usize >= lib.code.methods.len() {
                    return Err(VmModuleError::BadImage(format!(
                        "method {} references code index {} out of {} methods",
                        m.handle.0,
                        code.method,
                        lib.code.methods.len()
                    )));
                }
            }
        }
        Ok(Self {
            target: lib.target,
            image: lib.image,
            code: lib.code,
            stackmaps: lib.stackmaps,
            source: lib.source,
            exports,
        })
    }

    pub fn image(&self) -> &WangImage {
        &self.image
    }

    pub fn code(&self) -> &CodeUnit {
        &self.code
    }

    pub fn target(&self) -> ArchiveTarget {
        self.target
    }

    pub fn stackmaps(&self) -> &[StackMap] {
        &self.stackmaps
    }

    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    pub fn generation(&self) -> u32 {
        self.image.generation
    }

    pub fn image_id(&self) -> u32 {
        self.image.image_id.0
    }

    pub fn export_names(&self) -> Vec<String> {
        self.exports.keys().cloned().collect()
    }

    pub fn find_export(&self, name: &str) -> Option<(MethodHandle, ExportKind)> {
        self.exports.get(name).copied()
    }

    /// 按导出名调用。
    pub fn call_export(
        &self,
        name: &str,
        args: &[Value],
        host: &mut dyn VmHost,
    ) -> Result<Value, VmModuleError> {
        let (handle, kind) = self
            .find_export(name)
            .ok_or_else(|| VmModuleError::ExportNotFound(name.to_string()))?;
        if kind == ExportKind::Type {
            return Err(VmModuleError::ExportNotMethod(name.to_string()));
        }
        self.call_method(handle, args, host)
    }

    /// 按方法句柄调用。
    pub fn call_method(
        &self,
        handle: MethodHandle,
        args: &[Value],
        host: &mut dyn VmHost,
    ) -> Result<Value, VmModuleError> {
        let method = self
            .image
            .method_by_handle(handle)
            .ok_or(VmModuleError::UnboundMethod(handle))?;
        let code_ref = method.code.ok_or(VmModuleError::NoCode(handle))?;
        let method_index = code_ref.method as usize;
        let mc = self
            .code
            .methods
            .get(method_index)
            .ok_or(VmModuleError::BadImage(format!("code index {method_index} missing")))?;
        if args.len() != mc.sig.params.len() {
            return Err(VmModuleError::ArgCountMismatch {
                expected: mc.sig.params.len(),
                found: args.len(),
            });
        }
        for (arg, expected) in args.iter().zip(mc.sig.params.iter()) {
            if bc_reg_type(*arg) != *expected {
                return Err(VmModuleError::TypeFault {
                    expected: *expected,
                    found: bc_reg_type(*arg),
                });
            }
        }

        let natives: HashMap<MethodHandle, MethodSig> = HashMap::new();
        let fields: HashMap<FieldHandle, RegType> = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        crate::hybrid::bytecode::run(&self.code, method_index, args, host, &ctx).map_err(map_run_err)
    }
}

fn bc_reg_type(v: Value) -> RegType {
    match v {
        Value::I32(_) => RegType::I32,
        Value::I64(_) => RegType::I64,
        Value::F64(_) => RegType::F64,
        Value::Bool(_) => RegType::Bool,
        Value::Ref(_) => RegType::Ref,
    }
}

fn map_run_err(e: VmError) -> VmModuleError {
    match e {
        VmError::TypeFault { expected, found } => VmModuleError::TypeFault { expected, found },
        VmError::ArgCountMismatch { expected, found } => {
            VmModuleError::ArgCountMismatch { expected, found }
        }
        VmError::Bytecode(b) => VmModuleError::Verify(b),
        other => VmModuleError::Run(other),
    }
}

// ------------------------- 注册表 / 热更改绑 -------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct LoadSummary {
    pub image_id: u32,
    pub generation: u32,
    pub exports: Vec<String>,
    pub method_count: usize,
    /// 本次改绑（rebind）的方法槽数量；首次加载为 0。
    pub rebound: usize,
}

/// 主 VM 持有的 hybrid 模块注册表。
#[derive(Default)]
pub struct HybridRegistry {
    table: MethodTable,
    libs: HashMap<u32, LoadedLib>,
    exports: HashMap<String, (u32, MethodHandle, ExportKind)>,
    /// 归档的旧代库；在途帧退出前保留其代码与镜像，不参与新调用分发。
    archived: Vec<LoadedLib>,
}

impl HybridRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn table(&self) -> &MethodTable {
        &self.table
    }

    pub fn export_names(&self) -> Vec<String> {
        self.exports.keys().cloned().collect()
    }

    /// 加载或重新加载一个库。首次加载 `bind`，后续同槽 `rebind`（代际严格递增）。
    pub fn load(&mut self, bytes: &[u8]) -> Result<LoadSummary, VmModuleError> {
        let lib = LoadedLib::decode(bytes)?;
        let image_id = lib.image_id();
        let mut rebound = 0usize;

        for m in &lib.image.methods {
            let key = MethodKey::new(
                ImageId(image_id),
                m.owner,
                &m.name,
                &m.abi,
            );
            let handle = self.table.declare(key);
            let Some(code) = m.code else { continue };
            let imp = MethodImpl::Interpreted {
                unit: code.unit,
                method: code.method,
            };
            let entry = self.table.get(handle)?;
            if entry.imp == MethodImpl::Unresolved {
                self.table.bind(handle, imp)?;
            } else {
                let next_generation = entry.generation + 1;
                self.table.rebind(handle, next_generation, imp)?;
                rebound += 1;
            }
        }

        // 归档被替换的旧代库。
        if let Some(old) = self.libs.remove(&image_id) {
            self.archived.push(old);
        }
        // 重建导出名 → 当前代库映射。
        for e in &lib.image.exports {
            self.exports.insert(
                e.name.clone(),
                (image_id, MethodHandle(e.handle), e.kind),
            );
        }
        let export_names = lib.export_names();
        let method_count = lib.image.methods.len();
        let generation = lib.generation();
        self.libs.insert(image_id, lib);
        Ok(LoadSummary {
            image_id,
            generation,
            exports: export_names,
            method_count,
            rebound,
        })
    }

    /// 按导出名分发到当前代库执行。
    pub fn call_export(
        &self,
        name: &str,
        args: &[Value],
        host: &mut dyn VmHost,
    ) -> Result<Value, VmModuleError> {
        let (image_id, handle, kind) = self
            .exports
            .get(name)
            .copied()
            .ok_or_else(|| VmModuleError::ExportNotFound(name.to_string()))?;
        if kind == ExportKind::Type {
            return Err(VmModuleError::ExportNotMethod(name.to_string()));
        }
        let lib = self
            .libs
            .get(&image_id)
            .ok_or_else(|| VmModuleError::ExportNotFound(name.to_string()))?;
        lib.call_method(handle, args, host)
    }

    /// 已归档的旧代库数量（供 GC / 诊断）。
    pub fn archived_count(&self) -> usize {
        self.archived.len()
    }
}

// ------------------------- 空宿主默认实现 -------------------------

/// 不持有对象堆的宿主实现：对象/外部方法操作一律返回错误。标量库调用使用。
pub struct NullHost;

impl VmHost for NullHost {
    fn call_native(&mut self, _m: MethodHandle, _args: &[Value]) -> Result<Value, VmError> {
        Err(VmError::Native("hybrid host has no native trampoline".into()))
    }

    fn new_object(&mut self, _ty: TypeHandle) -> Result<u64, VmError> {
        Err(VmError::Native("hybrid host has no object heap".into()))
    }

    fn get_field(&mut self, _o: u64, _f: crate::hybrid::abi::FieldHandle) -> Result<Value, VmError> {
        Err(VmError::Native("hybrid host has no object heap".into()))
    }

    fn set_field(
        &mut self,
        _o: u64,
        _f: crate::hybrid::abi::FieldHandle,
        _v: Value,
    ) -> Result<(), VmError> {
        Err(VmError::Native("hybrid host has no object heap".into()))
    }
}



#[cfg(test)]
mod tests {
    use super::*;
    use crate::hybrid::bytecode::Value;

    fn demo_lib() -> (Vec<u8>, String, String) {
        let source = "pub fn fib(n: int) -> int { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\n\
pub fn add(a: int, b: int) -> int { return a + b; }\nfn main() { let _x = add(1, 2); }";
        let project = crate::driver::build_sources(
            "main.wang",
            &[("main.wang".into(), source.into())],
        )
        .unwrap();
        let (_lib, bytes, _report) =
            crate::hybrid::build::build_lib2_project(project, "demo").unwrap();
        let decoded = LoadedLib::decode(&bytes).unwrap();
        let fib = decoded
            .export_names()
            .into_iter()
            .find(|n| n.ends_with(".fib"))
            .unwrap();
        let add = decoded
            .export_names()
            .into_iter()
            .find(|n| n.ends_with(".add"))
            .unwrap();
        (bytes, fib, add)
    }

    #[test]
    fn decode_rejects_bad_magic_and_tampered() {
        let (bytes, _, _) = demo_lib();
        assert!(matches!(
            LoadedLib::decode(b"junkjunkjunk"),
            Err(VmModuleError::Load(Lib2Error::BadMagic))
        ));
        let mut bad = bytes.clone();
        let idx = bad.len() / 2;
        bad[idx] ^= 0x01;
        assert!(matches!(
            LoadedLib::decode(&bad),
            Err(VmModuleError::Load(Lib2Error::DigestMismatch))
        ));
        assert!(LoadedLib::decode(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn registry_loads_calls_and_rebinds() {
        let (bytes, fib, add) = demo_lib();
        let mut registry = HybridRegistry::new();
        let first = registry.load(&bytes).unwrap();
        assert_eq!(first.rebound, 0);
        assert!(first.exports.iter().any(|n| n == &fib));

        let mut host = NullHost;
        assert_eq!(
            registry.call_export(&fib, &[Value::I64(10)], &mut host).unwrap(),
            Value::I64(55)
        );
        assert_eq!(
            registry
                .call_export(&add, &[Value::I64(20), Value::I64(22)], &mut host)
                .unwrap(),
            Value::I64(42)
        );

        // 热更：同槽 rebind，代际递增，旧代归档。
        let second = registry.load(&bytes).unwrap();
        assert_eq!(second.rebound, first.exports.len());
        assert_eq!(registry.archived_count(), 1);
        assert_eq!(
            registry.call_export(&fib, &[Value::I64(10)], &mut host).unwrap(),
            Value::I64(55)
        );
    }

    #[test]
    fn unknown_export_errors() {
        let (bytes, _, _) = demo_lib();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();
        let mut host = NullHost;
        assert!(matches!(
            registry.call_export("nope", &[], &mut host),
            Err(VmModuleError::ExportNotFound(_))
        ));
    }

    #[test]
    fn adapter_value_roundtrip() {
        for bc in [
            Value::I32(-3),
            Value::I64(42),
            Value::F64(1.5),
            Value::Bool(true),
            Value::Ref(7),
        ] {
            assert_eq!(AdapterValue::from_bc(bc).to_bc(), bc);
        }
        assert_eq!(AdapterValue::Void.to_bc(), Value::I64(0));
    }
}
