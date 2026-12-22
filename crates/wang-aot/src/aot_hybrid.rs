//! AOT 混合产物元数据：WyABI v1 入口描述符表 + 逐方法栈图表。
//!
//! 这是 AOT 发射路径挂到现有产物元数据位置的表：现有 native COFF 产物只带计数器与
//! 符号清单，尚未带函数 / 帧描述符；本模块把两类表打包成一段可被 `wanglib/1` 运行时
//! （轨道 2）直接解码的二进制段。

use crate::aot_entry::{AotEntryTable, EntryDecodeError};
use crate::aot_stackmap::{AotStackMapTable, StackMapTableError};

/// 混合元数据段魔数。
pub const HYBRID_META_MAGIC: &[u8; 4] = b"WHM1";

/// 两类表的合并产物；`entries` 与 `stackmaps` 按同一套 [`MethodHandle`] 对齐。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AotHybridMeta {
    pub entries: AotEntryTable,
    pub stackmaps: AotStackMapTable,
}

impl AotHybridMeta {
    pub fn new() -> Self {
        Self::default()
    }

    /// 编码为混合元数据段：魔数 → 版本 → 入口段 → 栈图段。
    pub fn encode(&self) -> Vec<u8> {
        let entry_bytes = self.entries.encode();
        let stackmap_bytes = self.stackmaps.encode();
        let mut out = Vec::with_capacity(16 + entry_bytes.len() + stackmap_bytes.len());
        out.extend_from_slice(HYBRID_META_MAGIC);
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(entry_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&entry_bytes);
        out.extend_from_slice(&(stackmap_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&stackmap_bytes);
        out
    }

    /// 从混合元数据段解码。
    pub fn decode(bytes: &[u8]) -> Result<Self, HybridMetaDecodeError> {
        let mut pos = 0usize;
        let take = |n: usize, pos: &mut usize| -> Result<&[u8], HybridMetaDecodeError> {
            let end = pos.checked_add(n).ok_or(HybridMetaDecodeError::Truncated)?;
            let slice = bytes.get(*pos..end).ok_or(HybridMetaDecodeError::Truncated)?;
            *pos = end;
            Ok(slice)
        };
        let magic = take(4, &mut pos)?;
        if magic != HYBRID_META_MAGIC.as_slice() {
            return Err(HybridMetaDecodeError::BadMagic);
        }
        let _version = u32::from_le_bytes(take(4, &mut pos)?.try_into().unwrap());

        let entry_len = u32::from_le_bytes(take(4, &mut pos)?.try_into().unwrap()) as usize;
        let entry_bytes = take(entry_len, &mut pos)?;
        let entries = AotEntryTable::decode(entry_bytes)?;

        let stackmap_len = u32::from_le_bytes(take(4, &mut pos)?.try_into().unwrap()) as usize;
        let stackmap_bytes = take(stackmap_len, &mut pos)?;
        let stackmaps = AotStackMapTable::decode(stackmap_bytes)?;

        if pos != bytes.len() {
            return Err(HybridMetaDecodeError::TrailingBytes);
        }
        Ok(Self { entries, stackmaps })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HybridMetaDecodeError {
    Truncated,
    BadMagic,
    TrailingBytes,
    Entry(EntryDecodeError),
    StackMap(StackMapTableError),
}

impl std::fmt::Display for HybridMetaDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for HybridMetaDecodeError {}

impl From<EntryDecodeError> for HybridMetaDecodeError {
    fn from(e: EntryDecodeError) -> Self {
        HybridMetaDecodeError::Entry(e)
    }
}

impl From<StackMapTableError> for HybridMetaDecodeError {
    fn from(e: StackMapTableError) -> Self {
        HybridMetaDecodeError::StackMap(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aot_stackmap::MethodStackMap;
    use wang_core::hybrid::abi::{AbiScalar, AbiSignature, AbiType, ImageId, MethodHandle, MethodKey, TypeHandle};
    use wang_core::hybrid::stackmap::{Safepoint, SlotKind, StackMap};

    fn two_method_meta() -> AotHybridMeta {
        let mut meta = AotHybridMeta::new();
        let sig = AbiSignature::new(
            vec![AbiType::Scalar(AbiScalar::I64), AbiType::Ref],
            AbiType::Scalar(AbiScalar::I32),
        );
        let key = MethodKey::new(ImageId(3), TypeHandle(5), "Add", &sig);
        let handle = meta.entries.declare(key, sig);
        meta.stackmaps
            .emit_method_stackmap(
                handle,
                vec![Safepoint {
                    pc: 8,
                    slots: vec![SlotKind::Scalar, SlotKind::Ref(TypeHandle(5))],
                }],
            )
            .unwrap();

        let other = AbiSignature::new(vec![], AbiType::Void);
        let other_key = MethodKey::new(ImageId(3), TypeHandle(5), "Tick", &other);
        let other_handle = meta.entries.declare(other_key, other);
        let empty = StackMap::new(vec![]).unwrap();
        meta.stackmaps.add(MethodStackMap::new(other_handle, empty)).unwrap();
        meta
    }

    #[test]
    fn combined_encode_decode_roundtrip() {
        let meta = two_method_meta();
        let bytes = meta.encode();
        let back = AotHybridMeta::decode(&bytes).unwrap();
        assert_eq!(meta, back);
        assert_eq!(back.entries.len(), 2);
        assert_eq!(back.stackmaps.len(), 2);
        let root = back
            .stackmaps
            .scan_roots(MethodHandle(0), 8, &[0x1111, 0x2222])
            .unwrap();
        assert_eq!(root, vec![0x2222]);
    }

    #[test]
    fn combined_decode_rejects_bad_magic() {
        let meta = two_method_meta();
        let mut bytes = meta.encode();
        bytes[0] = b'Z';
        assert_eq!(
            AotHybridMeta::decode(&bytes),
            Err(HybridMetaDecodeError::BadMagic)
        );
    }
}
