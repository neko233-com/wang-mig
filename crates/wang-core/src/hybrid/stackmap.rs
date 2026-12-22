//! Safepoint 栈图：AOT 帧与 VM 帧共用的引用槽描述（无 GC；用于跨边界句柄/诊断与校验）。
//!
//! 约定：`pc` 处的栈图只描述**当前帧**；调用者返回地址对应的被调帧由其自身栈图描述。
//! VM 帧的解释寄存器窗口在 `FrameDescriptor` 中和机器栈一样按字列出，解释器写引用时
//! 必须保证对应槽在 `SlotKind::Ref` 中；引用生命周期由所有权/引用计数与显式释放管理，不依赖收集器扫描。
//!
//! 槽位编码（`u16`）：`0` = 已死/非引用；`1` = 标量（非引用）；`2 + i` = 引用，
//! 类型为类型表第 `i` 项 `TypeHandle`。

use crate::hybrid::abi::TypeHandle;

pub const STACKMAP_VERSION: u32 = 1;
/// 单个 safepoint 最多描述的帧字数；防止恶意镜像撑爆内存。
pub const MAX_FRAME_WORDS: usize = 4096;
pub const MAX_SAFEPOINTS: usize = 1 << 20;
pub const MAX_TYPE_TABLE: usize = 1 << 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind {
    /// 已死或非引用（解释器在执行期仍可写入，但写入引用前必须先提升为 Ref）。
    Dead,
    /// 活跃标量，非引用。
    Scalar,
    /// 活跃引用，带静态类型句柄；`TypeHandle(u32::MAX)` 表示静态未知（动态类型）。
    Ref(TypeHandle),
}

impl SlotKind {
    pub fn is_ref(self) -> bool {
        matches!(self, SlotKind::Ref(_))
    }
}

pub const ANY_TYPE: TypeHandle = TypeHandle(u32::MAX);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Safepoint {
    /// 方法内指令地址 / 字节码 pc。
    pub pc: u32,
    /// 该点帧内每字的种类，长度即帧的字数。
    pub slots: Vec<SlotKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameDescriptor {
    pub words: Vec<SlotKind>,
}

impl FrameDescriptor {
    pub fn new(words: Vec<SlotKind>) -> Self {
        Self { words }
    }

    pub fn words(&self) -> usize {
        self.words.len()
    }

    /// 校验 `word_index` 上写入引用是否与静态描述一致：Dead 槽不能直接写引用，
    /// 必须先经解释器 / 编译器自己的活跃性更新把槽提升为 `Ref`。
    pub fn may_store_ref(&self, word_index: usize) -> bool {
        matches!(self.words.get(word_index), Some(SlotKind::Ref(_)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackMap {
    pub version: u32,
    pub safepoints: Vec<Safepoint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackMapError {
    Truncated,
    BadVersion(u32),
    BadTag(u16),
    InvalidSlotIndex(u16),
    TypeIndexOutOfRange(u16),
    TooManySafepoints(usize),
    FrameTooLarge(usize),
    PcOutOfOrder(u32),
    DuplicatePc(u32),
}

impl std::fmt::Display for StackMapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for StackMapError {}

impl StackMap {
    pub fn new(safepoints: Vec<Safepoint>) -> Result<Self, StackMapError> {
        let map = Self {
            version: STACKMAP_VERSION,
            safepoints,
        };
        map.validate()?;
        Ok(map)
    }

    pub fn validate(&self) -> Result<(), StackMapError> {
        if self.version != STACKMAP_VERSION {
            return Err(StackMapError::BadVersion(self.version));
        }
        if self.safepoints.len() > MAX_SAFEPOINTS {
            return Err(StackMapError::TooManySafepoints(self.safepoints.len()));
        }
        let mut prev: Option<u32> = None;
        for sp in &self.safepoints {
            if sp.slots.len() > MAX_FRAME_WORDS {
                return Err(StackMapError::FrameTooLarge(sp.slots.len()));
            }
            if let Some(p) = prev {
                if sp.pc == p {
                    return Err(StackMapError::DuplicatePc(sp.pc));
                }
                if sp.pc < p {
                    return Err(StackMapError::PcOutOfOrder(sp.pc));
                }
            }
            prev = Some(sp.pc);
        }
        Ok(())
    }

    /// 精确匹配 safepoint；不在 safepoint 上返回 `None`。
    pub fn at(&self, pc: u32) -> Option<&Safepoint> {
        self.safepoints
            .binary_search_by_key(&pc, |sp| sp.pc)
            .ok()
            .map(|i| &self.safepoints[i])
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut types: Vec<TypeHandle> = Vec::new();
        let mut out = Vec::new();
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&(self.safepoints.len() as u32).to_le_bytes());
        let mut body = Vec::new();
        let mut type_scratch: Vec<TypeHandle> = Vec::new();
        for sp in &self.safepoints {
            body.extend_from_slice(&sp.pc.to_le_bytes());
            body.extend_from_slice(&(sp.slots.len() as u32).to_le_bytes());
            type_scratch.clear();
            // 每 safepoint 自带小类型表，保持编码局部可解析。
            for slot in &sp.slots {
                match *slot {
                    SlotKind::Dead => body.extend_from_slice(&0u16.to_le_bytes()),
                    SlotKind::Scalar => body.extend_from_slice(&1u16.to_le_bytes()),
                    SlotKind::Ref(t) => {
                        let idx = match type_scratch.iter().position(|x| *x == t) {
                            Some(i) => i,
                            None => {
                                type_scratch.push(t);
                                type_scratch.len() - 1
                            }
                        };
                        body.extend_from_slice(&(2u16 + idx as u16).to_le_bytes());
                    }
                }
            }
            body.extend_from_slice(&(type_scratch.len() as u16).to_le_bytes());
            for t in &type_scratch {
                body.extend_from_slice(&t.0.to_le_bytes());
            }
        }
        out.extend_from_slice(&(types.len() as u32).to_le_bytes());
        types.clear();
        out.extend_from_slice(&body);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, StackMapError> {
        let mut cur = Reader::new(bytes);
        let version = cur.u32()?;
        if version != STACKMAP_VERSION {
            return Err(StackMapError::BadVersion(version));
        }
        let count = cur.u32()? as usize;
        if count > MAX_SAFEPOINTS {
            return Err(StackMapError::TooManySafepoints(count));
        }
        let _reserved = cur.u32()?; // 顶层保留字段（类型表共享用），必须为 0。
        let mut safepoints = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            let pc = cur.u32()?;
            let words = cur.u32()? as usize;
            if words > MAX_FRAME_WORDS {
                return Err(StackMapError::FrameTooLarge(words));
            }
            let mut codes = Vec::with_capacity(words.min(256));
            for _ in 0..words {
                codes.push(cur.u16()?);
            }
            let type_count = cur.u16()? as usize;
            if type_count > MAX_TYPE_TABLE {
                return Err(StackMapError::FrameTooLarge(type_count));
            }
            let mut types = Vec::with_capacity(type_count);
            for _ in 0..type_count {
                types.push(TypeHandle(cur.u32()?));
            }
            let mut slots = Vec::with_capacity(words);
            for code in codes {
                match code {
                    0 => slots.push(SlotKind::Dead),
                    1 => slots.push(SlotKind::Scalar),
                    n => {
                        let idx = (n - 2) as usize;
                        let t = *types.get(idx).ok_or(StackMapError::TypeIndexOutOfRange(n))?;
                        slots.push(SlotKind::Ref(t));
                    }
                }
            }
            safepoints.push(Safepoint { pc, slots });
        }
        if cur.remaining() != 0 {
            return Err(StackMapError::Truncated);
        }
        let map = Self { version, safepoints };
        map.validate()?;
        Ok(map)
    }

    /// 用 `pc` 处的栈图扫描一帧的字，返回所有活跃引用槽的值（原样，不解引用）。
    pub fn scan_roots(&self, pc: u32, frame_words: &[u64]) -> Result<Vec<u64>, StackMapError> {
        let sp = self.at(pc).ok_or(StackMapError::InvalidSlotIndex(u16::MAX))?;
        if sp.slots.len() > frame_words.len() {
            return Err(StackMapError::Truncated);
        }
        Ok(sp
            .slots
            .iter()
            .zip(frame_words.iter())
            .filter(|(k, _)| k.is_ref())
            .map(|(_, v)| *v)
            .collect())
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], StackMapError> {
        let end = self.pos.checked_add(n).ok_or(StackMapError::Truncated)?;
        let slice = self.bytes.get(self.pos..end).ok_or(StackMapError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn u16(&mut self) -> Result<u16, StackMapError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, StackMapError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> StackMap {
        StackMap::new(vec![
            Safepoint {
                pc: 4,
                slots: vec![
                    SlotKind::Ref(TypeHandle(3)),
                    SlotKind::Scalar,
                    SlotKind::Dead,
                    SlotKind::Ref(TypeHandle(9)),
                    SlotKind::Ref(TypeHandle(3)),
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
    fn encode_decode_roundtrip() {
        let map = sample();
        let bytes = map.encode();
        let back = StackMap::decode(&bytes).unwrap();
        assert_eq!(map, back);
    }

    #[test]
    fn scan_roots_follows_stackmap_only() {
        let map = sample();
        // 只有 0、3、4 号槽是引用；1 号槽即使数值像一个指针也不能当根。
        let frame = [0xAAA, 0xBBB, 0xCCC, 0xDDD, 0xAAA];
        let roots = map.scan_roots(4, &frame).unwrap();
        assert_eq!(roots, vec![0xAAA, 0xDDD, 0xAAA]);
        assert_eq!(map.scan_roots(12, &frame).unwrap(), Vec::<u64>::new());
        assert!(map.scan_roots(8, &frame).is_err()); // 非 safepoint
    }

    #[test]
    fn decode_rejects_bad_version_truncation_and_order() {
        let mut bytes = sample().encode();
        bytes[0] = 9;
        assert_eq!(StackMap::decode(&bytes), Err(StackMapError::BadVersion(9)));

        let bytes = sample().encode();
        assert_eq!(
            StackMap::decode(&bytes[..bytes.len() - 1]),
            Err(StackMapError::Truncated)
        );

        let bad = StackMap {
            version: STACKMAP_VERSION,
            safepoints: vec![
                Safepoint { pc: 8, slots: vec![SlotKind::Scalar] },
                Safepoint { pc: 4, slots: vec![SlotKind::Scalar] },
            ],
        };
        assert_eq!(bad.validate(), Err(StackMapError::PcOutOfOrder(4)));
    }

    #[test]
    fn frame_descriptor_requires_ref_slot_for_references() {
        let fd = FrameDescriptor::new(vec![SlotKind::Scalar, SlotKind::Ref(ANY_TYPE), SlotKind::Dead]);
        assert!(!fd.may_store_ref(0));
        assert!(fd.may_store_ref(1));
        assert!(!fd.may_store_ref(2));
        assert!(!fd.may_store_ref(9));
    }
}