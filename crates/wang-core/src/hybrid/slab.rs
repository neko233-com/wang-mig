//! Hybrid native slab 与按方法回退表。
//!
//! 设计红线：
//! * native slab 只承载构建期生成的机器码，只随首发整包/审核包分发，热更包永不携带；
//! * slab 带 target、WyABI、WBC ABI、CPU feature 与布局摘要，任一不匹配只能回退 WBC；
//! * 每个 native 方法在 Hybrid 档必须有对应 WBC 冷路径，否则违反“方法级热点 AOT + 解释兜底”；
//! * 回退决定是纯数据查表，不依赖运行期探测或平台分支。

use crate::hybrid::abi::{MethodHandle, WY_ABI_VERSION};
use crate::hybrid::execution::ExecutionMode;
use crate::hybrid::wire::{Reader, Writer, WireError};
use crate::wanglib::ArchiveTarget;

pub const NATIVE_SLAB_MAGIC: &[u8; 4] = b"WSLB";
pub const NATIVE_SLAB_VERSION: u32 = 1;
/// WBC 字节码/验证器/编码格式的 ABI 版本。新增/改义 opcode 时必须递增。
pub const WBC_ABI_VERSION: u32 = 1;
const MAX_SLAB_METHODS: usize = 1 << 16;
const MAX_SLAB_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlabError {
    BadMagic,
    BadVersion(u32),
    BadTarget(String),
    AbiMismatch { expected: u32, found: u32 },
    WbcAbiMismatch { expected: u32, found: u32 },
    TargetMismatch { expected: ArchiveTarget, found: ArchiveTarget },
    EmptySymbol,
    EmptySlab,
    TooManyMethods(usize),
    TooLarge(usize),
    DuplicateMethod(u32),
    RangeOutOfBounds { method: u32, offset: u64, len: u64 },
    OrphanNativeMethod(u32),
    NativeForbidden,
    MissingFallback(u32),
    UnresolvedMethod(u32),
    NativeSlabRequired,
    LayoutDigestMismatch,
    MissingCpuFeature(String),
    TrailingBytes,
    Wire(WireError),
}

impl From<WireError> for SlabError {
    fn from(e: WireError) -> Self {
        SlabError::Wire(e)
    }
}

impl std::fmt::Display for SlabError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SlabError {}

/// 一个进入 native slab 的方法。`code_offset/code_len` 指向 `NativeSlab::code`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMethodEntry {
    pub method: MethodHandle,
    pub symbol: String,
    pub code_offset: u64,
    pub code_len: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeSlab {
    pub target: ArchiveTarget,
    pub abi_version: u32,
    pub wbc_abi: u32,
    /// 构建期目标 CPU 特性集，规范化为小写、按字典序逗号分隔；空串表示基线。
    pub cpu_features: String,
    /// 构建期镜像/类型布局摘要（64 位小写十六进制）。布局变化只能回退 WBC。
    pub layout_digest: String,
    pub code: Vec<u8>,
    pub methods: Vec<NativeMethodEntry>,
}

fn normalize_features(features: &str) -> Result<String, SlabError> {
    let mut items: Vec<String> = Vec::new();
    for raw in features.split(',') {
        let f = raw.trim().to_ascii_lowercase();
        if f.is_empty() {
            continue;
        }
        if !f
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(SlabError::MissingCpuFeature(raw.trim().to_string()));
        }
        items.push(f);
    }
    items.sort();
    items.dedup();
    Ok(items.join(","))
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 16 && digest.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl NativeSlab {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        target: ArchiveTarget,
        cpu_features: &str,
        layout_digest: &str,
        code: Vec<u8>,
        methods: Vec<NativeMethodEntry>,
    ) -> Result<Self, SlabError> {
        let slab = Self {
            target,
            abi_version: WY_ABI_VERSION,
            wbc_abi: WBC_ABI_VERSION,
            cpu_features: normalize_features(cpu_features)?,
            layout_digest: layout_digest.to_string(),
            code,
            methods,
        };
        slab.validate()?;
        Ok(slab)
    }

    pub fn validate(&self) -> Result<(), SlabError> {
        if self.abi_version != WY_ABI_VERSION {
            return Err(SlabError::AbiMismatch {
                expected: WY_ABI_VERSION,
                found: self.abi_version,
            });
        }
        if self.wbc_abi != WBC_ABI_VERSION {
            return Err(SlabError::WbcAbiMismatch {
                expected: WBC_ABI_VERSION,
                found: self.wbc_abi,
            });
        }
        if normalize_features(&self.cpu_features)? != self.cpu_features {
            return Err(SlabError::MissingCpuFeature(self.cpu_features.clone()));
        }
        if !valid_digest(&self.layout_digest) {
            return Err(SlabError::LayoutDigestMismatch);
        }
        if self.code.len() > MAX_SLAB_BYTES {
            return Err(SlabError::TooLarge(self.code.len()));
        }
        if self.methods.is_empty() || self.code.is_empty() {
            return Err(SlabError::EmptySlab);
        }
        if self.methods.len() > MAX_SLAB_METHODS {
            return Err(SlabError::TooManyMethods(self.methods.len()));
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in &self.methods {
            if !seen.insert(entry.method.0) {
                return Err(SlabError::DuplicateMethod(entry.method.0));
            }
            if entry.symbol.is_empty() {
                return Err(SlabError::EmptySymbol);
            }
            let end = entry
                .code_offset
                .checked_add(entry.code_len)
                .ok_or(SlabError::RangeOutOfBounds {
                    method: entry.method.0,
                    offset: entry.code_offset,
                    len: entry.code_len,
                })?;
            if entry.code_len == 0 || end > self.code.len() as u64 {
                return Err(SlabError::RangeOutOfBounds {
                    method: entry.method.0,
                    offset: entry.code_offset,
                    len: entry.code_len,
                });
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, SlabError> {
        self.validate()?;
        let mut w = Writer::new();
        w.buf.extend_from_slice(NATIVE_SLAB_MAGIC);
        w.u32(NATIVE_SLAB_VERSION);
        w.u32(self.abi_version);
        w.u32(self.wbc_abi);
        w.str(self.target.tag());
        w.str(&self.cpu_features);
        w.str(&self.layout_digest);
        w.bytes(&self.code);
        w.u32(self.methods.len() as u32);
        for m in &self.methods {
            w.u32(m.method.0);
            w.str(&m.symbol);
            w.u64(m.code_offset);
            w.u64(m.code_len);
        }
        Ok(w.buf)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, SlabError> {
        let mut r = Reader::new(bytes);
        if r.take(4)? != NATIVE_SLAB_MAGIC {
            return Err(SlabError::BadMagic);
        }
        let version = r.u32()?;
        if version != NATIVE_SLAB_VERSION {
            return Err(SlabError::BadVersion(version));
        }
        let abi_version = r.u32()?;
        let wbc_abi = r.u32()?;
        let target_tag = r.str()?;
        let target = ArchiveTarget::parse_tag(&target_tag)
            .map_err(|_| SlabError::BadTarget(target_tag))?;
        let cpu_features = r.str()?;
        let layout_digest = r.str()?;
        let code = r.bytes()?.to_vec();
        let count = r.u32()? as usize;
        if count > MAX_SLAB_METHODS {
            return Err(SlabError::TooManyMethods(count));
        }
        let mut methods = Vec::with_capacity(count.min(64));
        for _ in 0..count {
            let method = MethodHandle(r.u32()?);
            let symbol = r.str()?;
            let code_offset = r.u64()?;
            let code_len = r.u64()?;
            methods.push(NativeMethodEntry { method, symbol, code_offset, code_len });
        }
        if r.remaining() != 0 {
            return Err(SlabError::TrailingBytes);
        }
        let slab = Self {
            target,
            abi_version,
            wbc_abi,
            cpu_features,
            layout_digest,
            code,
            methods,
        };
        slab.validate()?;
        Ok(slab)
    }

    /// slab 是否可在当前宿主装载。任一维度不匹配返回原因，调用方必须回退 WBC。
    pub fn check_host(
        &self,
        target: ArchiveTarget,
        abi_version: u32,
        wbc_abi: u32,
        cpu_features: &str,
        layout_digest: &str,
    ) -> Result<(), SlabError> {
        self.validate()?;
        if self.target != target {
            return Err(SlabError::TargetMismatch { expected: target, found: self.target });
        }
        if self.abi_version != abi_version {
            return Err(SlabError::AbiMismatch { expected: abi_version, found: self.abi_version });
        }
        if self.wbc_abi != wbc_abi {
            return Err(SlabError::WbcAbiMismatch { expected: wbc_abi, found: self.wbc_abi });
        }
        if self.layout_digest != layout_digest {
            return Err(SlabError::LayoutDigestMismatch);
        }
        let host_features = normalize_features(cpu_features)?;
        let host: std::collections::BTreeSet<&str> =
            host_features.split(',').filter(|s| !s.is_empty()).collect();
        for required in self.cpu_features.split(',').filter(|s| !s.is_empty()) {
            if !host.contains(required) {
                return Err(SlabError::MissingCpuFeature(required.to_string()));
            }
        }
        Ok(())
    }
}

/// 一个方法的 WBC 冷路径：`Local(index)` 指向同一 `CodeUnit::methods` 下标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WbcFallback {
    Local(u32),
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackEntry {
    pub method: MethodHandle,
    /// `NativeSlab::methods` 下标。
    pub native: Option<u32>,
    pub wbc: WbcFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedDispatch {
    Native(u32),
    Wbc(u32),
}

impl ResolvedDispatch {
    pub fn is_native(self) -> bool {
        matches!(self, Self::Native(_))
    }
}

/// 方法级回退表。Hybrid 档 native 方法必须同时有 WBC 入口。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MethodFallbackTable {
    pub entries: Vec<FallbackEntry>,
}

impl MethodFallbackTable {
    pub fn validate(
        &self,
        mode: ExecutionMode,
        slab: Option<&NativeSlab>,
    ) -> Result<(), SlabError> {
        let mut seen = std::collections::BTreeSet::new();
        let mut referenced_native = vec![false; slab.map_or(0, |s| s.methods.len())];
        if mode == ExecutionMode::Wbc && self.entries.iter().any(|e| e.native.is_some()) {
            return Err(SlabError::NativeForbidden);
        }
        if mode == ExecutionMode::Hybrid && slab.is_none() && self.entries.iter().any(|e| e.native.is_some()) {
            return Err(SlabError::NativeSlabRequired);
        }
        for entry in &self.entries {
            if !seen.insert(entry.method.0) {
                return Err(SlabError::DuplicateMethod(entry.method.0));
            }
            match entry.native {
                Some(index) => {
                    let Some(slab) = slab else {
                        return Err(SlabError::NativeSlabRequired);
                    };
                    let slot = referenced_native
                        .get_mut(index as usize)
                        .ok_or(SlabError::OrphanNativeMethod(entry.method.0))?;
                    *slot = true;
                    if slab.methods[index as usize].method != entry.method {
                        return Err(SlabError::OrphanNativeMethod(entry.method.0));
                    }
                    if mode == ExecutionMode::Hybrid
                        && !matches!(entry.wbc, WbcFallback::Local(_))
                    {
                        return Err(SlabError::MissingFallback(entry.method.0));
                    }
                }
                None => {
                    if matches!(entry.wbc, WbcFallback::None) {
                        return Err(SlabError::UnresolvedMethod(entry.method.0));
                    }
                }
            }
        }
        if let Some(slab) = slab {
            for (index, used) in referenced_native.iter().enumerate() {
                if !used {
                    return Err(SlabError::OrphanNativeMethod(slab.methods[index].method.0));
                }
            }
        }
        Ok(())
    }

    /// 纯查表回退：native slab 可用且该方法有 native 入口才走 native，否则走 WBC。
    pub fn resolve(&self, method: MethodHandle, native_usable: bool) -> Option<ResolvedDispatch> {
        let entry = self.entries.iter().find(|e| e.method == method)?;
        if native_usable {
            if let Some(index) = entry.native {
                return Some(ResolvedDispatch::Native(index));
            }
        }
        match entry.wbc {
            WbcFallback::Local(index) => Some(ResolvedDispatch::Wbc(index)),
            WbcFallback::None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slab() -> NativeSlab {
        NativeSlab::new(
            ArchiveTarget::App,
            "avx2, sse4.2,sse4.2",
            "0123456789abcdef",
            vec![0x90; 16],
            vec![
                NativeMethodEntry {
                    method: MethodHandle(1),
                    symbol: "m_hot".into(),
                    code_offset: 0,
                    code_len: 8,
                },
                NativeMethodEntry {
                    method: MethodHandle(2),
                    symbol: "m_cold_but_aot".into(),
                    code_offset: 8,
                    code_len: 8,
                },
            ],
        )
        .unwrap()
    }

    #[test]
    fn slab_roundtrips_and_normalizes_features() {
        let slab = slab();
        assert_eq!(slab.cpu_features, "avx2,sse4.2");
        let bytes = slab.encode().unwrap();
        let back = NativeSlab::decode(&bytes).unwrap();
        assert_eq!(back, slab);
        assert!(back.check_host(ArchiveTarget::App, WY_ABI_VERSION, WBC_ABI_VERSION, "sse4.2,avx2,popcnt", "0123456789abcdef").is_ok());
        assert!(matches!(
            back.check_host(ArchiveTarget::App, WY_ABI_VERSION, WBC_ABI_VERSION, "sse4.2", "0123456789abcdef"),
            Err(SlabError::MissingCpuFeature(f)) if f == "avx2"
        ));
        assert!(matches!(
            back.check_host(ArchiveTarget::App, WY_ABI_VERSION, WBC_ABI_VERSION, "sse4.2,avx2", "ffffffffffffffff"),
            Err(SlabError::LayoutDigestMismatch)
        ));
        assert!(matches!(
            back.check_host(ArchiveTarget::Ios, WY_ABI_VERSION, WBC_ABI_VERSION, "sse4.2,avx2", "0123456789abcdef"),
            Err(SlabError::TargetMismatch { .. })
        ));
    }

    #[test]
    fn slab_rejects_bad_ranges_and_duplicates() {
        let mut bad = slab();
        bad.methods[0].code_len = 99;
        assert!(matches!(bad.validate(), Err(SlabError::RangeOutOfBounds { .. })));

        let mut dup = slab();
        dup.methods[1].method = MethodHandle(1);
        assert_eq!(dup.validate(), Err(SlabError::DuplicateMethod(1)));

        let mut empty = slab();
        empty.code.clear();
        assert_eq!(empty.validate(), Err(SlabError::EmptySlab));

        let mut tampered = slab().encode().unwrap();
        tampered[0] ^= 0xff;
        assert_eq!(NativeSlab::decode(&tampered), Err(SlabError::BadMagic));

        let mut trailing = slab().encode().unwrap();
        trailing.push(0);
        assert_eq!(NativeSlab::decode(&trailing), Err(SlabError::TrailingBytes));

        let mut raw = Writer::new();
        raw.buf.extend_from_slice(NATIVE_SLAB_MAGIC);
        raw.u32(NATIVE_SLAB_VERSION);
        raw.u32(WY_ABI_VERSION);
        raw.u32(WBC_ABI_VERSION);
        raw.str("not-a-target");
        raw.str("");
        raw.str("0123456789abcdef");
        raw.bytes(&[0x90]);
        raw.u32(1);
        raw.u32(1);
        raw.str("f");
        raw.u64(0);
        raw.u64(1);
        assert_eq!(
            NativeSlab::decode(&raw.buf),
            Err(SlabError::BadTarget("not-a-target".into()))
        );
    }

    #[test]
    fn slab_check_host_rejects_every_mismatch_dimension() {
        let slab = slab();
        let good = |cpu: &str, digest: &str| {
            slab.check_host(ArchiveTarget::App, WY_ABI_VERSION, WBC_ABI_VERSION, cpu, digest)
        };
        assert_eq!(good("AVX2, SSE4.2", "0123456789abcdef"), Ok(()));
        assert!(matches!(
            slab.check_host(ArchiveTarget::Server, WY_ABI_VERSION, WBC_ABI_VERSION, "avx2,sse4.2", "0123456789abcdef"),
            Err(SlabError::TargetMismatch { .. })
        ));
        assert!(matches!(
            slab.check_host(ArchiveTarget::App, WY_ABI_VERSION + 1, WBC_ABI_VERSION, "avx2,sse4.2", "0123456789abcdef"),
            Err(SlabError::AbiMismatch { .. })
        ));
        assert!(matches!(
            slab.check_host(ArchiveTarget::App, WY_ABI_VERSION, WBC_ABI_VERSION + 1, "avx2,sse4.2", "0123456789abcdef"),
            Err(SlabError::WbcAbiMismatch { .. })
        ));
        assert_eq!(
            good("avx2,sse4.2", "0123456789abcdee"),
            Err(SlabError::LayoutDigestMismatch)
        );
        assert!(matches!(
            good("avx2", "0123456789abcdef"),
            Err(SlabError::MissingCpuFeature(f)) if f == "sse4.2"
        ));
        assert!(matches!(
            good("avx2,sse4.2,bad feature", "0123456789abcdef"),
            Err(SlabError::MissingCpuFeature(_))
        ));
    }

    fn table() -> MethodFallbackTable {
        MethodFallbackTable {
            entries: vec![
                FallbackEntry { method: MethodHandle(1), native: Some(0), wbc: WbcFallback::Local(0) },
                FallbackEntry { method: MethodHandle(2), native: Some(1), wbc: WbcFallback::Local(1) },
                FallbackEntry { method: MethodHandle(3), native: None, wbc: WbcFallback::Local(2) },
            ],
        }
    }

    #[test]
    fn hybrid_table_requires_wbc_fallback_for_every_native_method() {
        let slab = slab();
        let table = table();
        assert_eq!(table.validate(ExecutionMode::Hybrid, Some(&slab)), Ok(()));
        assert_eq!(table.validate(ExecutionMode::Wbc, Some(&slab)), Err(SlabError::NativeForbidden));
        assert_eq!(table.validate(ExecutionMode::Wbc, None), Err(SlabError::NativeForbidden));
        assert_eq!(table.validate(ExecutionMode::FullAot, Some(&slab)), Ok(()));

        let mut missing = table.clone();
        missing.entries[1].wbc = WbcFallback::None;
        assert_eq!(
            missing.validate(ExecutionMode::Hybrid, Some(&slab)),
            Err(SlabError::MissingFallback(2))
        );
        // FullAot 允许纯 native 方法。
        assert_eq!(missing.validate(ExecutionMode::FullAot, Some(&slab)), Ok(()));

        let mut orphan = table.clone();
        orphan.entries.remove(1);
        assert_eq!(
            orphan.validate(ExecutionMode::Hybrid, Some(&slab)),
            Err(SlabError::OrphanNativeMethod(2))
        );
    }

    #[test]
    fn resolve_falls_back_to_wbc_when_slab_unusable() {
        let table = table();
        assert_eq!(table.resolve(MethodHandle(1), true), Some(ResolvedDispatch::Native(0)));
        assert_eq!(table.resolve(MethodHandle(1), false), Some(ResolvedDispatch::Wbc(0)));
        assert_eq!(table.resolve(MethodHandle(2), false), Some(ResolvedDispatch::Wbc(1)));
        assert_eq!(table.resolve(MethodHandle(3), true), Some(ResolvedDispatch::Wbc(2)));
        assert_eq!(table.resolve(MethodHandle(9), true), None);
        assert!(table.resolve(MethodHandle(1), true).unwrap().is_native());
    }

    #[test]
    fn context_mismatch_forces_per_method_wbc_fallback() {
        let slab = slab();
        let table = table();
        let usable = |target, abi, wbc_abi, cpu: &str, digest: &str| {
            slab.check_host(target, abi, wbc_abi, cpu, digest).is_ok()
        };
        let mismatched = [
            usable(ArchiveTarget::Server, WY_ABI_VERSION, WBC_ABI_VERSION, "avx2,sse4.2", "0123456789abcdef"),
            usable(ArchiveTarget::App, WY_ABI_VERSION + 1, WBC_ABI_VERSION, "avx2,sse4.2", "0123456789abcdef"),
            usable(ArchiveTarget::App, WY_ABI_VERSION, WBC_ABI_VERSION + 1, "avx2,sse4.2", "0123456789abcdef"),
            usable(ArchiveTarget::App, WY_ABI_VERSION, WBC_ABI_VERSION, "avx2", "0123456789abcdef"),
            usable(ArchiveTarget::App, WY_ABI_VERSION, WBC_ABI_VERSION, "avx2,sse4.2", "ffffffffffffffff"),
        ];
        for native_usable in mismatched {
            assert!(!native_usable);
            assert_eq!(
                table.resolve(MethodHandle(1), native_usable),
                Some(ResolvedDispatch::Wbc(0))
            );
            assert_eq!(
                table.resolve(MethodHandle(2), native_usable),
                Some(ResolvedDispatch::Wbc(1))
            );
            // WBC-only methods always stay WBC, even when the slab is usable.
            assert_eq!(
                table.resolve(MethodHandle(3), native_usable),
                Some(ResolvedDispatch::Wbc(2))
            );
        }
        let matched = usable(ArchiveTarget::App, WY_ABI_VERSION, WBC_ABI_VERSION, "AVX2,SSE4.2", "0123456789abcdef");
        assert!(matched);
        assert_eq!(
            table.resolve(MethodHandle(1), matched),
            Some(ResolvedDispatch::Native(0))
        );
        // Missing registered native closure also falls back to WBC per method.
        assert_eq!(
            table.resolve(MethodHandle(1), false),
            Some(ResolvedDispatch::Wbc(0))
        );
    }

    #[test]
    fn registry_uses_slab_only_when_context_matches_and_falls_back_per_method() {
        use crate::hybrid::bytecode::{MethodSig, RegType, Value as BcValue};
        use crate::hybrid::container::Lib2Image;
        use crate::hybrid::vm::{HybridRegistry, SlabHostContext};
        use crate::wanglib::ArchiveTarget;

        let project = crate::driver::build_sources(
            "main.wang",
            &[(
                "main.wang".into(),
                "pub fn add(a: int, b: int) -> int { return a + b; }\n\
pub fn mul(a: int, b: int) -> int { return a * b; }\nfn main() {}\n"
                    .into(),
            )],
        )
        .unwrap();
        let (_lib, bytes, _report) =
            crate::hybrid::build::build_lib2_project(project, "slab_dispatch").unwrap();
        let mut decoded = Lib2Image::decode(&bytes).unwrap();
        let add_handle = decoded
            .image
            .methods
            .iter()
            .find(|m| m.name.ends_with("add"))
            .unwrap()
            .handle;
        let mul_handle = decoded
            .image
            .methods
            .iter()
            .find(|m| m.name.ends_with("mul"))
            .unwrap()
            .handle;
        let target = decoded.target;
        let slab = NativeSlab::new(
            target,
            "avx2, sse4.2",
            "0123456789abcdef",
            vec![0x90; 8],
            vec![NativeMethodEntry {
                method: add_handle,
                symbol: "wang_add".into(),
                code_offset: 0,
                code_len: 8,
            }],
        )
        .unwrap();
        decoded.set_native_slab(slab).unwrap();
        let slabbed = decoded.encode().unwrap();

        let mut registry = HybridRegistry::new();
        let summary = registry.load(&slabbed).unwrap();
        let image_id = summary.image_id;
        let add_name = summary.exports.iter().find(|n| n.ends_with(".add")).unwrap().clone();
        let mul_name = summary.exports.iter().find(|n| n.ends_with(".mul")).unwrap().clone();
        registry.register_native(
            add_handle,
            MethodSig::new(vec![RegType::I64, RegType::I64], RegType::I64),
            Box::new(|args: &[BcValue], _h| {
                let (BcValue::I64(a), BcValue::I64(b)) = (&args[0], &args[1]) else {
                    panic!("expected i64 args");
                };
                Ok(BcValue::I64(*a + *b + 1000))
            }),
        ).unwrap();

        // No host context yet: every method falls back to WBC.
        assert!(matches!(
            registry.resolve_dispatch(image_id, add_handle),
            Some(ResolvedDispatch::Wbc(_))
        ));
        assert!(matches!(
            registry.resolve_dispatch(image_id, mul_handle),
            Some(ResolvedDispatch::Wbc(_))
        ));
        assert_eq!(
            registry.call_export(&add_name, &[BcValue::I64(20), BcValue::I64(22)]).unwrap(),
            BcValue::I64(42)
        );
        assert_eq!(
            registry.call_export(&mul_name, &[BcValue::I64(6), BcValue::I64(7)]).unwrap(),
            BcValue::I64(42)
        );

        // Matching context: add takes the native slab slot, mul stays on WBC.
        registry.set_slab_context(SlabHostContext {
            target,
            cpu_features: "SSE4.2,AVX2".into(),
            layout_digest: "0123456789abcdef".into(),
        });
        assert_eq!(
            registry.resolve_dispatch(image_id, add_handle),
            Some(ResolvedDispatch::Native(0))
        );
        assert!(matches!(
            registry.resolve_dispatch(image_id, mul_handle),
            Some(ResolvedDispatch::Wbc(_))
        ));
        assert_eq!(
            registry.call_export(&add_name, &[BcValue::I64(20), BcValue::I64(22)]).unwrap(),
            BcValue::I64(1042)
        );
        assert_eq!(
            registry.call_export(&mul_name, &[BcValue::I64(6), BcValue::I64(7)]).unwrap(),
            BcValue::I64(42)
        );

        // Target, CPU and layout mismatches each fall back to WBC.
        let other_target = if target == ArchiveTarget::Server {
            ArchiveTarget::App
        } else {
            ArchiveTarget::Server
        };
        for context in [
            SlabHostContext {
                target: other_target,
                cpu_features: "sse4.2,avx2".into(),
                layout_digest: "0123456789abcdef".into(),
            },
            SlabHostContext {
                target,
                cpu_features: "sse4.2".into(),
                layout_digest: "0123456789abcdef".into(),
            },
            SlabHostContext {
                target,
                cpu_features: "sse4.2,avx2".into(),
                layout_digest: "ffffffffffffffff".into(),
            },
        ] {
            registry.set_slab_context(context);
            assert!(matches!(
                registry.resolve_dispatch(image_id, add_handle),
                Some(ResolvedDispatch::Wbc(_))
            ));
            assert_eq!(
                registry.call_export(&add_name, &[BcValue::I64(20), BcValue::I64(22)]).unwrap(),
                BcValue::I64(42)
            );
        }

        // Context matches but no native closure is registered for the method.
        let mut unregistered = HybridRegistry::new();
        unregistered.load(&slabbed).unwrap();
        unregistered.set_slab_context(SlabHostContext {
            target,
            cpu_features: "sse4.2,avx2".into(),
            layout_digest: "0123456789abcdef".into(),
        });
        assert!(matches!(
            unregistered.resolve_dispatch(image_id, add_handle),
            Some(ResolvedDispatch::Wbc(_))
        ));
        assert_eq!(
            unregistered.call_export(&add_name, &[BcValue::I64(20), BcValue::I64(22)]).unwrap(),
            BcValue::I64(42)
        );

        registry.clear_slab_context();
        assert!(matches!(
            registry.resolve_dispatch(image_id, add_handle),
            Some(ResolvedDispatch::Wbc(_))
        ));
    }

    #[test]
    fn table_validation_rejects_inconsistent_hybrid_tables() {
        let slab = slab();
        let mut missing_slab = table();
        missing_slab.entries[0].wbc = WbcFallback::None;
        assert_eq!(
            missing_slab.validate(ExecutionMode::Hybrid, None),
            Err(SlabError::NativeSlabRequired)
        );
        assert_eq!(
            missing_slab.validate(ExecutionMode::Hybrid, Some(&slab)),
            Err(SlabError::MissingFallback(1))
        );
        assert_eq!(missing_slab.validate(ExecutionMode::FullAot, Some(&slab)), Ok(()));

        let mut bad_handle = table();
        bad_handle.entries[0].native = Some(1);
        assert_eq!(
            bad_handle.validate(ExecutionMode::Hybrid, Some(&slab)),
            Err(SlabError::OrphanNativeMethod(1))
        );
        let mut out_of_range = table();
        out_of_range.entries[0].native = Some(9);
        assert_eq!(
            out_of_range.validate(ExecutionMode::Hybrid, Some(&slab)),
            Err(SlabError::OrphanNativeMethod(1))
        );
        let mut unresolved = MethodFallbackTable {
            entries: vec![FallbackEntry {
                method: MethodHandle(4),
                native: None,
                wbc: WbcFallback::None,
            }],
        };
        assert_eq!(
            unresolved.validate(ExecutionMode::Wbc, None),
            Err(SlabError::UnresolvedMethod(4))
        );
        assert_eq!(
            unresolved.resolve(MethodHandle(4), false),
            None
        );
        unresolved.entries[0].wbc = WbcFallback::Local(3);
        assert_eq!(
            unresolved.resolve(MethodHandle(4), true),
            Some(ResolvedDispatch::Wbc(3))
        );
    }
}