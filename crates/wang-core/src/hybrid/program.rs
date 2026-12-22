//! `wbc-program/1` 全语言程序段：模块 / 类型 / 函数 / 常量池 / 导入 / 异常 /
//! async-resume / 调试表的装载期可校验描述。
//!
//! 与 `wangmeta` 镜像（布局、字段、方法 ABI 描述）不同，本程序段描述 WBC 执行
//! 结构：模块边界、函数符号、跨模块导入绑定、异常表、await 恢复点与调试映射。
//! 所有整数小端、长度带上限、字符串 UTF-8 记录字节长度；装载期 [`WbcProgram::validate`]
//! 校验下标边界、重复标识与控制流范围，解释器不再做二次结构校验。
//!
//! 规范见 `docs/wbc-full-runtime-target.md` §3。

use crate::hybrid::abi::{MethodHandle, TypeHandle};
use crate::hybrid::wire::{Reader, WireError, Writer};

pub const WBC_PROGRAM_VERSION: u32 = 1;
const MAX_ITEMS: usize = 1 << 20;
const MAX_STR_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramError {
    Wire(WireError),
    BadVersion(u32),
    TooMany(usize),
    DuplicateModule(u32),
    DuplicateType(u32),
    DuplicateFunction(u32),
    FunctionModuleOutOfRange { function: u32, module: u32 },
    FunctionCodeOutOfRange { function: u32, code: u32 },
    HandlerOutOfRange { function: u32, pc: u32 },
    ResumePcOutOfRange { function: u32, pc: u32 },
    ImportTargetOutOfRange { import: u32, target: u32 },
    DebugPcOutOfRange { function: u32, pc: u32 },
    GlobalSlotOutOfRange { global: u32, slot: u32 },
    DuplicateGlobalSlot(u32),
    GlobalInitOutOfRange(u32),
}

impl std::fmt::Display for ProgramError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ProgramError {}

impl From<WireError> for ProgramError {
    fn from(e: WireError) -> Self {
        ProgramError::Wire(e)
    }
}

/// 全局常量池项：跨方法共享的标量 / 字面量 / 句柄常量。
#[derive(Debug, Clone, PartialEq)]
pub enum ProgramConst {
    I64(i64),
    F64(f64),
    /// UTF-8 字符串字面量。
    String(String),
    /// 字节串字面量。
    Bytes(Vec<u8>),
    /// 类型句柄常量（`new` / 实例化 / 类型测试用）。
    TypeHandleConst(TypeHandle),
    /// 函数句柄常量（闭包 / 委托 / 间接调用用）。
    FuncHandleConst(MethodHandle),
}

/// 模块表项：模块 ID、逻辑名、入口标记、导入边、策略哈希。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleEntry {
    pub id: u32,
    pub name: String,
    pub is_entry: bool,
    /// 依赖的模块 ID 列表（导入边）。
    pub imports: Vec<u32>,
    /// 模块策略哈希（权限 / 能力集合，装载期与宿主策略比对）。
    pub policy_hash: [u8; 32],
}

/// 类型表项：闭合类型、泛型实例、数组、可空/联合、函数签名与布局引用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeEntry {
    pub id: TypeHandle,
    pub name: String,
    /// 泛型形参数量；0 表示闭合类型。
    pub generic_params: u16,
    /// 父类型 / 接口句柄列表。
    pub interfaces: Vec<TypeHandle>,
    /// 引用的镜像类型句柄；`u32::MAX` 表示纯程序段内类型。
    pub mirror_ref: u32,
}

/// 函数表项：函数 ID、模块、名称、签名、寄存器数、参数映射、异常表下标、代码段偏移。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionEntry {
    pub id: u32,
    pub module: u32,
    pub name: String,
    /// 参数寄存器下标列表（与签名顺序对齐）。
    pub param_regs: Vec<u8>,
    pub num_regs: u16,
    /// 代码单元内方法下标；`u32::MAX` 表示无代码（纯导入 / AOT 方法）。
    pub code_index: u32,
    /// 异常表下标；`u32::MAX` 表示无异常表。
    pub exception_table: u32,
    /// 调试表下标；`u32::MAX` 表示无调试映射。
    pub debug_index: u32,
}

/// 导入表项：宿主函数 / Wang 库函数 / 模块导出，按名称 + 签名 + 能力版本解析。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportEntry {
    pub index: u32,
    /// 能力名（如 `host.io`、`core.string`）。
    pub capability: String,
    /// 符号名。
    pub symbol: String,
    /// 签名哈希（与镜像 `MethodKey.signature_hash` 同口径）。
    pub signature_hash: u64,
    /// 能力最低版本。
    pub capability_version: u32,
    /// 解析到的方法句柄；装载解析前为 `u32::MAX`。
    pub target: u32,
}

/// 异常表项：try 区间、处理器 PC、清理 PC 与捕获类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionHandler {
    /// 捕获类型句柄；`u32::MAX` 表示任意类型（`catch all`）。
    pub catch_type: u32,
    pub try_start: u32,
    pub try_end: u32,
    pub handler_pc: u32,
    /// `finally` / 清理 PC；`u32::MAX` 表示无清理。
    pub cleanup_pc: u32,
}

/// 异常表：按函数分组的处理器列表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionTable {
    pub function: u32,
    pub handlers: Vec<ExceptionHandler>,
}

/// async/resume 表：await 点、状态机槽位、恢复元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsyncResume {
    pub function: u32,
    /// await 指令 PC。
    pub await_pc: u32,
    /// 跨 await 存活的寄存器槽位。
    pub live_slots: Vec<u8>,
    /// 恢复结果写入槽位；`u8::MAX` 表示无结果。
    pub result_slot: u8,
    pub cancelable: bool,
}

/// 调试映射：WBC PC → 源文件 / 行 / 列 + 局部变量名（可选段）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugLine {
    pub pc: u32,
    pub file: String,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugSection {
    pub lines: Vec<DebugLine>,
    pub vars: Vec<(u8, String)>,
}

/// 模块级全局变量元数据。`slot` 是宿主全局槽位，必须从 0 连续编号；
/// `reg_type` 编码：0=I32, 1=I64（含 bool）, 2=F64, 3=Ref。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalEntry {
    pub slot: u32,
    pub module: u32,
    pub name: String,
    pub reg_type: u8,
    pub mutable: bool,
    pub hot: bool,
}

/// `wbc-program/1` 程序段整体。
#[derive(Debug, Clone, PartialEq)]
pub struct WbcProgram {
    pub version: u32,
    pub modules: Vec<ModuleEntry>,
    pub types: Vec<TypeEntry>,
    pub functions: Vec<FunctionEntry>,
    pub constants: Vec<ProgramConst>,
    pub imports: Vec<ImportEntry>,
    pub exceptions: Vec<ExceptionTable>,
    pub resumes: Vec<AsyncResume>,
    pub debug: Option<DebugSection>,
    /// 全局变量槽位与元数据（按 slot 有序）。
    pub globals: Vec<GlobalEntry>,
    /// 全局初始化方法句柄；`u32::MAX` 表示无需初始化。
    pub global_init: u32,
}

impl Default for WbcProgram {
    fn default() -> Self {
        Self {
            version: WBC_PROGRAM_VERSION,
            modules: Vec::new(),
            types: Vec::new(),
            functions: Vec::new(),
            constants: Vec::new(),
            imports: Vec::new(),
            exceptions: Vec::new(),
            resumes: Vec::new(),
            debug: None,
            globals: Vec::new(),
            global_init: u32::MAX,
        }
    }
}

impl WbcProgram {
    /// 装载期校验：计数上限、标识唯一、下标与 PC 范围自洽。
    pub fn validate(&self, method_count: u32) -> Result<(), ProgramError> {
        if self.version != WBC_PROGRAM_VERSION {
            return Err(ProgramError::BadVersion(self.version));
        }
        let n = self.modules.len().max(self.types.len()).max(self.functions.len());
        if n > MAX_ITEMS {
            return Err(ProgramError::TooMany(n));
        }
        let mut module_ids = std::collections::HashSet::new();
        for m in &self.modules {
            if !module_ids.insert(m.id) {
                return Err(ProgramError::DuplicateModule(m.id));
            }
            for &dep in &m.imports {
                if dep as usize >= self.modules.len() {
                    return Err(ProgramError::FunctionModuleOutOfRange { function: m.id, module: dep });
                }
            }
        }
        let mut type_ids = std::collections::HashSet::new();
        for t in &self.types {
            if !type_ids.insert(t.id.0) {
                return Err(ProgramError::DuplicateType(t.id.0));
            }
        }
        let mut func_ids = std::collections::HashSet::new();
        for f in &self.functions {
            if !func_ids.insert(f.id) {
                return Err(ProgramError::DuplicateFunction(f.id));
            }
            if f.module as usize >= self.modules.len() {
                return Err(ProgramError::FunctionModuleOutOfRange { function: f.id, module: f.module });
            }
            if f.code_index != u32::MAX && f.code_index >= method_count {
                return Err(ProgramError::FunctionCodeOutOfRange { function: f.id, code: f.code_index });
            }
            if f.param_regs.len() > f.num_regs as usize {
                return Err(ProgramError::FunctionCodeOutOfRange { function: f.id, code: f.num_regs as u32 });
            }
        }
        for table in &self.exceptions {
            if table.function as usize >= self.functions.len() {
                return Err(ProgramError::FunctionCodeOutOfRange {
                    function: table.function,
                    code: self.functions.len() as u32,
                });
            }
            for h in &table.handlers {
                if h.handler_pc == u32::MAX || h.try_start >= h.try_end {
                    return Err(ProgramError::HandlerOutOfRange { function: table.function, pc: h.handler_pc });
                }
            }
        }
        for r in &self.resumes {
            if r.function as usize >= self.functions.len() {
                return Err(ProgramError::ResumePcOutOfRange { function: r.function, pc: r.await_pc });
            }
        }
        for (index, g) in self.globals.iter().enumerate() {
            if g.slot != index as u32 {
                return Err(ProgramError::GlobalSlotOutOfRange {
                    global: index as u32,
                    slot: g.slot,
                });
            }
            if g.reg_type > 3 {
                return Err(ProgramError::GlobalSlotOutOfRange {
                    global: index as u32,
                    slot: g.slot,
                });
            }
            if g.module as usize >= self.modules.len() {
                return Err(ProgramError::FunctionModuleOutOfRange {
                    function: u32::MAX,
                    module: g.module,
                });
            }
        }
        if self.global_init == u32::MAX {
            if !self.globals.is_empty() {
                return Err(ProgramError::GlobalInitOutOfRange(u32::MAX));
            }
        } else if self.global_init as usize >= self.functions.len() {
            return Err(ProgramError::GlobalInitOutOfRange(self.global_init));
        }
        let mut global_slots = std::collections::HashSet::new();
        for g in &self.globals {
            if !global_slots.insert(g.slot) {
                return Err(ProgramError::DuplicateGlobalSlot(g.slot));
            }
        }
        if let Some(debug) = &self.debug {
            for line in &debug.lines {
                if line.pc == u32::MAX {
                    return Err(ProgramError::DebugPcOutOfRange { function: 0, pc: line.pc });
                }
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.version);
        w.u32(self.modules.len() as u32);
        for m in &self.modules {
            w.u32(m.id);
            w.str(&m.name);
            w.u8(u8::from(m.is_entry));
            w.u32(m.imports.len() as u32);
            for &dep in &m.imports {
                w.u32(dep);
            }
            w.buf.extend_from_slice(&m.policy_hash);
        }
        w.u32(self.types.len() as u32);
        for t in &self.types {
            w.u32(t.id.0);
            w.str(&t.name);
            w.u16(t.generic_params);
            w.u32(t.interfaces.len() as u32);
            for &i in &t.interfaces {
                w.u32(i.0);
            }
            w.u32(t.mirror_ref);
        }
        w.u32(self.functions.len() as u32);
        for f in &self.functions {
            w.u32(f.id);
            w.u32(f.module);
            w.str(&f.name);
            w.u32(f.param_regs.len() as u32);
            for &p in &f.param_regs {
                w.u8(p);
            }
            w.u16(f.num_regs);
            w.u32(f.code_index);
            w.u32(f.exception_table);
            w.u32(f.debug_index);
        }
        w.u32(self.constants.len() as u32);
        for c in &self.constants {
            match c {
                ProgramConst::I64(v) => {
                    w.u8(0);
                    w.u64(*v as u64);
                }
                ProgramConst::F64(v) => {
                    w.u8(1);
                    w.u64(v.to_bits());
                }
                ProgramConst::String(s) => {
                    w.u8(2);
                    w.str(s);
                }
                ProgramConst::Bytes(b) => {
                    w.u8(3);
                    w.bytes(b);
                }
                ProgramConst::TypeHandleConst(t) => {
                    w.u8(4);
                    w.u32(t.0);
                }
                ProgramConst::FuncHandleConst(m) => {
                    w.u8(5);
                    w.u32(m.0);
                }
            }
        }
        w.u32(self.imports.len() as u32);
        for i in &self.imports {
            w.u32(i.index);
            w.str(&i.capability);
            w.str(&i.symbol);
            w.u64(i.signature_hash);
            w.u32(i.capability_version);
            w.u32(i.target);
        }
        w.u32(self.exceptions.len() as u32);
        for e in &self.exceptions {
            w.u32(e.function);
            w.u32(e.handlers.len() as u32);
            for h in &e.handlers {
                w.u32(h.catch_type);
                w.u32(h.try_start);
                w.u32(h.try_end);
                w.u32(h.handler_pc);
                w.u32(h.cleanup_pc);
            }
        }
        w.u32(self.resumes.len() as u32);
        for r in &self.resumes {
            w.u32(r.function);
            w.u32(r.await_pc);
            w.u32(r.live_slots.len() as u32);
            for &s in &r.live_slots {
                w.u8(s);
            }
            w.u8(r.result_slot);
            w.u8(u8::from(r.cancelable));
        }
        match &self.debug {
            None => w.u8(0),
            Some(debug) => {
                w.u8(1);
                w.u32(debug.lines.len() as u32);
                for l in &debug.lines {
                    w.u32(l.pc);
                    w.str(&l.file);
                    w.u32(l.line);
                    w.u32(l.col);
                }
                w.u32(debug.vars.len() as u32);
                for (slot, name) in &debug.vars {
                    w.u8(*slot);
                    w.str(name);
                }
            }
        }
        w.u32(self.globals.len() as u32);
        for g in &self.globals {
            w.u32(g.slot);
            w.u32(g.module);
            w.str(&g.name);
            w.u8(g.reg_type);
            w.u8(u8::from(g.mutable) | (u8::from(g.hot) << 1));
        }
        w.u32(self.global_init);
        w.buf
    }

    pub fn decode(bytes: &[u8], method_count: u32) -> Result<Self, ProgramError> {
        let mut r = Reader::new(bytes);
        let version = r.u32()?;
        if version != WBC_PROGRAM_VERSION {
            return Err(ProgramError::BadVersion(version));
        }
        let module_count = bounded(r.u32()?)?;
        let mut modules = Vec::with_capacity(module_count.min(256));
        for _ in 0..module_count {
            let id = r.u32()?;
            let name = r.str()?;
            let is_entry = r.u8()? != 0;
            let dep_count = bounded(r.u32()?)?;
            let mut imports = Vec::with_capacity(dep_count.min(64));
            for _ in 0..dep_count {
                imports.push(r.u32()?);
            }
            let mut policy_hash = [0u8; 32];
            policy_hash.copy_from_slice(r.take(32)?);
            modules.push(ModuleEntry { id, name, is_entry, imports, policy_hash });
        }
        let type_count = bounded(r.u32()?)?;
        let mut types = Vec::with_capacity(type_count.min(256));
        for _ in 0..type_count {
            let id = TypeHandle(r.u32()?);
            let name = r.str()?;
            let generic_params = r.u16()?;
            let iface_count = bounded(r.u32()?)?;
            let mut interfaces = Vec::with_capacity(iface_count.min(64));
            for _ in 0..iface_count {
                interfaces.push(TypeHandle(r.u32()?));
            }
            let mirror_ref = r.u32()?;
            types.push(TypeEntry { id, name, generic_params, interfaces, mirror_ref });
        }
        let func_count = bounded(r.u32()?)?;
        let mut functions = Vec::with_capacity(func_count.min(256));
        for _ in 0..func_count {
            let id = r.u32()?;
            let module = r.u32()?;
            let name = r.str()?;
            let param_count = bounded(r.u32()?)?;
            let mut param_regs = Vec::with_capacity(param_count.min(64));
            for _ in 0..param_count {
                param_regs.push(r.u8()?);
            }
            let num_regs = r.u16()?;
            let code_index = r.u32()?;
            let exception_table = r.u32()?;
            let debug_index = r.u32()?;
            functions.push(FunctionEntry {
                id,
                module,
                name,
                param_regs,
                num_regs,
                code_index,
                exception_table,
                debug_index,
            });
        }
        let const_count = bounded(r.u32()?)?;
        let mut constants = Vec::with_capacity(const_count.min(256));
        for _ in 0..const_count {
            let tag = r.u8()?;
            let c = match tag {
                0 => ProgramConst::I64(r.u64()? as i64),
                1 => ProgramConst::F64(f64::from_bits(r.u64()?)),
                2 => ProgramConst::String(r.str()?),
                3 => ProgramConst::Bytes(r.bytes()?.to_vec()),
                4 => ProgramConst::TypeHandleConst(TypeHandle(r.u32()?)),
                5 => ProgramConst::FuncHandleConst(MethodHandle(r.u32()?)),
                tag => return Err(ProgramError::Wire(WireError::BadTag(tag))),
            };
            constants.push(c);
        }
        let import_count = bounded(r.u32()?)?;
        let mut imports = Vec::with_capacity(import_count.min(256));
        for _ in 0..import_count {
            let index = r.u32()?;
            let capability = r.str()?;
            let symbol = r.str()?;
            let signature_hash = r.u64()?;
            let capability_version = r.u32()?;
            let target = r.u32()?;
            imports.push(ImportEntry { index, capability, symbol, signature_hash, capability_version, target });
        }
        let ex_count = bounded(r.u32()?)?;
        let mut exceptions = Vec::with_capacity(ex_count.min(256));
        for _ in 0..ex_count {
            let function = r.u32()?;
            let handler_count = bounded(r.u32()?)?;
            let mut handlers = Vec::with_capacity(handler_count.min(64));
            for _ in 0..handler_count {
                handlers.push(ExceptionHandler {
                    catch_type: r.u32()?,
                    try_start: r.u32()?,
                    try_end: r.u32()?,
                    handler_pc: r.u32()?,
                    cleanup_pc: r.u32()?,
                });
            }
            exceptions.push(ExceptionTable { function, handlers });
        }
        let resume_count = bounded(r.u32()?)?;
        let mut resumes = Vec::with_capacity(resume_count.min(256));
        for _ in 0..resume_count {
            let function = r.u32()?;
            let await_pc = r.u32()?;
            let slot_count = bounded(r.u32()?)?;
            let mut live_slots = Vec::with_capacity(slot_count.min(64));
            for _ in 0..slot_count {
                live_slots.push(r.u8()?);
            }
            let result_slot = r.u8()?;
            let cancelable = r.u8()? != 0;
            resumes.push(AsyncResume { function, await_pc, live_slots, result_slot, cancelable });
        }
        let debug = match r.u8()? {
            0 => None,
            1 => {
                let line_count = bounded(r.u32()?)?;
                let mut lines = Vec::with_capacity(line_count.min(1024));
                for _ in 0..line_count {
                    lines.push(DebugLine {
                        pc: r.u32()?,
                        file: r.str()?,
                        line: r.u32()?,
                        col: r.u32()?,
                    });
                }
                let var_count = bounded(r.u32()?)?;
                let mut vars = Vec::with_capacity(var_count.min(256));
                for _ in 0..var_count {
                    let slot = r.u8()?;
                    vars.push((slot, r.str()?));
                }
                Some(DebugSection { lines, vars })
            }
            tag => return Err(ProgramError::Wire(WireError::BadTag(tag))),
        };
        let global_count = bounded(r.u32()?)?;
        let mut globals = Vec::with_capacity(global_count.min(256));
        for _ in 0..global_count {
            let slot = r.u32()?;
            let module = r.u32()?;
            let name = r.str()?;
            let reg_type = r.u8()?;
            let flags = r.u8()?;
            globals.push(GlobalEntry {
                slot,
                module,
                name,
                reg_type,
                mutable: flags & 1 != 0,
                hot: flags & 2 != 0,
            });
        }
        let global_init = r.u32()?;
        if r.remaining() != 0 {
            return Err(ProgramError::Wire(WireError::Truncated));
        }
        let program = Self {
            version,
            modules,
            types,
            functions,
            constants,
            imports,
            exceptions,
            resumes,
            debug,
            globals,
            global_init,
        };
        program.validate(method_count)?;
        Ok(program)
    }
}

fn bounded(n: u32) -> Result<usize, ProgramError> {
    let n = n as usize;
    if n > MAX_ITEMS {
        return Err(ProgramError::TooMany(n));
    }
    if n > MAX_STR_BYTES {
        return Err(ProgramError::TooMany(n));
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> WbcProgram {
        let mut policy_hash = [0u8; 32];
        policy_hash[0] = 1;
        WbcProgram {
            modules: vec![ModuleEntry {
                id: 0,
                name: "main.wang".into(),
                is_entry: true,
                imports: vec![],
                policy_hash,
            }],
            types: vec![TypeEntry {
                id: TypeHandle(1),
                name: "Hero".into(),
                generic_params: 0,
                interfaces: vec![],
                mirror_ref: u32::MAX,
            }],
            functions: vec![FunctionEntry {
                id: 0,
                module: 0,
                name: "add".into(),
                param_regs: vec![0, 1],
                num_regs: 3,
                code_index: 0,
                exception_table: u32::MAX,
                debug_index: 0,
            }],
            constants: vec![
                ProgramConst::I64(41),
                ProgramConst::String("hi".into()),
                ProgramConst::Bytes(vec![1, 2, 3]),
                ProgramConst::TypeHandleConst(TypeHandle(1)),
                ProgramConst::FuncHandleConst(MethodHandle(0)),
            ],
            imports: vec![ImportEntry {
                index: 0,
                capability: "core.string".into(),
                symbol: "len".into(),
                signature_hash: 0x1122_3344_5566_7788,
                capability_version: 1,
                target: u32::MAX,
            }],
            exceptions: vec![ExceptionTable {
                function: 0,
                handlers: vec![ExceptionHandler {
                    catch_type: u32::MAX,
                    try_start: 2,
                    try_end: 8,
                    handler_pc: 9,
                    cleanup_pc: u32::MAX,
                }],
            }],
            resumes: vec![AsyncResume {
                function: 0,
                await_pc: 5,
                live_slots: vec![1],
                result_slot: 2,
                cancelable: true,
            }],
            debug: Some(DebugSection {
                lines: vec![DebugLine { pc: 0, file: "main.wang".into(), line: 3, col: 1 }],
                vars: vec![(0, "a".into())],
            }),
            ..Default::default()
        }
    }

    #[test]
    fn roundtrip_and_validate() {
        let p = sample();
        let bytes = p.encode();
        let back = WbcProgram::decode(&bytes, 1).unwrap();
        assert_eq!(p, back);
        assert!(p.validate(1).is_ok());
    }

    #[test]
    fn rejects_bad_version_and_duplicate_ids() {
        let mut p = sample();
        assert!(WbcProgram::decode(&p.encode(), 1).is_ok());
        p.version = 9;
        assert!(matches!(p.validate(1), Err(ProgramError::BadVersion(9))));

        let mut dup = sample();
        dup.modules.push(dup.modules[0].clone());
        assert!(matches!(dup.validate(2), Err(ProgramError::DuplicateModule(0))));
    }

    #[test]
    fn rejects_out_of_range_code_and_module() {
        let mut p = sample();
        p.functions[0].code_index = 7;
        assert!(matches!(
            p.validate(1),
            Err(ProgramError::FunctionCodeOutOfRange { function: 0, code: 7 })
        ));
        p.functions[0].code_index = 0;
        p.functions[0].module = 9;
        assert!(matches!(
            p.validate(1),
            Err(ProgramError::FunctionModuleOutOfRange { function: 0, module: 9 })
        ));
    }
}
