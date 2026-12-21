//! Hybrid AOT 基础层（P0 地基 + P1 标量切片）。
//!
//! - [`abi`]：WyABI v1 调用约定、标识类型、方法槽表、代际句柄表
//! - [`image`]：`wangmeta` 类型镜像、布局哈希、泛型实例化表
//! - [`stackmap`]：safepoint 栈图与 GC 根扫描
//! - [`bytecode`]：WBC v1 寄存器字节码、验证器、解释器
//! - [`lower`]：checked 标量寄存器图 → WBC 字节码
//! - [`container`]：`wanglib/2` 容器（元数据 + 字节码 + 可选源码）
//! - [`build`]：`Build` / `CheckedProject` → `Lib2Image`
//!
//! 规范见 `openspec/changes/wanglib-hybrid-aot/design.md`。

pub mod abi;
pub mod build;
pub mod bytecode;
pub mod container;
pub mod image;
pub mod lower;
pub mod program;
pub mod stackmap;
pub mod vm;
mod wire;

pub use abi::{
    AbiError, AbiScalar, AbiSignature, AbiType, ArgLocation, ArgLocationSlot, CallPlan, FieldHandle,
    Handle, HandleTable, ImageId, MethodEntry, MethodHandle, MethodImpl, MethodKey, MethodTable,
    ReturnLocation, TypeHandle, WY_ABI_VERSION,
};
pub use build::{build_lib2, BuildReport, UnloweredFunction};
pub use bytecode::{CodeUnit, Instruction, MethodCode, MethodSig, Op, RegType, Value, VmError, VmHost};
pub use container::{ArchiveVersion, Lib2Error, Lib2Image, WANGLIB2_MAGIC, WBC_MAGIC, WBC_PRODUCT, WBC_RUNTIME};
pub use image::{
    compute_struct_layout, layout_hash, ExportEntry, ExportKind, FieldDef, FieldLayoutInput,
    ImageError, InstantiationTable, MethodDef, MethodFlags, TypeDef, TypeInstKey, TypeKind,
    TypeLayout, TypeRef, WangImage, WANGMETA_MAGIC, WANGMETA_VERSION,
};
pub use lower::{lower_scalar_graph, CallTarget, LowerError};
pub use stackmap::{FrameDescriptor, Safepoint, SlotKind, StackMap, StackMapError, STACKMAP_VERSION};