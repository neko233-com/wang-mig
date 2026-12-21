//! wanglib/2 运行期模块：加载校验、导出分发、宿主适配与热更改绑。
//!
//! - [`LoadedLib`]：从 `wanglib/2` 字节流加载并校验一个库（magic/版本/摘要/镜像/栈图），
//!   解析方法表与导出表，按导出名或方法句柄经 [`bytecode::run`] 执行 WBC。
//! - [`HybridRegistry`]：主 VM 侧的模块注册表。持有 [`MethodTable`]，首次加载 `bind`、
//!   重新加载 `rebind`（代际严格递增），旧代库归档保留，供在途帧退出前解析旧代码。
//! - [`HostHandleTable`]：跨边界引用句柄表。主 VM 的 Obj/Array/Map/Rc 等引用值以
//!   稳定 `u64` 句柄穿过边界；槽位复用时代际递增，旧句柄自动失效（ABA 防护），
//!   句柄表在热更 reload 期间不清空，旧句柄不悬垂。
//! - [`HybridHost`]：真实 [`VmHost`] 适配，操作主 VM 堆对象/字段表，Ref 返回值经句柄表
//!   映射回主 VM 引用；外部原生方法经闭包/钩子回跳。

use std::collections::HashMap;

use crate::hybrid::abi::{
    AbiError, AbiScalar, AbiType, FieldHandle, ImageId, MethodHandle, MethodImpl, MethodKey,
    MethodTable, TypeHandle,
};
use crate::hybrid::bytecode::{
    BytecodeError, CodeUnit, MethodSig, RegType, Value as BcValue, VmError, VmHost, VerifyContext,
};
use crate::hybrid::container::{Lib2Error, Lib2Image};
use crate::hybrid::image::{ExportKind, TypeDef, TypeRef, WangImage};
use crate::hybrid::stackmap::StackMap;
use crate::value::{Obj, Value as HostValue};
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
    /// 装载期自洽校验失败（导出悬空、代码下标越界、外部符号未解析等）。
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
    pub fn from_bc(v: BcValue) -> Self {
        match v {
            BcValue::I32(i) => AdapterValue::I32(i),
            BcValue::I64(i) => AdapterValue::I64(i),
            BcValue::F64(x) => AdapterValue::F64(x),
            BcValue::Bool(b) => AdapterValue::Bool(b),
            BcValue::Ref(r) => AdapterValue::Ref(r),
        }
    }

    pub fn to_bc(self) -> BcValue {
        match self {
            AdapterValue::Void => BcValue::I64(0),
            AdapterValue::Bool(b) => BcValue::Bool(b),
            AdapterValue::I32(i) => BcValue::I32(i),
            AdapterValue::I64(i) => BcValue::I64(i),
            AdapterValue::F64(x) => BcValue::F64(x),
            AdapterValue::Ref(r) => BcValue::Ref(r),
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

// ------------------------- 镜像符号表 -------------------------

fn abi_type_to_reg(ty: AbiType) -> RegType {
    match ty {
        AbiType::Void => RegType::Void,
        AbiType::Scalar(AbiScalar::Bool) => RegType::Bool,
        AbiType::Scalar(s) if s.is_float() => RegType::F64,
        AbiType::Scalar(AbiScalar::I32 | AbiScalar::U8 | AbiScalar::U16 | AbiScalar::U32) => {
            RegType::I32
        }
        AbiType::Scalar(_) => RegType::I64,
        AbiType::Ref | AbiType::Aggregate { .. } => RegType::Ref,
    }
}

fn type_ref_to_reg(ty: &TypeRef) -> RegType {
    match ty {
        TypeRef::Void => RegType::Void,
        TypeRef::Bool => RegType::Bool,
        TypeRef::F32 | TypeRef::F64 => RegType::F64,
        TypeRef::I32 | TypeRef::U8 | TypeRef::U16 | TypeRef::U32 => RegType::I32,
        TypeRef::I64 | TypeRef::U64 | TypeRef::I8 | TypeRef::I16 => RegType::I64,
        TypeRef::Ref(_) | TypeRef::Array(_) | TypeRef::FixedArray(_, _) | TypeRef::Generic(_) => {
            RegType::Ref
        }
    }
}

/// 从镜像派生的验证/运行期符号表：外部方法签名、字段类型、字段名与类型定义解析。
#[derive(Debug, Clone, Default)]
pub struct LoadedSymbols {
    natives: HashMap<MethodHandle, MethodSig>,
    fields: HashMap<FieldHandle, RegType>,
    field_names: HashMap<FieldHandle, (TypeHandle, String)>,
    method_names: HashMap<MethodHandle, String>,
    types: HashMap<TypeHandle, TypeDef>,
}

impl LoadedSymbols {
    fn from_image(image: &WangImage) -> Self {
        let mut natives = HashMap::new();
        let mut method_names = HashMap::new();
        for m in &image.methods {
            let params = m.abi.params.iter().map(|p| abi_type_to_reg(*p)).collect();
            let ret = abi_type_to_reg(m.abi.ret);
            natives.insert(m.handle, MethodSig::new(params, ret));
            method_names.insert(m.handle, m.name.clone());
        }
        let mut fields = HashMap::new();
        let mut field_names = HashMap::new();
        let mut fid = 0u32;
        for t in &image.types {
            for f in &t.fields {
                let h = FieldHandle(fid);
                fields.insert(h, type_ref_to_reg(&f.ty));
                field_names.insert(h, (t.id, f.name.clone()));
                fid += 1;
            }
        }
        let types = image.types.iter().map(|t| (t.id, t.clone())).collect();
        Self {
            natives,
            fields,
            field_names,
            method_names,
            types,
        }
    }

    pub fn native_sig(&self, handle: MethodHandle) -> Option<&MethodSig> {
        self.natives.get(&handle)
    }

    pub fn field_type(&self, field: FieldHandle) -> Option<RegType> {
        self.fields.get(&field).copied()
    }

    pub fn field_name(&self, field: FieldHandle) -> Option<&(TypeHandle, String)> {
        self.field_names.get(&field)
    }

    pub fn method_name(&self, handle: MethodHandle) -> Option<&str> {
        self.method_names.get(&handle).map(String::as_str)
    }

    pub fn type_def(&self, ty: TypeHandle) -> Option<&TypeDef> {
        self.types.get(&ty)
    }
}

// ------------------------- 跨边界句柄表 -------------------------

fn pack_handle(index: u32, generation: u32) -> u64 {
    (generation as u64) << 32 | index as u64
}

fn unpack_handle(handle: u64) -> (u32, u32) {
    (handle as u32, (handle >> 32) as u32)
}

#[derive(Debug)]
struct HostSlot {
    generation: u32,
    occupied: bool,
    value: HostValue,
    ty: TypeHandle,
}

/// 代际句柄表：主 VM 引用值穿过 WBC 边界的存放处。
///
/// 句柄 = 低 32 位槽下标 | 高 32 位代际；槽位复用时代际递增，旧句柄自动失效（ABA 防护）。
/// 句柄表随注册表存活，热更 reload 不清空，已在册句柄跨代际保持有效。
#[derive(Debug, Default)]
pub struct HostHandleTable {
    slots: Vec<HostSlot>,
    free: Vec<u32>,
    live: usize,
    /// 字符串常量驻留缓存；句柄失效后惰性重建。
    strings: HashMap<String, u64>,
}

impl HostHandleTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一个主 VM 引用值，返回稳定句柄；`0` 保留为空引用。
    pub fn insert(&mut self, value: HostValue, ty: TypeHandle) -> u64 {
        self.live += 1;
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.generation = slot.generation.wrapping_add(1).max(1);
            slot.occupied = true;
            slot.value = value;
            slot.ty = ty;
            return pack_handle(index, slot.generation);
        }
        let index = self.slots.len() as u32;
        self.slots.push(HostSlot {
            generation: 1,
            occupied: true,
            value,
            ty,
        });
        pack_handle(index, 1)
    }

    /// 驻留不可变字符串常量，命中有效句柄时不重复分配。
    pub fn intern_string(&mut self, value: &str) -> u64 {
        if let Some(handle) = self.strings.get(value).copied() {
            if self.resolve(handle).is_some() {
                return handle;
            }
        }
        let handle = self.insert(HostValue::str(value), TypeHandle(0));
        self.strings.insert(value.to_owned(), handle);
        handle
    }

    pub fn resolve(&self, handle: u64) -> Option<&HostValue> {
        self.slot(handle).map(|slot| &slot.value)
    }

    /// 返回有效句柄登记时的静态类型。
    pub fn type_of(&self, handle: u64) -> Option<TypeHandle> {
        self.slot(handle).map(|slot| slot.ty)
    }

    fn slot(&self, handle: u64) -> Option<&HostSlot> {
        let (index, generation) = unpack_handle(handle);
        let slot = self.slots.get(index as usize)?;
        if !slot.occupied || slot.generation != generation {
            return None;
        }
        Some(slot)
    }

    pub fn resolve_mut(&mut self, handle: u64) -> Option<&mut HostValue> {
        let (index, generation) = unpack_handle(handle);
        let slot = self.slots.get_mut(index as usize)?;
        if !slot.occupied || slot.generation != generation {
            return None;
        }
        Some(&mut slot.value)
    }

    /// 显式释放句柄；返回是否命中在册槽位。
    pub fn remove(&mut self, handle: u64) -> bool {
        let (index, generation) = unpack_handle(handle);
        let Some(slot) = self.slots.get_mut(index as usize) else {
            return false;
        };
        if !slot.occupied || slot.generation != generation {
            return false;
        }
        slot.occupied = false;
        slot.value = HostValue::Void;
        self.free.push(index);
        self.live -= 1;
        true
    }

    pub fn live(&self) -> usize {
        self.live
    }

    /// 句柄当前代际；已失效句柄返回 `None`。
    pub fn generation_of(&self, handle: u64) -> Option<u32> {
        let (index, generation) = unpack_handle(handle);
        let slot = self.slots.get(index as usize)?;
        if !slot.occupied || slot.generation != generation {
            return None;
        }
        Some(generation)
    }
}

// ------------------------- 外部原生方法 -------------------------

/// 注册表内显式注册的原生闭包。
pub struct RegisteredNative {
    pub sig: MethodSig,
    pub call: Box<
        dyn FnMut(&[BcValue], &mut HostHandleTable) -> Result<BcValue, VmError> + Send,
    >,
}

impl std::fmt::Debug for RegisteredNative {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredNative")
            .field("sig", &self.sig)
            .finish()
    }
}

// ------------------------- 值映射 -------------------------

/// 主 VM 值 → WBC 值；引用类型进入句柄表，返回句柄。
pub fn host_to_bc(value: &HostValue, handles: &mut HostHandleTable) -> BcValue {
    match value {
        HostValue::Void => BcValue::I64(0),
        HostValue::Bool(b) => BcValue::Bool(*b),
        HostValue::Int(i) => BcValue::I64(*i),
        HostValue::UInt(u) => BcValue::I64(*u as i64),
        HostValue::Float(f) => BcValue::F64(*f),
        HostValue::Ptr(p) => BcValue::Ref(*p),
        other => {
            let h = handles.insert(other.clone(), TypeHandle(0));
            BcValue::Ref(h)
        }
    }
}

/// WBC 值 → 主 VM 值；引用句柄回查句柄表，失效句柄映射为空引用。
pub fn bc_to_host(value: BcValue, handles: &HostHandleTable) -> HostValue {
    match value {
        BcValue::I32(i) => HostValue::Int(i as i64),
        BcValue::I64(i) => HostValue::Int(i),
        BcValue::F64(f) => HostValue::Float(f),
        BcValue::Bool(b) => HostValue::Bool(b),
        BcValue::Ref(0) => HostValue::Void,
        BcValue::Ref(h) => handles.resolve(h).cloned().unwrap_or(HostValue::Void),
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
    symbols: LoadedSymbols,
    /// 可选全语言程序段（模块/类型/函数/导入/异常/async/调试）。
    program: Option<crate::hybrid::program::WbcProgram>,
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
        let symbols = LoadedSymbols::from_image(&lib.image);
        Ok(Self {
            target: lib.target,
            image: lib.image,
            code: lib.code,
            stackmaps: lib.stackmaps,
            source: lib.source,
            symbols,
            program: lib.program,
            exports,
        })
    }

    pub fn program(&self) -> Option<&crate::hybrid::program::WbcProgram> {
        self.program.as_ref()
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

    pub fn symbols(&self) -> &LoadedSymbols {
        &self.symbols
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
        args: &[BcValue],
        host: &mut dyn VmHost,
    ) -> Result<BcValue, VmModuleError> {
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
        args: &[BcValue],
        host: &mut dyn VmHost,
    ) -> Result<BcValue, VmModuleError> {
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

        // 验证上下文由镜像符号表填充：外部方法签名、字段静态类型全部来自本库镜像；
        // 验证器遇到符号表之外的 CallNative / GetField / SetField 即拒绝装载。
        let ctx = VerifyContext {
            natives: &self.symbols.natives,
            fields: &self.symbols.fields,
        };
        crate::hybrid::bytecode::run(&self.code, method_index, args, host, &ctx)
            .map_err(map_run_err)
    }
}

fn bc_reg_type(v: BcValue) -> RegType {
    match v {
        BcValue::I32(_) => RegType::I32,
        BcValue::I64(_) => RegType::I64,
        BcValue::F64(_) => RegType::F64,
        BcValue::Bool(_) => RegType::Bool,
        BcValue::Ref(_) => RegType::Ref,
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

// ------------------------- 宿主适配 -------------------------

/// 真实 [`VmHost`] 适配：操作主 VM 堆对象/字段表，外部原生方法经注册表闭包回跳。
pub struct HybridHost<'a> {
    handles: &'a mut HostHandleTable,
    natives: Option<&'a mut HashMap<MethodHandle, RegisteredNative>>,
    symbols: Option<&'a LoadedSymbols>,
}

impl<'a> HybridHost<'a> {
    pub fn new(
        handles: &'a mut HostHandleTable,
        natives: Option<&'a mut HashMap<MethodHandle, RegisteredNative>>,
        symbols: Option<&'a LoadedSymbols>,
    ) -> Self {
        Self {
            handles,
            natives,
            symbols,
        }
    }

    fn default_field_value(ty: RegType) -> HostValue {
        match ty {
            RegType::I32 => HostValue::Int(0),
            RegType::I64 => HostValue::Int(0),
            RegType::F64 => HostValue::Float(0.0),
            RegType::Bool => HostValue::Bool(false),
            RegType::Ref | RegType::Void => HostValue::Void,
        }
    }
}

impl VmHost for HybridHost<'_> {
    fn call_native(
        &mut self,
        method: MethodHandle,
        args: &[BcValue],
    ) -> Result<BcValue, VmError> {
        let Some(natives) = self.natives.as_deref_mut() else {
            return Err(VmError::Native(format!(
                "hybrid host: native trampoline not installed for method {}",
                method.0
            )));
        };
        let Some(native) = natives.get_mut(&method) else {
            return Err(VmError::Native(format!(
                "hybrid host: no registered native for method {}",
                method.0
            )));
        };
        (native.call)(args, self.handles)
    }

    fn new_object(&mut self, ty: TypeHandle) -> Result<u64, VmError> {
        let def = self
            .symbols
            .and_then(|s| s.type_def(ty))
            .ok_or_else(|| VmError::Native(format!("unknown type handle {}", ty.0)))?;
        let fields = def
            .fields
            .iter()
            .map(|f| {
                let reg = type_ref_to_reg(&f.ty);
                (f.name.clone(), Self::default_field_value(reg))
            })
            .collect();
        let obj = Obj {
            key: def.name.clone(),
            name: def.name.clone(),
            fields,
        };
        let handle = self.handles.insert(HostValue::obj(obj), ty);
        Ok(handle)
    }

    fn get_field(&mut self, object: u64, field: FieldHandle) -> Result<BcValue, VmError> {
        let value = self
            .handles
            .resolve(object)
            .ok_or(VmError::NullReference)?;
        let HostValue::Obj(obj) = value else {
            return Err(VmError::Native(
                "field access is only supported on object references".into(),
            ));
        };
        let (_, name) = self
            .symbols
            .and_then(|s| s.field_name(field))
            .ok_or_else(|| VmError::Native(format!("unknown field handle {}", field.0)))?;
        let slot = obj
            .borrow()
            .get(name)
            .cloned()
            .ok_or_else(|| VmError::Native(format!("object has no field `{name}`")))?;
        Ok(host_to_bc(&slot, self.handles))
    }

    fn set_field(
        &mut self,
        object: u64,
        field: FieldHandle,
        value: BcValue,
    ) -> Result<(), VmError> {
        let host_value = bc_to_host(value, self.handles);
        let slot = self
            .handles
            .resolve_mut(object)
            .ok_or(VmError::NullReference)?;
        let HostValue::Obj(obj) = slot else {
            return Err(VmError::Native(
                "field access is only supported on object references".into(),
            ));
        };
        let (_, name) = self
            .symbols
            .and_then(|s| s.field_name(field))
            .ok_or_else(|| VmError::Native(format!("unknown field handle {}", field.0)))?;
        let mut borrow = obj.borrow_mut();
        if let Some(existing) = borrow.get_mut(name) {
            *existing = host_value;
        } else {
            borrow.fields.push((name.clone(), host_value));
        }
        Ok(())
    }

    fn intern_string(&mut self, value: &str) -> Result<u64, VmError> {
        Ok(self.handles.intern_string(value))
    }

    fn exception_is_type(&mut self, thrown: &BcValue, catch_type: TypeHandle) -> bool {
        let BcValue::Ref(handle) = thrown else {
            return false;
        };
        let Some(actual) = self.handles.type_of(*handle) else {
            return false;
        };
        if actual == catch_type {
            return true;
        }
        // 当前 WangMeta 类型段只直接记录接口实现；类继承字段接入后在此继续沿父类链判定。
        self.symbols
            .and_then(|symbols| symbols.type_def(actual))
            .is_some_and(|def| def.interfaces.contains(&catch_type))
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
    /// 跨边界引用句柄表（跨 reload 存活，不清空）。
    handles: HostHandleTable,
    /// 显式注册的原生方法闭包。
    natives: HashMap<MethodHandle, RegisteredNative>,
    /// 当前在途 WBC 帧计数；热更归档的旧代库在计数归零前不回收。
    inflight: u32,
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

    /// 显式注册一个原生方法闭包；返回分配到的方法槽句柄。
    pub fn register_native(
        &mut self,
        handle: MethodHandle,
        sig: MethodSig,
        call: Box<
            dyn FnMut(&[BcValue], &mut HostHandleTable) -> Result<BcValue, VmError> + Send,
        >,
    ) {
        self.natives.insert(handle, RegisteredNative { sig, call });
    }

    pub fn native_sig(&self, handle: MethodHandle) -> Option<&MethodSig> {
        self.natives.get(&handle).map(|n| &n.sig)
    }

    pub fn handles(&self) -> &HostHandleTable {
        &self.handles
    }

    pub fn handles_mut(&mut self) -> &mut HostHandleTable {
        &mut self.handles
    }

    /// 登记主 VM 引用值，返回跨边界句柄。
    pub fn register_handle(&mut self, value: HostValue) -> u64 {
        self.handles.insert(value, TypeHandle(0))
    }

    /// 回查句柄对应的主 VM 引用值（克隆）；失效返回 `None`。
    pub fn resolve_handle(&self, handle: u64) -> Option<HostValue> {
        self.handles.resolve(handle).cloned()
    }

    pub fn release_handle(&mut self, handle: u64) -> bool {
        self.handles.remove(handle)
    }

    pub fn handle_count(&self) -> usize {
        self.handles.live()
    }

    /// 进入一个在途 WBC 帧；返回代际计数快照。
    pub fn enter_frame(&mut self) -> u32 {
        self.inflight += 1;
        self.inflight
    }

    /// 退出一个在途 WBC 帧；归零后可回收归档旧代库。
    pub fn exit_frame(&mut self) {
        self.inflight = self.inflight.saturating_sub(1);
    }

    pub fn inflight(&self) -> u32 {
        self.inflight
    }

    /// 在途帧全部退出后，回收归档的旧代库代码与镜像。
    pub fn drain_archived(&mut self) {
        if self.inflight == 0 {
            self.archived.clear();
        }
    }

    /// 加载或重新加载一个库。首次加载 `bind`，后续同槽 `rebind`（代际严格递增）。
    pub fn load(&mut self, bytes: &[u8]) -> Result<LoadSummary, VmModuleError> {
        let lib = LoadedLib::decode(bytes)?;
        let image_id = lib.image_id();

        // 外部符号解析：镜像 imports 声明的 MethodKey 必须能在本库方法表或既有槽表中解析；
        // 未知符号拒绝装载。
        for imp in &lib.image.imports {
            let known = self.table.handle_of(&imp.key).is_some()
                || lib.image.methods.iter().any(|m| {
                    m.key(ImageId(image_id)) == imp.key
                });
            if !known {
                return Err(VmModuleError::BadImage(format!(
                    "unresolved native import: owner={}, name_hash={:016x}, sig_hash={:016x}",
                    imp.key.owner.0, imp.key.name_hash, imp.key.signature_hash
                )));
            }
        }

        let mut rebound = 0usize;
        let mut snapshots: Vec<(MethodHandle, crate::hybrid::abi::MethodEntry)> = Vec::new();
        let bind_result = (|| -> Result<(), VmModuleError> {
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
                snapshots.push((handle, entry));
                if entry.imp == MethodImpl::Unresolved {
                    self.table.bind(handle, imp)?;
                } else {
                    let next_generation = entry.generation + 1;
                    self.table.rebind(handle, next_generation, imp)?;
                    rebound += 1;
                }
            }
            Ok(())
        })();
        if let Err(err) = bind_result {
            // 回滚：已改绑的槽位恢复旧代实现与代际；旧代库不归档、句柄表不动。
            for (handle, entry) in snapshots {
                self.table.restore(handle, entry);
            }
            return Err(err);
        }

        // 归档被替换的旧代库。在途帧退出前保留；句柄表不清空，旧句柄继续有效。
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

    fn resolve_lib(&self, image_id: u32) -> Option<&LoadedLib> {
        self.libs
            .get(&image_id)
            .or_else(|| self.archived.iter().find(|l| l.image_id() == image_id))
    }

    /// 按导出名分发到当前代库执行。
    pub fn call_export(
        &mut self,
        name: &str,
        args: &[BcValue],
    ) -> Result<BcValue, VmModuleError> {
        let (image_id, handle, kind) = self
            .exports
            .get(name)
            .copied()
            .ok_or_else(|| VmModuleError::ExportNotFound(name.to_string()))?;
        if kind == ExportKind::Type {
            return Err(VmModuleError::ExportNotMethod(name.to_string()));
        }
        self.call_method_handle(image_id, handle, args)
    }

    /// 按方法句柄经槽表分发：先当前代库，再归档旧代库（在途帧兼容）。
    pub fn call_method_handle(
        &mut self,
        image_id: u32,
        handle: MethodHandle,
        args: &[BcValue],
    ) -> Result<BcValue, VmModuleError> {
        let lib = self
            .resolve_lib(image_id)
            .cloned()
            .ok_or_else(|| VmModuleError::ExportNotFound(format!("image {image_id}")))?;
        let symbols = lib.symbols().clone();
        self.enter_frame();
        let result = {
            let mut host = HybridHost::new(
                &mut self.handles,
                Some(&mut self.natives),
                Some(&symbols),
            );
            lib.call_method(handle, args, &mut host)
        };
        self.exit_frame();
        result
    }

    /// 按方法句柄全局分发：当前代库优先，归档旧代库兜底（在途帧兼容）。
    pub fn call_method_global(
        &mut self,
        handle: MethodHandle,
        args: &[BcValue],
    ) -> Result<BcValue, VmModuleError> {
        let current = self
            .libs
            .values()
            .find(|l| l.image.method_by_handle(handle).is_some())
            .map(|l| l.image_id());
        let image_id = current.or_else(|| {
            self.archived
                .iter()
                .find(|l| l.image.method_by_handle(handle).is_some())
                .map(|l| l.image_id())
        });
        let image_id = image_id.ok_or(VmModuleError::UnboundMethod(handle))?;
        self.call_method_handle(image_id, handle, args)
    }

    /// 已归档的旧代库数量（供 GC / 诊断）。
    pub fn archived_count(&self) -> usize {
        self.archived.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hybrid::bytecode::{Instruction, MethodCode, Op};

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

        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
        assert_eq!(
            registry
                .call_export(&add, &[BcValue::I64(20), BcValue::I64(22)])
                .unwrap(),
            BcValue::I64(42)
        );

        // 热更：同槽 rebind，代际递增，旧代归档。
        let second = registry.load(&bytes).unwrap();
        assert_eq!(second.rebound, first.exports.len());
        assert_eq!(registry.archived_count(), 1);
        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
    }

    #[test]
    fn symbols_populate_native_and_field_tables_from_image() {
        let symbols = symbols_with_hero();
        assert_eq!(symbols.field_type(FieldHandle(0)), Some(RegType::I64));
        let (ty, name) = symbols.field_name(FieldHandle(0)).unwrap();
        assert_eq!(*ty, TypeHandle(3));
        assert_eq!(name, "hp");
        assert!(symbols.field_type(FieldHandle(99)).is_none());
    }

    #[test]
    fn call_method_global_dispatches_by_handle() {
        let (bytes, fib, _) = demo_lib();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();
        let (_, handle, _) = registry.exports[&fib];
        let result = registry
            .call_method_global(handle, &[BcValue::I64(10)])
            .unwrap();
        assert_eq!(result, BcValue::I64(55));
    }

    #[test]
    fn unknown_export_errors() {
        let (bytes, _, _) = demo_lib();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();
        assert!(matches!(
            registry.call_export("nope", &[]),
            Err(VmModuleError::ExportNotFound(_))
        ));
    }

    #[test]
    fn adapter_value_roundtrip() {
        for bc in [
            BcValue::I32(-3),
            BcValue::I64(42),
            BcValue::F64(1.5),
            BcValue::Bool(true),
            BcValue::Ref(7),
        ] {
            assert_eq!(AdapterValue::from_bc(bc).to_bc(), bc);
        }
        assert_eq!(AdapterValue::Void.to_bc(), BcValue::I64(0));
    }

    // ---- 句柄表：稳定、代际回收、跨 reload 不悬垂 ----

    #[test]
    fn handle_table_generation_rejects_stale_and_reuses_slots() {
        fn eq(v: Option<&HostValue>, expect: &HostValue) -> bool {
            v.map(|x| crate::value::values_equal(x, expect))
                .unwrap_or(false)
        }
        let mut table = HostHandleTable::new();
        let a = table.insert(HostValue::Int(1), TypeHandle(1));
        let b = table.insert(HostValue::Int(2), TypeHandle(1));
        assert_ne!(a, 0);
        assert!(eq(table.resolve(a), &HostValue::Int(1)));
        assert_eq!(table.live(), 2);

        assert!(table.remove(a));
        assert!(table.resolve(a).is_none());
        assert!(!table.remove(a));

        // 槽位复用：新句柄复用下标但代际递增，旧句柄仍失效。
        let c = table.insert(HostValue::Int(3), TypeHandle(2));
        assert!(table.resolve(a).is_none());
        assert!(eq(table.resolve(c), &HostValue::Int(3)));
        assert_eq!(table.live(), 2);
        assert!(table.remove(b));
        assert_eq!(table.live(), 1);
    }

    #[test]
    fn string_constants_are_interned_until_handle_removed() {
        let mut table = HostHandleTable::new();
        let a = table.intern_string("王/WBC");
        let b = table.intern_string("王/WBC");
        assert_eq!(a, b);
        assert!(matches!(table.resolve(a), Some(HostValue::Str(s)) if &**s == "王/WBC"));

        assert!(table.remove(a));
        let c = table.intern_string("王/WBC");
        assert_ne!(a, c);
    }

    #[test]
    fn handles_survive_reload_and_ref_roundtrip() {
        let (bytes, fib, _) = demo_lib();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();

        // reload 前登记一个主 VM 对象引用；reload 不清空句柄表。
        let obj = HostValue::obj(Obj {
            key: "Hero".into(),
            name: "Hero".into(),
            fields: vec![("hp".into(), HostValue::Int(99))],
        });
        let handle = registry.register_handle(obj);
        assert!(registry.resolve_handle(handle).is_some());

        registry.reload_hybrid_for_test(&bytes);
        assert_eq!(registry.handle_count(), 1);
        let back = registry.resolve_handle(handle).unwrap();
        let HostValue::Obj(o) = back else { panic!("handle must map back to object") };
        let hp = o.borrow().get("hp").cloned().unwrap();
        assert!(crate::value::values_equal(&hp, &HostValue::Int(99)));

        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
        registry.release_handle(handle);
        assert_eq!(registry.handle_count(), 0);
    }

    // ---- 跨边界对象调用：传对象进 WBC、字段读写、返回引用 ----

    fn object_field_unit() -> CodeUnit {
        // fn make(v: i64) -> i64 { let o = new Hero; o.hp = v; o.hp }
        CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I64], RegType::I64),
                num_regs: 4,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::NewObj, 1, 0, 0, 3), // r1 = new Hero (TypeHandle 3)
                    Instruction::new(Op::IsNull, 2, 1, 0, 0), // r2 = r1 == null
                    Instruction::new(Op::Jz, 2, 0, 0, 5),    // if not null continue
                    Instruction::new(Op::Const32, 3, 0, 0, 0),
                    Instruction::new(Op::Throw, 3, 0, 0, 0),
                    Instruction::new(Op::SetField, 1, 0, 0, 0), // o.hp = v
                    Instruction::new(Op::GetField, 2, 1, 0, 0), // r2 = o.hp
                    Instruction::new(Op::Ret, 2, 1, 0, 0),
                ],
            }],
        }
    }

    fn symbols_with_hero() -> LoadedSymbols {
        use crate::hybrid::image::{FieldDef, TypeDef, TypeKind, TypeLayout};
        let fields = vec![FieldDef {
            name: "hp".into(),
            ty: TypeRef::I64,
            offset: 0,
            size: 8,
        }];
        let types = vec![TypeDef {
            id: TypeHandle(3),
            name: "Hero".into(),
            kind: TypeKind::Struct,
            generic_params: 0,
            fields: fields.clone(),
            interfaces: vec![],
            layout: TypeLayout {
                size_bytes: 8,
                align_bytes: 8,
                ref_offsets: vec![],
            },
            layout_hash: [0u8; 32],
        }];
        let image = WangImage {
            image_id: ImageId(7),
            generation: 1,
            abi_version: 1,
            compiler_abi: 1,
            types,
            methods: vec![],
            exports: vec![],
            imports: vec![],
        };
        LoadedSymbols::from_image(&image)
    }

    #[test]
    fn host_adapter_object_field_roundtrip() {
        let mut handles = HostHandleTable::new();
        let symbols = symbols_with_hero();
        let mut natives: HashMap<MethodHandle, RegisteredNative> = HashMap::new();
        let mut host = HybridHost::new(&mut handles, Some(&mut natives), Some(&symbols));

        let unit = object_field_unit();
        let fields: HashMap<FieldHandle, RegType> =
            [(FieldHandle(0), RegType::I64)].into_iter().collect();
        let natives_map: HashMap<MethodHandle, MethodSig> = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives_map,
            fields: &fields,
        };
        let result = crate::hybrid::bytecode::run(&unit, 0, &[BcValue::I64(99)], &mut host, &ctx)
            .unwrap();
        assert_eq!(result, BcValue::I64(99));
        // new_object 产生的对象留在句柄表内。
        assert_eq!(handles.live(), 1);
    }

    #[test]
    fn host_adapter_passes_host_object_through_boundary() {
        let mut handles = HostHandleTable::new();
        let symbols = symbols_with_hero();
        // 主 VM 侧已有一个对象，登记句柄后传入 WBC；WBC 读取字段并把引用带回。
        let obj = HostValue::obj(Obj {
            key: "Hero".into(),
            name: "Hero".into(),
            fields: vec![("hp".into(), HostValue::Int(42))],
        });
        let handle = handles.insert(obj, TypeHandle(3));
        let mut host = HybridHost::new(&mut handles, None, Some(&symbols));

        // 直接经适配器读字段：句柄 → 主 VM 对象 → 字段值映射回 WBC。
        let value = host.get_field(handle, FieldHandle(0)).unwrap();
        assert_eq!(value, BcValue::I64(42));

        // 写回主 VM 对象。
        host.set_field(handle, FieldHandle(0), BcValue::I64(77))
            .unwrap();
        let back = handles.resolve(handle).unwrap();
        let HostValue::Obj(o) = back else { panic!() };
        let hp = o.borrow().get("hp").cloned().unwrap();
        assert!(crate::value::values_equal(&hp, &HostValue::Int(77)));
    }

    // ---- 外部原生方法回跳 ----

    #[test]
    fn registered_native_closure_called_from_wbc() {
        let mut registry = HybridRegistry::new();
        let sig = MethodSig::new(vec![RegType::I64], RegType::I64);
        registry.register_native(
            MethodHandle(9),
            sig,
            Box::new(|args: &[BcValue], _h| Ok(BcValue::I64(args[0].as_i64_for_test() * 2))),
        );

        // fn caller(x: i64) -> i64 { NativeTwice(x) }
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I64], RegType::I64),
                num_regs: 2,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::CallNative, 1, 0, 1, 9),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),
                ],
            }],
        };
        let mut natives = HashMap::new();
        natives.insert(
            MethodHandle(9),
            MethodSig::new(vec![RegType::I64], RegType::I64),
        );
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        let symbols = LoadedSymbols::default();
        let natives_map = &mut registry.natives;
        let mut host = HybridHost::new(
            &mut registry.handles,
            Some(natives_map),
            Some(&symbols),
        );
        let result = crate::hybrid::bytecode::run(&unit, 0, &[BcValue::I64(21)], &mut host, &ctx)
            .unwrap();
        assert_eq!(result, BcValue::I64(42));
    }

    #[test]
    fn unknown_native_and_field_rejected_by_verifier() {
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::Void),
                num_regs: 1,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::CallNative, 0, 0, 0, 42),
                    Instruction::new(Op::Ret, 0, 0, 0, 0),
                ],
            }],
        };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        let mut handles = HostHandleTable::new();
        let mut host = HybridHost::new(&mut handles, None, None);
        let err = crate::hybrid::bytecode::verify_unit(&unit.methods, &ctx).unwrap_err();
        assert!(matches!(err, BytecodeError::UnknownNative { handle: 42, .. }));

        // 未知字段同样拒绝。
        let field_unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::Ref], RegType::I64),
                num_regs: 2,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::GetField, 1, 0, 0, 7),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),
                ],
            }],
        };
        let err = crate::hybrid::bytecode::verify_unit(&field_unit.methods, &ctx).unwrap_err();
        assert!(matches!(err, BytecodeError::UnknownField { handle: 7, .. }));
        let _ = &mut host;
    }

    // ---- 异常传播：WBC 错误映射后注册表状态不坏 ----

    #[test]
    fn thrown_error_propagates_and_registry_stays_usable() {
        let (bytes, fib, _) = demo_lib();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();

        // 构造一个必然 Throw 的单元；错误经 run 上抛。
        let unit = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![], RegType::Void),
                num_regs: 1,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::Const32, 0, 0, 0, 7),
                    Instruction::new(Op::Throw, 0, 0, 0, 0),
                ],
            }],
        };
        let natives = HashMap::new();
        let fields = HashMap::new();
        let ctx = VerifyContext {
            natives: &natives,
            fields: &fields,
        };
        let mut handles = HostHandleTable::new();
        let mut host = HybridHost::new(&mut handles, None, None);
        let err = crate::hybrid::bytecode::run(&unit, 0, &[], &mut host, &ctx).unwrap_err();
        assert!(matches!(err, VmError::Thrown(BcValue::I32(7))));

        // 注册表未被错误弄坏：后续正常调用仍走当前代代码。
        assert_eq!(
            registry.call_export(&fib, &[BcValue::I64(10)]).unwrap(),
            BcValue::I64(55)
        );
    }

    // ---- 热更在途帧隔离 ----

    #[test]
    fn archived_old_lib_retained_while_inflight_and_drains_afterward() {
        let (bytes, _, _) = demo_lib();
        let mut registry = HybridRegistry::new();
        registry.load(&bytes).unwrap();
        registry.load(&bytes).unwrap();
        assert_eq!(registry.archived_count(), 1);

        // 模拟旧代帧仍在执行：在途计数 > 0 时归档不回收。
        registry.enter_frame();
        registry.drain_archived();
        assert_eq!(registry.archived_count(), 1);

        // 旧代帧退出后归档可回收。
        registry.exit_frame();
        registry.drain_archived();
        assert_eq!(registry.archived_count(), 0);
    }

    impl HybridRegistry {
        fn reload_hybrid_for_test(&mut self, bytes: &[u8]) {
            self.load(bytes).unwrap();
        }
    }

    // 测试辅助：避免在测试里暴露 as_i64 私有访问器。
    trait TestBcValue {
        fn as_i64_for_test(self) -> i64;
    }

    impl TestBcValue for BcValue {
        fn as_i64_for_test(self) -> i64 {
            match self {
                BcValue::I64(v) => v,
                BcValue::I32(v) => v as i64,
                other => panic!("not an int: {other:?}"),
            }
        }
    }
}
