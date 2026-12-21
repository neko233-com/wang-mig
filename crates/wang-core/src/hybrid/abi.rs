//! WyABI v1：AOT native 与 WangVM 共用的调用约定与标识。
//!
//! 重要边界：WyABI 的 canonical layout **不等于** `layout::*` 的逻辑数据布局，也不等于
//! 任一平台 C ABI。它是两后端都遵守的中间约定，平台适配层（trampoline / shim）负责映射到
//! 具体寄存器与栈；VM 帧直接按本约定放置实参，因此 VM→AOT 与 AOT→VM 都不需要封送或装箱。
//!
//! 寄存器额度取各目标公共下限：4 个通用实参槽 + 4 个浮点实参槽，溢出按声明顺序进栈，
//! 每栈槽 8 字节。超过 16 字节的聚合按间接传递（调用方分配副本，传指针）；返回超过
//! 16 字节走隐藏 sret 指针并占用第一个通用实参槽。

use std::collections::HashMap;
use std::sync::RwLock;

use sha2::{Digest, Sha256};

/// WyABI 版本。任何布局 / 调用约定变化都必须递增，并与 `wanglib/2` 头里的值比对。
pub const WY_ABI_VERSION: u32 = 1;
/// 通用寄存器实参槽数量（公共下限）。
pub const GPR_ARG_SLOTS: usize = 4;
/// 浮点寄存器实参槽数量（公共下限）。
pub const FPR_ARG_SLOTS: usize = 4;
/// 两个寄存器可承载的最大聚合字节数（返回与传参同规则）。
pub const MAX_REGISTER_AGGREGATE_BYTES: u32 = 16;
/// 栈槽字节数。
pub const STACK_SLOT_BYTES: u32 = 8;

/// 全局镜像序号。热更新只追加，不复用旧代序号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ImageId(pub u32);

/// 全局类型表下标。跨代稳定：同一 `(image, type)` 永远解析到同一个 `TypeHandle`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeHandle(pub u32);

/// 全局字段表下标。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FieldHandle(pub u32);

/// 全局方法槽下标（`MethodTable` 的下标，不是地址）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MethodHandle(pub u32);

/// 方法身份：不依赖源码短名，使用 `(image, owner type, name hash, signature hash)`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MethodKey {
    pub image: ImageId,
    pub owner: TypeHandle,
    pub name_hash: u64,
    pub signature_hash: u64,
}

impl MethodKey {
    pub fn new(image: ImageId, owner: TypeHandle, name: &str, signature: &AbiSignature) -> Self {
        Self {
            image,
            owner,
            name_hash: fnv1a64(name.as_bytes()),
            signature_hash: signature.hash(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiError {
    AbiVersionMismatch { expected: u32, found: u32 },
    InvalidHandle,
    StaleGeneration { current: u32, offered: u32 },
    UnresolvedMethod(MethodHandle),
    DuplicateKey,
    UnboundMethod(MethodHandle),
}

/// 稳定 FNV-1a 64，用于名字哈希；不用于安全用途。
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AbiScalar {
    Bool,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
}

impl AbiScalar {
    pub const fn size(self) -> u32 {
        match self {
            AbiScalar::Bool | AbiScalar::I8 | AbiScalar::U8 => 1,
            AbiScalar::I16 | AbiScalar::U16 => 2,
            AbiScalar::I32 | AbiScalar::U32 | AbiScalar::F32 => 4,
            AbiScalar::I64 | AbiScalar::U64 | AbiScalar::F64 => 8,
        }
    }

    pub const fn is_float(self) -> bool {
        matches!(self, AbiScalar::F32 | AbiScalar::F64)
    }
}

/// WyABI 视角的参数 / 返回类型。`Ref` 是 AOT 侧原生引用或 VM 侧对象引用，
/// 两者都是 8 字节，但跨 GC 边界存放时必须进 [`HandleTable`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AbiType {
    Void,
    Scalar(AbiScalar),
    Ref,
    Aggregate { size: u32, align: u32 },
}

impl AbiType {
    pub const fn size(self) -> u32 {
        match self {
            AbiType::Void => 0,
            AbiType::Scalar(s) => s.size(),
            AbiType::Ref => 8,
            AbiType::Aggregate { size, .. } => size,
        }
    }

    pub const fn is_float(self) -> bool {
        matches!(self, AbiType::Scalar(s) if s.is_float())
    }

    pub const fn is_indirect(self) -> bool {
        matches!(self, AbiType::Aggregate { size, .. } if size > MAX_REGISTER_AGGREGATE_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiSignature {
    pub params: Vec<AbiType>,
    pub ret: AbiType,
}

impl AbiSignature {
    pub fn new(params: Vec<AbiType>, ret: AbiType) -> Self {
        Self { params, ret }
    }

    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + self.params.len() * 9 + 9);
        out.extend_from_slice(&WY_ABI_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.params.len() as u32).to_le_bytes());
        for p in &self.params {
            encode_abi_type(*p, &mut out);
        }
        encode_abi_type(self.ret, &mut out);
        out
    }

    /// 64 位签名哈希（sha256 前 8 字节，小端）。
    pub fn hash(&self) -> u64 {
        let digest = Sha256::digest(self.canonical_bytes());
        let mut b = [0u8; 8];
        b.copy_from_slice(&digest[..8]);
        u64::from_le_bytes(b)
    }

    pub fn plan(&self) -> CallPlan {
        classify(&self.params, self.ret)
    }
}

fn encode_abi_type(ty: AbiType, out: &mut Vec<u8>) {
    match ty {
        AbiType::Void => out.push(0),
        AbiType::Scalar(s) => {
            out.push(1);
            out.push(match s {
                AbiScalar::Bool => 0,
                AbiScalar::I8 => 1,
                AbiScalar::I16 => 2,
                AbiScalar::I32 => 3,
                AbiScalar::I64 => 4,
                AbiScalar::U8 => 5,
                AbiScalar::U16 => 6,
                AbiScalar::U32 => 7,
                AbiScalar::U64 => 8,
                AbiScalar::F32 => 9,
                AbiScalar::F64 => 10,
            });
        }
        AbiType::Ref => out.push(2),
        AbiType::Aggregate { size, align } => {
            out.push(3);
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&align.to_le_bytes());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgLocation {
    /// 第 n 个通用寄存器槽（含 sret 占用的槽）。
    Gpr(u8),
    /// 第 n 个浮点寄存器槽。
    Fpr(u8),
    /// 栈偏移（相对入口栈指针，8 字节对齐）。
    Stack(u32),
    /// 间接：实参是一个指向调用方副本的指针，占用一个通用寄存器槽或栈槽。
    Indirect(ArgLocationSlot),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgLocationSlot {
    Gpr(u8),
    Stack(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnLocation {
    Void,
    Gpr,
    Fpr,
    /// 两个通用寄存器（rax/rdx 一类），聚合 ≤16 字节。
    GprPair,
    /// 隐藏 sret 指针，占第一个通用实参槽，返回值写入调用方缓冲区。
    SretGpr,
    /// 隐藏 sret 指针被溢出到栈上。
    SretStack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallPlan {
    pub locations: Vec<ArgLocation>,
    pub ret: ReturnLocation,
    pub gpr_used: u8,
    pub fpr_used: u8,
    pub stack_bytes: u32,
    /// 含隐藏 sret 实参在内的总实参槽数。
    pub total_arg_slots: u32,
}

/// 按 WyABI v1 计算调用布局。两后端必须共用本函数，不允许各自推导。
pub fn classify(params: &[AbiType], ret: AbiType) -> CallPlan {
    let mut gpr = 0usize;
    let mut fpr = 0usize;
    let mut stack = 0u32;
    let mut locations = Vec::with_capacity(params.len());
    let mut total_slots = 0u32;

    let ret_plan = match ret {
        AbiType::Void => (ReturnLocation::Void, false),
        AbiType::Scalar(s) if s.is_float() => (ReturnLocation::Fpr, false),
        AbiType::Scalar(_) | AbiType::Ref => (ReturnLocation::Gpr, false),
        AbiType::Aggregate { size, .. } if size <= MAX_REGISTER_AGGREGATE_BYTES => {
            (ReturnLocation::GprPair, false)
        }
        AbiType::Aggregate { .. } => (ReturnLocation::SretStack, true),
    };
    let ret_location = if ret_plan.1 {
        // 隐藏 sret 指针：占一个实参槽。
        total_slots += 1;
        if gpr < GPR_ARG_SLOTS {
            gpr += 1;
            ReturnLocation::SretGpr
        } else {
            stack += STACK_SLOT_BYTES;
            ReturnLocation::SretStack
        }
    } else {
        ret_plan.0
    };

    for &p in params {
        if p.is_indirect() {
            total_slots += 1;
            if gpr < GPR_ARG_SLOTS {
                let slot = gpr as u8;
                gpr += 1;
                locations.push(ArgLocation::Indirect(ArgLocationSlot::Gpr(slot)));
            } else {
                let off = stack;
                stack += STACK_SLOT_BYTES;
                locations.push(ArgLocation::Indirect(ArgLocationSlot::Stack(off)));
            }
            continue;
        }
        if p.is_float() {
            if fpr < FPR_ARG_SLOTS {
                let slot = fpr as u8;
                fpr += 1;
                locations.push(ArgLocation::Fpr(slot));
            } else {
                let off = stack;
                stack += STACK_SLOT_BYTES;
                locations.push(ArgLocation::Stack(off));
            }
            total_slots += 1;
            continue;
        }
        let slots = match p {
            AbiType::Aggregate { size, .. } if size > 8 => 2,
            AbiType::Void => 0,
            _ => 1,
        };
        total_slots += slots as u32;
        if slots == 0 {
            locations.push(ArgLocation::Gpr(0));
            continue;
        }
        if gpr + slots <= GPR_ARG_SLOTS {
            let first = gpr as u8;
            gpr += slots;
            locations.push(ArgLocation::Gpr(first));
        } else {
            let off = stack;
            stack += STACK_SLOT_BYTES * slots as u32;
            locations.push(ArgLocation::Stack(off));
        }
    }

    CallPlan {
        locations,
        ret: ret_location,
        gpr_used: gpr as u8,
        fpr_used: fpr as u8,
        stack_bytes: stack,
        total_arg_slots: total_slots,
    }
}

/// 方法在方法槽表里的实现。AOT→VM 与 VM→AOT 都只经过槽里的这个值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodImpl {
    Unresolved,
    /// WyABI 入口地址（AOT 生成代码 / trampoline）。
    Native { entry: usize },
    /// 字节码单元序号 + 方法索引（`CodeUnit` 内）。
    Interpreted { unit: u32, method: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MethodEntry {
    pub key: MethodKey,
    pub generation: u32,
    pub imp: MethodImpl,
}

/// 全局方法槽表：槽位按 `MethodKey` 稳定分配；热更新改绑更高 `generation`，
/// 旧帧带旧 generation 继续解析旧实现（旧代代码在退出前不回收）。
#[derive(Default)]
pub struct MethodTable {
    entries: RwLock<Vec<MethodEntry>>,
    index: RwLock<HashMap<MethodKey, MethodHandle>>,
}

impl MethodTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn declare(&self, key: MethodKey) -> MethodHandle {
        if let Some(h) = self.index.read().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return *h;
        }
        let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let mut index = self.index.write().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = index.get(&key) {
            return *h;
        }
        let handle = MethodHandle(entries.len() as u32);
        entries.push(MethodEntry {
            key,
            generation: 0,
            imp: MethodImpl::Unresolved,
        });
        index.insert(key, handle);
        handle
    }

    pub fn handle_of(&self, key: &MethodKey) -> Option<MethodHandle> {
        self.index.read().unwrap_or_else(|e| e.into_inner()).get(key).copied()
    }

    pub fn key_of(&self, handle: MethodHandle) -> Option<MethodKey> {
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(handle.0 as usize)
            .map(|e| e.key)
    }

    pub fn get(&self, handle: MethodHandle) -> Result<MethodEntry, AbiError> {
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(handle.0 as usize)
            .copied()
            .ok_or(AbiError::InvalidHandle)
    }

    /// 改绑前快照槽位；装载失败时用于回滚到旧代实现。
    pub fn snapshot(&self, handle: MethodHandle) -> Option<(MethodHandle, MethodEntry)> {
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(handle.0 as usize)
            .copied()
            .map(|entry| (handle, entry))
    }

    /// 按快照恢复槽位实现与代际（回滚路径）。
    pub fn restore(&self, handle: MethodHandle, entry: MethodEntry) {
        let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = entries.get_mut(handle.0 as usize) {
            slot.generation = entry.generation;
            slot.imp = entry.imp;
        }
    }

    /// 首次绑定：只接受 `Unresolved` 槽，写入 generation 1。
    pub fn bind(&self, handle: MethodHandle, imp: MethodImpl) -> Result<MethodEntry, AbiError> {
        if imp == MethodImpl::Unresolved {
            return Err(AbiError::UnboundMethod(handle));
        }
        let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get_mut(handle.0 as usize).ok_or(AbiError::InvalidHandle)?;
        if entry.imp != MethodImpl::Unresolved {
            return Err(AbiError::DuplicateKey);
        }
        entry.generation = 1;
        entry.imp = imp;
        Ok(*entry)
    }

    /// 热更新改绑：generation 必须严格递增，旧代实现由调用方按代际保留。
    pub fn rebind(
        &self,
        handle: MethodHandle,
        generation: u32,
        imp: MethodImpl,
    ) -> Result<MethodEntry, AbiError> {
        if imp == MethodImpl::Unresolved {
            return Err(AbiError::UnboundMethod(handle));
        }
        let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get_mut(handle.0 as usize).ok_or(AbiError::InvalidHandle)?;
        if generation <= entry.generation {
            return Err(AbiError::StaleGeneration {
                current: entry.generation,
                offered: generation,
            });
        }
        entry.generation = generation;
        entry.imp = imp;
        Ok(*entry)
    }

    pub fn len(&self) -> usize {
        self.entries.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 代际句柄：低 32 位槽下标，高 32 位代际。VM 帧与跨 AOT/VM 存活的引用一律以它表示，
/// GC 根扫描只需遍历句柄表，不依赖机器栈上的精确引用图。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Handle(u64);

impl Handle {
    pub fn index(self) -> u32 {
        (self.0 & 0xffff_ffff) as u32
    }

    pub fn generation(self) -> u32 {
        (self.0 >> 32) as u32
    }

    fn pack(index: u32, generation: u32) -> Self {
        Handle((u64::from(generation) << 32) | u64::from(index))
    }
}

struct HandleSlot {
    generation: u32,
    value: usize,
    ty: TypeHandle,
    occupied: bool,
    marked: bool,
}

/// 代际句柄表：GC 的根集合 + 跨边界引用存放处。
/// 槽位复用时代际递增，旧句柄自动失效（ABA 防护）。
#[derive(Default)]
pub struct HandleTable {
    slots: Vec<HandleSlot>,
    free: Vec<u32>,
    live: usize,
}

impl HandleTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, value: usize, ty: TypeHandle) -> Handle {
        self.live += 1;
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.generation = next_generation(slot.generation);
            slot.value = value;
            slot.ty = ty;
            slot.occupied = true;
            slot.marked = false;
            return Handle::pack(index, slot.generation);
        }
        let index = self.slots.len() as u32;
        self.slots.push(HandleSlot {
            generation: 1,
            value,
            ty,
            occupied: true,
            marked: false,
        });
        Handle::pack(index, 1)
    }

    fn slot(&self, handle: Handle) -> Option<&HandleSlot> {
        let slot = self.slots.get(handle.index() as usize)?;
        if !slot.occupied || slot.generation != handle.generation() {
            return None;
        }
        Some(slot)
    }

    pub fn get(&self, handle: Handle) -> Option<usize> {
        self.slot(handle).map(|s| s.value)
    }

    pub fn type_of(&self, handle: Handle) -> Option<TypeHandle> {
        self.slot(handle).map(|s| s.ty)
    }

    pub fn remove(&mut self, handle: Handle) -> bool {
        let Some(slot) = self.slots.get_mut(handle.index() as usize) else {
            return false;
        };
        if !slot.occupied || slot.generation != handle.generation() {
            return false;
        }
        slot.occupied = false;
        slot.marked = false;
        slot.value = 0;
        let index = handle.index();
        self.free.push(index);
        self.live -= 1;
        true
    }

    pub fn live(&self) -> usize {
        self.live
    }

    /// 开始一轮 GC：清空所有标记。
    pub fn begin_gc(&mut self) {
        for slot in &mut self.slots {
            slot.marked = false;
        }
    }

    /// 标记一个根。句柄失效时返回 false。
    pub fn mark(&mut self, handle: Handle) -> bool {
        let Some(slot) = self.slots.get_mut(handle.index() as usize) else {
            return false;
        };
        if !slot.occupied || slot.generation != handle.generation() {
            return false;
        }
        slot.marked = true;
        true
    }

    /// 回收未标记槽位，返回回收数量。
    pub fn sweep(&mut self) -> usize {
        let mut removed = 0;
        for index in 0..self.slots.len() {
            let slot = &mut self.slots[index];
            if slot.occupied && !slot.marked {
                slot.occupied = false;
                slot.value = 0;
                self.free.push(index as u32);
                self.live -= 1;
                removed += 1;
            }
        }
        removed
    }

    /// 当前全部存活句柄（供 GC 遍历根）。
    pub fn live_handles(&self) -> Vec<Handle> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.occupied)
            .map(|(i, s)| Handle::pack(i as u32, s.generation))
            .collect()
    }
}

fn next_generation(current: u32) -> u32 {
    let next = current.wrapping_add(1);
    if next == 0 {
        1
    } else {
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_scalars_and_overflow() {
        let sig = AbiSignature::new(
            vec![
                AbiType::Scalar(AbiScalar::I64),
                AbiType::Scalar(AbiScalar::F64),
                AbiType::Scalar(AbiScalar::I32),
                AbiType::Ref,
                AbiType::Scalar(AbiScalar::U8),
                AbiType::Scalar(AbiScalar::I32),
            ],
            AbiType::Scalar(AbiScalar::I64),
        );
        let plan = sig.plan();
        assert_eq!(plan.locations[0], ArgLocation::Gpr(0));
        assert_eq!(plan.locations[1], ArgLocation::Fpr(0));
        assert_eq!(plan.locations[2], ArgLocation::Gpr(1));
        assert_eq!(plan.locations[3], ArgLocation::Gpr(2)); // Ref
        assert_eq!(plan.locations[4], ArgLocation::Gpr(3)); // 第 4 个通用实参填满
        // 第 5 个通用实参溢出到栈；浮点不占通用槽。
        assert_eq!(plan.locations[5], ArgLocation::Stack(0));
        assert_eq!(plan.stack_bytes, 8);
        assert_eq!(plan.ret, ReturnLocation::Gpr);
    }

    #[test]
    fn classify_aggregate_and_sret() {
        let big = AbiType::Aggregate { size: 24, align: 8 };
        let sixteen = AbiType::Aggregate { size: 16, align: 8 };
        let sig = AbiSignature::new(vec![sixteen, big], big);
        let plan = sig.plan();
        // 返回值 >16 字节：隐藏 sret 占 Gpr(0)。
        assert_eq!(plan.ret, ReturnLocation::SretGpr);
        // 16 字节聚合占两个 GPR：Gpr(1), Gpr(2) 起。
        assert_eq!(plan.locations[0], ArgLocation::Gpr(1));
        // 24 字节聚合间接传递，Gpr 只剩一个槽，占 Gpr(3) 指针。
        assert_eq!(plan.locations[1], ArgLocation::Indirect(ArgLocationSlot::Gpr(3)));
        assert_eq!(plan.gpr_used, 4);
        assert_eq!(plan.stack_bytes, 0);
    }

    #[test]
    fn signature_hash_is_stable_and_distinguishes() {
        let a = AbiSignature::new(vec![AbiType::Scalar(AbiScalar::I64)], AbiType::Void);
        let b = AbiSignature::new(vec![AbiType::Scalar(AbiScalar::I32)], AbiType::Void);
        assert_eq!(a.hash(), a.clone().hash());
        assert_ne!(a.hash(), b.hash());
    }

    #[test]
    fn method_table_bind_and_rebind_requires_newer_generation() {
        let table = MethodTable::new();
        let sig = AbiSignature::new(vec![AbiType::Scalar(AbiScalar::I64)], AbiType::Scalar(AbiScalar::I64));
        let key = MethodKey::new(ImageId(1), TypeHandle(2), "Add", &sig);
        let h = table.declare(key);
        assert_eq!(h, table.declare(key));
        assert_eq!(table.get(h).unwrap().imp, MethodImpl::Unresolved);

        let e1 = table.bind(h, MethodImpl::Native { entry: 0x1000 }).unwrap();
        assert_eq!(e1.generation, 1);
        assert!(matches!(table.bind(h, MethodImpl::Native { entry: 0x2000 }), Err(AbiError::DuplicateKey)));

        let e2 = table
            .rebind(h, 2, MethodImpl::Interpreted { unit: 0, method: 3 })
            .unwrap();
        assert_eq!(e2.generation, 2);
        assert_eq!(
            table.rebind(h, 2, MethodImpl::Unresolved),
            Err(AbiError::UnboundMethod(h))
        );
        assert_eq!(
            table.rebind(h, 1, MethodImpl::Native { entry: 1 }),
            Err(AbiError::StaleGeneration { current: 2, offered: 1 })
        );
    }

    #[test]
    fn snapshot_and_restore_rolls_back_rebind() {
        let table = MethodTable::new();
        let sig = AbiSignature::new(vec![AbiType::Scalar(AbiScalar::I64)], AbiType::Void);
        let key = MethodKey::new(ImageId(1), TypeHandle(2), "Add", &sig);
        let h = table.declare(key);
        table.bind(h, MethodImpl::Native { entry: 0x1000 }).unwrap();
        let snap = table.snapshot(h).unwrap();

        table.rebind(h, 2, MethodImpl::Interpreted { unit: 0, method: 3 }).unwrap();
        assert_eq!(table.get(h).unwrap().generation, 2);

        table.restore(snap.0, snap.1);
        let after = table.get(h).unwrap();
        assert_eq!(after.generation, 1);
        assert_eq!(after.imp, MethodImpl::Native { entry: 0x1000 });
    }

    #[test]
    fn handle_table_generation_prevents_aba_and_sweeps_unmarked() {
        let mut t = HandleTable::new();
        let a = t.insert(0x100, TypeHandle(7));
        let b = t.insert(0x200, TypeHandle(8));
        assert_eq!(t.get(b), Some(0x200));
        assert_eq!(t.live(), 2);

        assert!(t.remove(a));
        assert_eq!(t.get(a), None);
        assert!(!t.remove(a));

        // 复用槽位后代际递增，旧句柄仍无效。
        let c = t.insert(0x300, TypeHandle(9));
        assert_eq!(c.index(), a.index());
        assert_ne!(c.generation(), a.generation());
        assert_eq!(t.get(a), None);
        assert_eq!(t.get(c), Some(0x300));
        assert_eq!(t.type_of(c), Some(TypeHandle(9)));

        t.begin_gc();
        assert!(t.mark(c));
        assert!(!t.mark(a));
        assert_eq!(t.sweep(), 1); // b 未标记被回收
        assert_eq!(t.live(), 1);
        assert_eq!(t.live_handles(), vec![c]);
    }
}