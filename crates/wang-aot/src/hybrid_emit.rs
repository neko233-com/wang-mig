//! WyABI v1 入口表与逐方法栈图接入真实 AOT 发射路径。
//!
//! 收集时机在 [`AotCompiler::compile_with_leaf_cache`] 的可达方法循环内：每个非 extern
//! 方法在 `define_function` 之前声明一条入口描述符（[`MethodKey`]、[`AbiSignature`]、
//! [`CallPlan`]、跳板与入口偏移），并按现有帧布局生成 safepoint 栈图。代码gen 完成后，
//! [`crate::aot_hybrid::AotHybridMeta`] 编码出的 WHM1 段作为 cranelift 数据符号
//! [`HYBRID_META_SYMBOL`] 嵌入目标文件；构建路径同时落一份同名 `.whm` 旁车产物。
//!
//! 边界：本侧没有过程内活跃性分析，栈图按「接收槽 + 参数槽 + 返回值槽」的静态帧布局生成
//! 两个 safepoint（入口 pc=0、约定内部调用点 pc=1）。精确调用点 PC 映射、寄存器内活跃根
//! 与真实 liveness 是后续缺口，不在本模块空表敷衍。

use wang_core::checker::FnDef;
use wang_core::hybrid::abi::{
    AbiScalar, AbiSignature, AbiType, ImageId, MethodHandle, MethodKey, TypeHandle,
};
use wang_core::hybrid::stackmap::{Safepoint, SlotKind, ANY_TYPE};

use super::*;

/// 嵌入目标文件的混合元数据数据符号名；wanglib/2 装载时按名定位 WHM1 段。
pub const HYBRID_META_SYMBOL: &str = "wang_hybrid_meta";

impl AotCompiler<'_> {
    /// 把 Wang 静态类型分类为 WyABI v1 ABI 类型。
    fn abi_type_of(&self, ty: &Type) -> AbiType {
        match ty {
            Type::Void => AbiType::Void,
            Type::Bool => AbiType::Scalar(AbiScalar::Bool),
            Type::Int(w) => AbiType::Scalar(match w {
                wang_core::types::IntTy::I8 => AbiScalar::I8,
                wang_core::types::IntTy::I16 => AbiScalar::I16,
                wang_core::types::IntTy::I32 => AbiScalar::I32,
                wang_core::types::IntTy::I64 => AbiScalar::I64,
            }),
            Type::UInt(w) => AbiType::Scalar(match w {
                wang_core::types::UIntTy::U8 => AbiScalar::U8,
                wang_core::types::UIntTy::U16 => AbiScalar::U16,
                wang_core::types::UIntTy::U32 => AbiScalar::U32,
                wang_core::types::UIntTy::U64 => AbiScalar::U64,
            }),
            Type::Float(w) => AbiType::Scalar(match w {
                wang_core::types::FloatTy::F32 => AbiScalar::F32,
                wang_core::types::FloatTy::F64 => AbiScalar::F64,
            }),
            Type::LitInt(_) => AbiType::Scalar(AbiScalar::I64),
            Type::LitFloat(_) => AbiType::Scalar(AbiScalar::F64),
            // 枚举 / 命名 payload 在 ABI 边界按承载整数传递。
            Type::Enum(_) | Type::PayloadEnum(_) => AbiType::Scalar(AbiScalar::I64),
            Type::Str
            | Type::Json
            | Type::Bytes
            | Type::MemView
            | Type::Array(_)
            | Type::List(_)
            | Type::Map(_, _)
            | Type::Set(_)
            | Type::Queue(_)
            | Type::ReadOnlyList(_)
            | Type::ReadOnlyMap(_, _)
            | Type::ReadOnlySet(_)
            | Type::Rc(_)
            | Type::Arc(_)
            | Type::Weak(_)
            | Type::Arena
            | Type::ArenaRef(_)
            | Type::Task
            | Type::TaskResult(_)
            | Type::Channel(_)
            | Type::Cancellation => AbiType::Ref,
            Type::Struct(_) => {
                if self.is_value_type(ty) {
                    // 值结构在寄存器向量内携带；WyABI 按 ≤16 字节聚合描述。
                    AbiType::Aggregate { size: 16, align: 16 }
                } else {
                    AbiType::Ref
                }
            }
            // 内联和、打包列表、SIMD 载体、函数引用、any/泛型擦除边界、裸指针等：
            // 在 AOT 侧都是一个承载字，保守标量，不冒充引用根。
            _ => AbiType::Scalar(AbiScalar::I64),
        }
    }

    /// 帧槽种类：引用槽带静态未知类型句柄，标量槽非根，void 槽已死。
    fn slot_kind_of(&self, ty: &Type) -> SlotKind {
        match self.abi_type_of(ty) {
            AbiType::Void => SlotKind::Dead,
            AbiType::Ref => SlotKind::Ref(ANY_TYPE),
            _ => SlotKind::Scalar,
        }
    }

    /// 按方法参数 / 返回类型构造 WyABI 签名。
    fn hybrid_signature(&self, f: &FnDef) -> AbiSignature {
        let params = f.params.iter().map(|(_, ty)| self.abi_type_of(ty)).collect();
        AbiSignature::new(params, self.abi_type_of(&f.ret))
    }

    /// 为一个可达方法声明入口描述符并生成帧栈图。extern 导入方法不进 native 表。
    pub(super) fn declare_hybrid_method(&mut self, f: &FnDef) -> Option<MethodHandle> {
        if f.is_extern {
            return None;
        }
        let sig = self.hybrid_signature(f);
        // 单编译器镜像内：镜像序号固定 0，owner 暂取模块下标；真实类型表绑定由
        // wanglib/2 镜像装载器完成（见缺口说明）。
        let key = MethodKey::new(ImageId(0), TypeHandle(f.module as u32), &f.name, &sig);
        let handle = self.hybrid.entries.declare(key, sig);

        // 帧字布局：接收槽（仅方法）→ 参数槽 → 返回值槽。
        let mut entry_slots: Vec<SlotKind> = Vec::new();
        if is_method_key(&f.key) {
            entry_slots.push(SlotKind::Ref(ANY_TYPE));
        }
        for (_, ty) in &f.params {
            entry_slots.push(self.slot_kind_of(ty));
        }
        entry_slots.push(SlotKind::Dead); // 入口处返回值槽尚未赋值。

        let mut body_slots = entry_slots.clone();
        let return_slot = body_slots.last_mut().expect("frame has return slot");
        *return_slot = self.slot_kind_of(&f.ret);

        // pc=0 方法入口；pc=1 约定内部调用点。无活跃性分析时两帧描述同一静态布局。
        let _ = self.hybrid.stackmaps.emit_method_stackmap(
            handle,
            vec![
                Safepoint { pc: 0, slots: entry_slots },
                Safepoint { pc: 1, slots: body_slots },
            ],
        );
        Some(handle)
    }
}
