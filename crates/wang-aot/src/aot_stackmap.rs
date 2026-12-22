//! AOT 帧 safepoint 栈图的逐方法发射。
//!
//! 槽位种类、编码与根扫描严格复用 [`wang_core::hybrid::stackmap`] 的栈图规则；本模块
//! 只做按方法收集、帧描述符查表与可被 `wanglib/1` 运行时消费的二进制段。

use std::collections::HashMap;

use wang_core::hybrid::abi::MethodHandle;
use wang_core::hybrid::stackmap::{
    FrameDescriptor, Safepoint, StackMap, StackMapError, STACKMAP_VERSION,
};

/// 栈图段魔数（WyABI v1 stack map）。
pub const STACKMAP_MAGIC: &[u8; 4] = b"WSM1";

/// 单个方法的 safepoint 栈图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodStackMap {
    pub handle: MethodHandle,
    pub map: StackMap,
}

impl MethodStackMap {
    pub fn new(handle: MethodHandle, map: StackMap) -> Self {
        Self { handle, map }
    }

    /// 取 `pc` 处的帧描述符；非 safepoint 返回 `None`。
    pub fn descriptor(&self, pc: u32) -> Option<FrameDescriptor> {
        self.map
            .at(pc)
            .map(|sp| FrameDescriptor::new(sp.slots.clone()))
    }

    /// 扫描一帧在 `pc` 处的活跃引用根。
    pub fn scan_roots(&self, pc: u32, frame_words: &[u64]) -> Result<Vec<u64>, StackMapError> {
        self.map.scan_roots(pc, frame_words)
    }
}

/// 栈图表错误：除栈图自身校验错误外，拒绝重复方法句柄。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackMapTableError {
    StackMap(StackMapError),
    DuplicateHandle(MethodHandle),
}

impl std::fmt::Display for StackMapTableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for StackMapTableError {}

impl From<StackMapError> for StackMapTableError {
    fn from(e: StackMapError) -> Self {
        StackMapTableError::StackMap(e)
    }
}

/// 逐方法栈图表：按方法句柄存放，与入口描述符表按同一套 `MethodHandle` 对齐。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AotStackMapTable {
    entries: Vec<MethodStackMap>,
    by_handle: HashMap<MethodHandle, usize>,
}

impl AotStackMapTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// 逐方法发射 API：为指定方法收集 safepoint 栈图并校验。
    pub fn emit_method_stackmap(
        &mut self,
        handle: MethodHandle,
        safepoints: Vec<Safepoint>,
    ) -> Result<&MethodStackMap, StackMapTableError> {
        if self.by_handle.contains_key(&handle) {
            return Err(StackMapTableError::DuplicateHandle(handle));
        }
        let map = StackMap::new(safepoints)?;
        self.by_handle.insert(handle, self.entries.len());
        self.entries.push(MethodStackMap { handle, map });
        Ok(&self.entries[self.entries.len() - 1])
    }

    /// 追加已构造好的方法栈图。
    pub fn add(&mut self, entry: MethodStackMap) -> Result<(), StackMapTableError> {
        if self.by_handle.contains_key(&entry.handle) {
            return Err(StackMapTableError::DuplicateHandle(entry.handle));
        }
        entry.map.validate()?;
        self.by_handle.insert(entry.handle, self.entries.len());
        self.entries.push(entry);
        Ok(())
    }

    pub fn get(&self, handle: MethodHandle) -> Option<&MethodStackMap> {
        self.by_handle.get(&handle).map(|&i| &self.entries[i])
    }

    pub fn descriptor(&self, handle: MethodHandle, pc: u32) -> Option<FrameDescriptor> {
        self.get(handle)?.descriptor(pc)
    }

    pub fn scan_roots(
        &self,
        handle: MethodHandle,
        pc: u32,
        frame_words: &[u64],
    ) -> Result<Vec<u64>, StackMapError> {
        self.get(handle)
            .ok_or(StackMapError::InvalidSlotIndex(u16::MAX))?
            .scan_roots(pc, frame_words)
    }

    pub fn entries(&self) -> &[MethodStackMap] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 编码为栈图二进制段，供 `wanglib/1` 运行时装载。
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        out.extend_from_slice(STACKMAP_MAGIC);
        out.extend_from_slice(&STACKMAP_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for entry in &self.entries {
            let map_bytes = entry.map.encode();
            out.extend_from_slice(&entry.handle.0.to_le_bytes());
            out.extend_from_slice(&(map_bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(&map_bytes);
        }
        out
    }

    /// 从栈图二进制段解码；校验魔数、版本与每方法栈图完整性。
    pub fn decode(bytes: &[u8]) -> Result<Self, StackMapTableError> {
        let mut pos = 0usize;
        let take = |n: usize, pos: &mut usize| -> Result<&[u8], StackMapTableError> {
            let end = pos.checked_add(n).ok_or(StackMapError::Truncated)?;
            let slice = bytes.get(*pos..end).ok_or(StackMapError::Truncated)?;
            *pos = end;
            Ok(slice)
        };
        let magic = take(4, &mut pos)?;
        if magic != STACKMAP_MAGIC.as_slice() {
            return Err(StackMapTableError::StackMap(StackMapError::BadVersion(0)));
        }
        let version = u32::from_le_bytes(take(4, &mut pos)?.try_into().unwrap());
        if version != STACKMAP_VERSION {
            return Err(StackMapTableError::StackMap(StackMapError::BadVersion(version)));
        }
        let count = u32::from_le_bytes(take(4, &mut pos)?.try_into().unwrap()) as usize;

        let mut table = AotStackMapTable::default();
        for _ in 0..count {
            let handle = MethodHandle(u32::from_le_bytes(take(4, &mut pos)?.try_into().unwrap()));
            if table.by_handle.contains_key(&handle) {
                return Err(StackMapTableError::DuplicateHandle(handle));
            }
            let map_len = u32::from_le_bytes(take(4, &mut pos)?.try_into().unwrap()) as usize;
            let map_bytes = take(map_len, &mut pos)?;
            let map = StackMap::decode(map_bytes)?;
            table.by_handle.insert(handle, table.entries.len());
            table.entries.push(MethodStackMap { handle, map });
        }
        if pos != bytes.len() {
            return Err(StackMapTableError::StackMap(StackMapError::Truncated));
        }
        Ok(table)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wang_core::hybrid::stackmap::{ANY_TYPE, SlotKind};

    fn sample_map() -> StackMap {
        StackMap::new(vec![
            Safepoint {
                pc: 4,
                slots: vec![
                    SlotKind::Ref(wang_core::hybrid::abi::TypeHandle(3)),
                    SlotKind::Scalar,
                    SlotKind::Dead,
                    SlotKind::Ref(wang_core::hybrid::abi::TypeHandle(9)),
                    SlotKind::Ref(wang_core::hybrid::abi::TypeHandle(3)),
                ],
            },
            Safepoint {
                pc: 12,
                slots: vec![SlotKind::Scalar, SlotKind::Scalar],
            },
        ])
        .unwrap()
    }

    #[test]
    fn encode_decode_roundtrip_per_method() {
        let mut table = AotStackMapTable::new();
        let first = MethodHandle(0);
        let second = MethodHandle(1);
        table
            .emit_method_stackmap(first, sample_map().safepoints)
            .unwrap();
        table
            .emit_method_stackmap(second, sample_map().safepoints)
            .unwrap();

        let bytes = table.encode();
        let back = AotStackMapTable::decode(&bytes).unwrap();
        assert_eq!(table, back);
        assert_eq!(back.get(first).unwrap().map.at(4).unwrap().pc, 4);
        assert!(back.get(second).unwrap().descriptor(12).is_some());
    }

    #[test]
    fn scan_roots_follows_stackmap_only() {
        let entry = MethodStackMap::new(MethodHandle(0), sample_map());
        let frame = [0xAAA, 0xBBB, 0xCCC, 0xDDD, 0xAAA];
        let roots = entry.scan_roots(4, &frame).unwrap();
        assert_eq!(roots, vec![0xAAA, 0xDDD, 0xAAA]);
        assert_eq!(entry.scan_roots(12, &frame).unwrap(), Vec::<u64>::new());
        assert!(entry.scan_roots(8, &frame).is_err());

        let fd = entry.descriptor(4).unwrap();
        assert!(!fd.may_store_ref(1));
        assert!(fd.may_store_ref(3));
    }

    #[test]
    fn rejects_duplicate_handle_and_bad_version() {
        let mut table = AotStackMapTable::new();
        let handle = MethodHandle(0);
        table
            .emit_method_stackmap(handle, sample_map().safepoints)
            .unwrap();
        assert!(matches!(
            table.emit_method_stackmap(handle, sample_map().safepoints),
            Err(StackMapTableError::DuplicateHandle(_))
        ));

        let mut bytes = table.encode();
        bytes[4] = 9;
        assert!(matches!(
            AotStackMapTable::decode(&bytes),
            Err(StackMapTableError::StackMap(StackMapError::BadVersion(9)))
        ));
    }

    #[test]
    fn any_type_reference_is_described_as_ref() {
        let map = StackMap::new(vec![Safepoint {
            pc: 0,
            slots: vec![SlotKind::Ref(ANY_TYPE), SlotKind::Dead],
        }])
        .unwrap();
        let entry = MethodStackMap::new(MethodHandle(3), map);
        let fd = entry.descriptor(0).unwrap();
        assert!(fd.may_store_ref(0));
        assert!(!fd.may_store_ref(1));
    }
}
