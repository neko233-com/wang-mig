//! AOT 侧 WyABI v1 入口描述符与逐方法发射。
//!
//! 方法身份、签名 hash、参数 / 返回分类严格复用 [`wang_core::hybrid::abi`] 的 WyABI v1
//! 规则，本模块只做 AOT 产物侧的描述符收集、跳板编码，以及可被 `wanglib/1` 运行时
//! （轨道 2）直接消费的二进制段。分类结果由 [`AbiSignature::plan`] 产出，不在本模块内
//! 重新推导。

use std::collections::HashMap;

use wang_core::hybrid::abi::{
    AbiError, AbiScalar, AbiSignature, AbiType, ArgLocation, ArgLocationSlot, CallPlan,
    ImageId, MethodHandle, MethodImpl, MethodKey, ReturnLocation, TypeHandle, WY_ABI_VERSION,
};

/// 入口描述符段魔数（WyABI v1 entry）。
pub const ENTRY_MAGIC: &[u8; 4] = b"WYA1";

/// 跳板种类：AOT 生成代码与 VM 帧之间按 [`CallPlan`] 映射实参。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrampolineKind {
    /// AOT 代码直接进入，无跳板；入口即 native 函数。
    DirectNative,
    /// AOT 侧跳板到解释器帧：跳板按 CallPlan 把寄存器 / 栈槽实参搬进 VM 帧。
    ToInterpreter { unit: u32, method: u32 },
    /// 解释器跳板到 AOT native：按 CallPlan 建 native 调用帧并进入 `entry`。
    ToNative { entry: usize },
}

impl TrampolineKind {
    /// 映射回 abi 层的 [`MethodImpl`]，供方法槽表绑定。
    pub fn to_impl(self) -> MethodImpl {
        match self {
            TrampolineKind::DirectNative => MethodImpl::Native { entry: 0 },
            TrampolineKind::ToInterpreter { unit, method } => MethodImpl::Interpreted { unit, method },
            TrampolineKind::ToNative { entry } => MethodImpl::Native { entry },
        }
    }
}

/// 单个可导出 AOT 方法的入口描述符。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodAotEntry {
    pub handle: MethodHandle,
    pub key: MethodKey,
    /// 代际；首次绑定为 1，热更新严格递增。
    pub generation: u32,
    pub signature: AbiSignature,
    pub plan: CallPlan,
    pub trampoline: TrampolineKind,
    /// AOT 生成入口相对对象基址的偏移；未落码为 0。
    pub entry_offset: u64,
}

impl MethodAotEntry {
    /// 按 WyABI 规则计算调用布局后构造描述符。
    pub fn new(
        handle: MethodHandle,
        key: MethodKey,
        signature: AbiSignature,
        trampoline: TrampolineKind,
    ) -> Self {
        let plan = signature.plan();
        Self {
            handle,
            key,
            generation: 0,
            signature,
            plan,
            trampoline,
            entry_offset: 0,
        }
    }

    pub fn key(&self) -> MethodKey {
        self.key
    }

    /// 跳板对应的方法槽实现。
    pub fn method_impl(&self) -> MethodImpl {
        self.trampoline.to_impl()
    }
}

/// 逐方法入口描述符表：按 `MethodKey` 稳定分配槽位，供 AOT 产物与 `wanglib/1` 运行时对齐。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AotEntryTable {
    entries: Vec<MethodAotEntry>,
    by_handle: HashMap<MethodHandle, usize>,
    by_key: HashMap<MethodKey, MethodHandle>,
}

impl AotEntryTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// 声明一个方法槽；重复声明同一 `MethodKey` 返回既有句柄。
    pub fn declare(&mut self, key: MethodKey, signature: AbiSignature) -> MethodHandle {
        if let Some(&handle) = self.by_key.get(&key) {
            return handle;
        }
        let handle = MethodHandle(self.entries.len() as u32);
        let entry = MethodAotEntry::new(handle, key, signature, TrampolineKind::DirectNative);
        self.by_handle.insert(handle, self.entries.len());
        self.by_key.insert(key, handle);
        self.entries.push(entry);
        handle
    }

    /// 首次绑定：只接受未绑定槽，写入代际 1。
    pub fn bind(
        &mut self,
        handle: MethodHandle,
        trampoline: TrampolineKind,
        entry_offset: u64,
    ) -> Result<&MethodAotEntry, AbiError> {
        let &index = self.by_handle.get(&handle).ok_or(AbiError::InvalidHandle)?;
        let entry = &mut self.entries[index];
        if entry.generation != 0 {
            return Err(AbiError::DuplicateKey);
        }
        entry.generation = 1;
        entry.trampoline = trampoline;
        entry.entry_offset = entry_offset;
        Ok(&self.entries[index])
    }

    /// 热更新改绑：代际必须严格递增。
    pub fn rebind(
        &mut self,
        handle: MethodHandle,
        generation: u32,
        trampoline: TrampolineKind,
        entry_offset: u64,
    ) -> Result<&MethodAotEntry, AbiError> {
        let &index = self.by_handle.get(&handle).ok_or(AbiError::InvalidHandle)?;
        let entry = &mut self.entries[index];
        if generation <= entry.generation {
            return Err(AbiError::StaleGeneration {
                current: entry.generation,
                offered: generation,
            });
        }
        entry.generation = generation;
        entry.trampoline = trampoline;
        entry.entry_offset = entry_offset;
        Ok(&self.entries[index])
    }

    /// 逐方法发射 API：按句柄取出入口描述符。
    pub fn emit_method_abi(&self, handle: MethodHandle) -> Option<&MethodAotEntry> {
        self.by_handle.get(&handle).map(|&i| &self.entries[i])
    }

    pub fn get(&self, handle: MethodHandle) -> Option<&MethodAotEntry> {
        self.emit_method_abi(handle)
    }

    pub fn handle_of(&self, key: &MethodKey) -> Option<MethodHandle> {
        self.by_key.get(key).copied()
    }

    pub fn key_of(&self, handle: MethodHandle) -> Option<MethodKey> {
        self.by_handle.get(&handle).map(|&i| self.entries[i].key)
    }

    pub fn entries(&self) -> &[MethodAotEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 编码为入口描述符二进制段，供 `wanglib/1` 运行时装载。
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        out.extend_from_slice(ENTRY_MAGIC);
        out.extend_from_slice(&WY_ABI_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for entry in &self.entries {
            encode_entry(entry, &mut out);
        }
        out
    }

    /// 从入口描述符二进制段解码；校验魔数、WyABI 版本与尾部完整性。
    pub fn decode(bytes: &[u8]) -> Result<Self, EntryDecodeError> {
        let mut reader = Reader { bytes, pos: 0 };
        let magic = reader.take(4)?;
        if magic != ENTRY_MAGIC.as_slice() {
            return Err(EntryDecodeError::BadMagic);
        }
        let version = reader.u32()?;
        if version != WY_ABI_VERSION {
            return Err(EntryDecodeError::BadVersion(version));
        }
        let count = reader.u32()? as usize;
        let mut table = AotEntryTable::default();
        for _ in 0..count {
            let handle = MethodHandle(reader.u32()?);
            if table.by_handle.contains_key(&handle) {
                return Err(EntryDecodeError::DuplicateHandle(handle));
            }
            let key = MethodKey {
                image: ImageId(reader.u32()?),
                owner: TypeHandle(reader.u32()?),
                name_hash: reader.u64()?,
                signature_hash: reader.u64()?,
            };
            let generation = reader.u32()?;
            let trampoline = decode_trampoline(&mut reader)?;
            let entry_offset = reader.u64()?;
            let signature = decode_signature(&mut reader)?;
            let plan = decode_plan(&mut reader)?;
            let entry = MethodAotEntry {
                handle,
                key,
                generation,
                signature,
                plan,
                trampoline,
                entry_offset,
            };
            table.by_handle.insert(handle, table.entries.len());
            table.by_key.insert(key, handle);
            table.entries.push(entry);
        }
        if reader.remaining() != 0 {
            return Err(EntryDecodeError::TrailingBytes);
        }
        Ok(table)
    }
}

fn encode_entry(entry: &MethodAotEntry, out: &mut Vec<u8>) {
    out.extend_from_slice(&entry.handle.0.to_le_bytes());
    out.extend_from_slice(&entry.key.image.0.to_le_bytes());
    out.extend_from_slice(&entry.key.owner.0.to_le_bytes());
    out.extend_from_slice(&entry.key.name_hash.to_le_bytes());
    out.extend_from_slice(&entry.key.signature_hash.to_le_bytes());
    out.extend_from_slice(&entry.generation.to_le_bytes());
    match entry.trampoline {
        TrampolineKind::DirectNative => out.push(0),
        TrampolineKind::ToInterpreter { unit, method } => {
            out.push(1);
            out.extend_from_slice(&unit.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
        }
        TrampolineKind::ToNative { entry } => {
            out.push(2);
            out.extend_from_slice(&(entry as u64).to_le_bytes());
        }
    }
    out.extend_from_slice(&entry.entry_offset.to_le_bytes());
    out.extend_from_slice(&(entry.signature.params.len() as u32).to_le_bytes());
    for param in &entry.signature.params {
        encode_type(*param, out);
    }
    encode_type(entry.signature.ret, out);
    encode_plan(&entry.plan, out);
}

fn encode_type(ty: AbiType, out: &mut Vec<u8>) {
    match ty {
        AbiType::Void => out.push(0),
        AbiType::Scalar(s) => {
            out.push(1);
            out.push(scalar_tag(s));
        }
        AbiType::Ref => out.push(2),
        AbiType::Aggregate { size, align } => {
            out.push(3);
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&align.to_le_bytes());
        }
    }
}

fn scalar_tag(s: AbiScalar) -> u8 {
    match s {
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
    }
}

fn encode_plan(plan: &CallPlan, out: &mut Vec<u8>) {
    out.extend_from_slice(&(plan.locations.len() as u32).to_le_bytes());
    for loc in &plan.locations {
        match loc {
            ArgLocation::Gpr(n) => {
                out.push(0);
                out.push(*n);
            }
            ArgLocation::Fpr(n) => {
                out.push(1);
                out.push(*n);
            }
            ArgLocation::Stack(off) => {
                out.push(2);
                out.extend_from_slice(&off.to_le_bytes());
            }
            ArgLocation::Indirect(slot) => {
                out.push(3);
                match slot {
                    ArgLocationSlot::Gpr(n) => {
                        out.push(0);
                        out.push(*n);
                    }
                    ArgLocationSlot::Stack(off) => {
                        out.push(1);
                        out.extend_from_slice(&off.to_le_bytes());
                    }
                }
            }
        }
    }
    out.push(match plan.ret {
        ReturnLocation::Void => 0,
        ReturnLocation::Gpr => 1,
        ReturnLocation::Fpr => 2,
        ReturnLocation::GprPair => 3,
        ReturnLocation::SretGpr => 4,
        ReturnLocation::SretStack => 5,
    });
    out.push(plan.gpr_used);
    out.push(plan.fpr_used);
    out.extend_from_slice(&plan.stack_bytes.to_le_bytes());
    out.extend_from_slice(&plan.total_arg_slots.to_le_bytes());
}

fn decode_trampoline(reader: &mut Reader<'_>) -> Result<TrampolineKind, EntryDecodeError> {
    Ok(match reader.u8()? {
        0 => TrampolineKind::DirectNative,
        1 => TrampolineKind::ToInterpreter {
            unit: reader.u32()?,
            method: reader.u32()?,
        },
        2 => TrampolineKind::ToNative {
            entry: reader.u64()? as usize,
        },
        tag => return Err(EntryDecodeError::BadLocationTag(tag)),
    })
}

fn decode_signature(reader: &mut Reader<'_>) -> Result<AbiSignature, EntryDecodeError> {
    let params_len = reader.u32()? as usize;
    let mut params = Vec::with_capacity(params_len);
    for _ in 0..params_len {
        params.push(decode_type(reader)?);
    }
    let ret = decode_type(reader)?;
    Ok(AbiSignature::new(params, ret))
}

fn decode_type(reader: &mut Reader<'_>) -> Result<AbiType, EntryDecodeError> {
    Ok(match reader.u8()? {
        0 => AbiType::Void,
        1 => AbiType::Scalar(decode_scalar(reader)?),
        2 => AbiType::Ref,
        3 => AbiType::Aggregate {
            size: reader.u32()?,
            align: reader.u32()?,
        },
        tag => return Err(EntryDecodeError::BadTypeTag(tag)),
    })
}

fn decode_scalar(reader: &mut Reader<'_>) -> Result<AbiScalar, EntryDecodeError> {
    Ok(match reader.u8()? {
        0 => AbiScalar::Bool,
        1 => AbiScalar::I8,
        2 => AbiScalar::I16,
        3 => AbiScalar::I32,
        4 => AbiScalar::I64,
        5 => AbiScalar::U8,
        6 => AbiScalar::U16,
        7 => AbiScalar::U32,
        8 => AbiScalar::U64,
        9 => AbiScalar::F32,
        10 => AbiScalar::F64,
        tag => return Err(EntryDecodeError::BadScalarTag(tag)),
    })
}

fn decode_plan(reader: &mut Reader<'_>) -> Result<CallPlan, EntryDecodeError> {
    let locations_len = reader.u32()? as usize;
    let mut locations = Vec::with_capacity(locations_len);
    for _ in 0..locations_len {
        locations.push(decode_location(reader)?);
    }
    let ret = match reader.u8()? {
        0 => ReturnLocation::Void,
        1 => ReturnLocation::Gpr,
        2 => ReturnLocation::Fpr,
        3 => ReturnLocation::GprPair,
        4 => ReturnLocation::SretGpr,
        5 => ReturnLocation::SretStack,
        tag => return Err(EntryDecodeError::BadReturnTag(tag)),
    };
    let gpr_used = reader.u8()?;
    let fpr_used = reader.u8()?;
    let stack_bytes = reader.u32()?;
    let total_arg_slots = reader.u32()?;
    Ok(CallPlan {
        locations,
        ret,
        gpr_used,
        fpr_used,
        stack_bytes,
        total_arg_slots,
    })
}

fn decode_location(reader: &mut Reader<'_>) -> Result<ArgLocation, EntryDecodeError> {
    Ok(match reader.u8()? {
        0 => ArgLocation::Gpr(reader.u8()?),
        1 => ArgLocation::Fpr(reader.u8()?),
        2 => ArgLocation::Stack(reader.u32()?),
        3 => ArgLocation::Indirect(match reader.u8()? {
            0 => ArgLocationSlot::Gpr(reader.u8()?),
            1 => ArgLocationSlot::Stack(reader.u32()?),
            tag => return Err(EntryDecodeError::BadSlotTag(tag)),
        }),
        tag => return Err(EntryDecodeError::BadLocationTag(tag)),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryDecodeError {
    Truncated,
    BadMagic,
    BadVersion(u32),
    BadLocationTag(u8),
    BadReturnTag(u8),
    BadSlotTag(u8),
    BadScalarTag(u8),
    BadTypeTag(u8),
    DuplicateHandle(MethodHandle),
    TrailingBytes,
}

impl std::fmt::Display for EntryDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for EntryDecodeError {}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], EntryDecodeError> {
        let end = self.pos.checked_add(n).ok_or(EntryDecodeError::Truncated)?;
        let slice = self.bytes.get(self.pos..end).ok_or(EntryDecodeError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, EntryDecodeError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, EntryDecodeError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, EntryDecodeError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_signature() -> AbiSignature {
        AbiSignature::new(
            vec![
                AbiType::Scalar(AbiScalar::I64),
                AbiType::Scalar(AbiScalar::F64),
                AbiType::Scalar(AbiScalar::Bool),
                AbiType::Ref,
            ],
            AbiType::Scalar(AbiScalar::I32),
        )
    }

    #[test]
    fn signature_hash_is_stable_and_distinguishes() {
        let a = sample_signature();
        let b = AbiSignature::new(
            vec![
                AbiType::Scalar(AbiScalar::I64),
                AbiType::Scalar(AbiScalar::F64),
                AbiType::Scalar(AbiScalar::Bool),
                AbiType::Ref,
            ],
            AbiType::Scalar(AbiScalar::I64),
        );
        assert_eq!(a.hash(), a.clone().hash());
        assert_ne!(a.hash(), b.hash());
    }

    #[test]
    fn classifies_int_float_bool_ref_and_aggregate() {
        let plan = sample_signature().plan();
        assert_eq!(plan.locations[0], ArgLocation::Gpr(0));
        assert_eq!(plan.locations[1], ArgLocation::Fpr(0));
        assert_eq!(plan.locations[2], ArgLocation::Gpr(1));
        assert_eq!(plan.locations[3], ArgLocation::Gpr(2));
        assert_eq!(plan.ret, ReturnLocation::Gpr);

        let big = AbiType::Aggregate { size: 24, align: 8 };
        let agg = AbiType::Aggregate { size: 16, align: 8 };
        let plan = AbiSignature::new(vec![agg, big], big).plan();
        assert_eq!(plan.ret, ReturnLocation::SretGpr);
        assert_eq!(plan.locations[0], ArgLocation::Gpr(1));
        assert_eq!(plan.locations[1], ArgLocation::Indirect(ArgLocationSlot::Gpr(3)));
    }

    #[test]
    fn declare_bind_rebind_follows_method_table_rules() {
        let mut table = AotEntryTable::new();
        let key = MethodKey::new(ImageId(1), TypeHandle(2), "Add", &sample_signature());
        let handle = table.declare(key, sample_signature());
        assert_eq!(handle, table.declare(key, sample_signature()));
        assert_eq!(table.emit_method_abi(handle).unwrap().generation, 0);

        let bound = table
            .bind(handle, TrampolineKind::ToNative { entry: 0x1000 }, 0)
            .unwrap();
        assert_eq!(bound.generation, 1);
        assert_eq!(bound.method_impl(), MethodImpl::Native { entry: 0x1000 });
        assert!(table
            .bind(handle, TrampolineKind::DirectNative, 0)
            .is_err());

        let rebound = table
            .rebind(handle, 2, TrampolineKind::ToInterpreter { unit: 0, method: 3 }, 16)
            .unwrap();
        assert_eq!(rebound.generation, 2);
        assert_eq!(
            rebound.method_impl(),
            MethodImpl::Interpreted { unit: 0, method: 3 }
        );
        assert!(table.rebind(handle, 2, TrampolineKind::DirectNative, 0).is_err());
    }

    #[test]
    fn entry_table_encode_decode_roundtrip() {
        let mut table = AotEntryTable::new();
        let sig = sample_signature();
        let key = MethodKey::new(ImageId(7), TypeHandle(9), "Mul", &sig);
        let handle = table.declare(key, sig);
        table
            .bind(handle, TrampolineKind::ToInterpreter { unit: 2, method: 5 }, 32)
            .unwrap();

        let other = AbiSignature::new(vec![AbiType::Ref], AbiType::Void);
        let other_key = MethodKey::new(ImageId(7), TypeHandle(9), "Drop", &other);
        let other_handle = table.declare(other_key, other);
        table
            .bind(other_handle, TrampolineKind::DirectNative, 64)
            .unwrap();

        let bytes = table.encode();
        let back = AotEntryTable::decode(&bytes).unwrap();
        assert_eq!(table, back);
        assert_eq!(back.handle_of(&key), Some(handle));
        assert_eq!(back.key_of(other_handle), Some(other_key));
    }

    #[test]
    fn decode_rejects_bad_magic_version_and_trailing() {
        let mut table = AotEntryTable::new();
        let sig = sample_signature();
        let key = MethodKey::new(ImageId(1), TypeHandle(2), "X", &sig);
        table.declare(key, sig);

        let mut bytes = table.encode();
        bytes[0] = b'X';
        assert_eq!(AotEntryTable::decode(&bytes), Err(EntryDecodeError::BadMagic));

        let mut bytes = table.encode();
        bytes[4] = 9;
        assert_eq!(
            AotEntryTable::decode(&bytes),
            Err(EntryDecodeError::BadVersion(9))
        );

        let bytes = table.encode();
        assert_eq!(
            AotEntryTable::decode(&bytes[..bytes.len() - 1]),
            Err(EntryDecodeError::Truncated)
        );
    }
}
