//! WBC 容器（产品格式 `wanglib/1`，运行时 `wbc/1`）：`wangmeta` 类型镜像 +
//! WBC 字节码 + 栈图 + 可选全语言程序段 + 可选诊断源码。
//!
//! `decode` 在返回前完成魔数 / 版本 / 段摘要 / 整体摘要 / 镜像 / 程序段校验，调用方
//! 拿到的 [`Lib2Image`] 可以直接安装。源码段只用于诊断，不参与执行；旧
//! `WANGLIB\x01` / `WANGLIB\x02` 迁移期魔数不再被接受。

use sha2::{Digest, Sha256};

use crate::hybrid::bytecode::{BytecodeError, CodeUnit};
use crate::hybrid::image::{ImageError, WangImage};
use crate::hybrid::program::{ProgramError, WbcProgram};
use crate::hybrid::stackmap::{StackMap, StackMapError};
use crate::hybrid::wire::{Reader, WireError, Writer};
use crate::wanglib::ArchiveTarget;

/// 最终 WBC 线格式魔数（`WANGWBC1`）。
pub const WBC_MAGIC: &[u8; 8] = b"WANGWBC1";
/// 产品格式名与运行时标识（写入 pack sidecar / 策略比对）。
pub const WBC_PRODUCT: &str = "wanglib/1";
pub const WBC_RUNTIME: &str = "wbc/1";
/// 迁移期旧魔数别名，仅用于版本探测与错误报告，解码已拒绝。
pub const WANGLIB2_MAGIC: &[u8; 8] = b"WANGLIB\x02";

const SECTION_META: u8 = 1;
const SECTION_CODE: u8 = 2;
const SECTION_STACKMAP: u8 = 3;
const SECTION_SOURCE: u8 = 4;
const SECTION_PROGRAM: u8 = 6;
/// 可选段：native-slab / assets；装载期可跳过。
const SECTION_NATIVE_SLAB: u8 = 7;
const SECTION_ASSETS: u8 = 8;

#[derive(Debug, Clone, PartialEq)]
pub enum Lib2Error {
    BadMagic,
    UnsupportedVersion(u8),
    Truncated,
    AbiMismatch { expected: u32, found: u32 },
    BadTarget(String),
    DuplicateSection(u8),
    UnknownSection(u8),
    MissingMeta,
    MissingCode,
    MissingStackMap,
    SectionHashMismatch(u8),
    DigestMismatch,
    TrailingBytes,
    Wire(WireError),
    Image(ImageError),
    Code(BytecodeError),
    StackMap(StackMapError),
    Program(ProgramError),
    Unit(crate::hybrid::bytecode::UnitError),
}

impl From<WireError> for Lib2Error {
    fn from(e: WireError) -> Self { Lib2Error::Wire(e) }
}
impl From<ImageError> for Lib2Error {
    fn from(e: ImageError) -> Self { Lib2Error::Image(e) }
}
impl From<BytecodeError> for Lib2Error {
    fn from(e: BytecodeError) -> Self { Lib2Error::Code(e) }
}
impl From<StackMapError> for Lib2Error {
    fn from(e: StackMapError) -> Self { Lib2Error::StackMap(e) }
}
impl From<ProgramError> for Lib2Error {
    fn from(e: ProgramError) -> Self { Lib2Error::Program(e) }
}
impl From<crate::hybrid::bytecode::UnitError> for Lib2Error {
    fn from(e: crate::hybrid::bytecode::UnitError) -> Self { Lib2Error::Unit(e) }
}

impl std::fmt::Display for Lib2Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Lib2Error {}

#[derive(Debug, Clone, PartialEq)]
pub struct Lib2Image {
    pub target: ArchiveTarget,
    pub image: WangImage,
    pub code: CodeUnit,
    /// 与 `code` 中方法一一对应的 safepoint 栈图按下标存放；纯标量无引用方法可用空栈图。
    pub stackmaps: Vec<StackMap>,
    pub source: Option<String>,
    /// 可选全语言程序段（模块 / 类型 / 函数 / 常量池 / 导入 / 异常 / async / 调试）。
    pub program: Option<WbcProgram>,
}

/// 探测归档版本：只读取前 8 字节魔数，不解析内容。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveVersion {
    V1,
    V2,
    Unknown,
}

pub fn peek_version(bytes: &[u8]) -> ArchiveVersion {
    match bytes.get(..8) {
        Some(b"WANGLIB\x01") => ArchiveVersion::V1,
        Some(m) if m == WANGLIB2_MAGIC || m == WBC_MAGIC => ArchiveVersion::V2,
        _ => ArchiveVersion::Unknown,
    }
}

impl Lib2Image {
    /// 构造并校验。栈图数量必须等于字节码方法数量；程序段按下标边界校验。
    pub fn new(
        target: ArchiveTarget,
        image: WangImage,
        code: CodeUnit,
        stackmaps: Vec<StackMap>,
        source: Option<String>,
        program: Option<WbcProgram>,
    ) -> Result<Self, Lib2Error> {
        image.validate()?;
        for map in &stackmaps {
            map.validate()?;
        }
        if stackmaps.len() != code.methods.len() {
            return Err(Lib2Error::MissingStackMap);
        }
        if let Some(program) = &program {
            program.validate(code.methods.len() as u32)?;
        }
        Ok(Self { target, image, code, stackmaps, source, program })
    }

    pub fn encode(&self) -> Result<Vec<u8>, Lib2Error> {
        // 编码前再校验一次，防止绕过 `new` 直接构造出的不一致镜像被写出。
        self.image.validate()?;
        if self.stackmaps.len() != self.code.methods.len() {
            return Err(Lib2Error::MissingStackMap);
        }
        let mut sections: Vec<(u8, Vec<u8>)> = Vec::new();
        sections.push((SECTION_META, self.image.encode()));
        sections.push((SECTION_CODE, self.code.encode()));
        let mut sm = Writer::new();
        sm.u32(self.stackmaps.len() as u32);
        for map in &self.stackmaps {
            sm.bytes(&map.encode());
        }
        sections.push((SECTION_STACKMAP, sm.buf));
        if let Some(src) = &self.source {
            sections.push((SECTION_SOURCE, src.as_bytes().to_vec()));
        }
        if let Some(program) = &self.program {
            sections.push((SECTION_PROGRAM, program.encode()));
        }

        let mut out = Vec::new();
        out.extend_from_slice(WBC_MAGIC);
        out.extend_from_slice(&self.image.abi_version.to_le_bytes());
        let target_tag = self.target.tag();
        let mut head = Writer::new();
        head.str(target_tag);
        out.extend_from_slice(&head.buf);

        for (id, payload) in &sections {
            let digest = Sha256::digest(payload);
            out.push(*id);
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&digest);
            out.extend_from_slice(payload);
        }
        let total = Sha256::digest(&out);
        out.extend_from_slice(&total);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Lib2Error> {
        // 1. 魔数与整体摘要。
        let magic = bytes.get(..8).ok_or(Lib2Error::Truncated)?;
        if magic != WBC_MAGIC {
            if magic.get(..7) == Some(b"WANGLIB") {
                return Err(Lib2Error::UnsupportedVersion(magic[7]));
            }
            return Err(Lib2Error::BadMagic);
        }
        if bytes.len() < 8 + 4 + 32 {
            return Err(Lib2Error::Truncated);
        }
        let body_end = bytes.len() - 32;
        let (body, digest) = bytes.split_at(body_end);
        let expected = Sha256::digest(body);
        if expected.as_slice() != digest {
            return Err(Lib2Error::DigestMismatch);
        }

        let mut r = Reader::new(body);
        r.take(8)?;
        let abi_version = r.u32()?;
        if abi_version != crate::hybrid::abi::WY_ABI_VERSION {
            return Err(Lib2Error::AbiMismatch {
                expected: crate::hybrid::abi::WY_ABI_VERSION,
                found: abi_version,
            });
        }
        let target_tag = r.str()?;
        let target = ArchiveTarget::parse_tag(&target_tag).map_err(|_| Lib2Error::BadTarget(target_tag))?;

        let mut meta: Option<Vec<u8>> = None;
        let mut code_bytes: Option<Vec<u8>> = None;
        let mut stack_bytes: Option<Vec<u8>> = None;
        let mut source: Option<String> = None;
        let mut program_bytes: Option<Vec<u8>> = None;
        let mut seen = [false; 9];
        while r.remaining() > 0 {
            let id = r.u8()?;
            if id == 0 || id as usize >= seen.len() {
                return Err(Lib2Error::UnknownSection(id));
            }
            if seen[id as usize] {
                return Err(Lib2Error::DuplicateSection(id));
            }
            seen[id as usize] = true;
            let len = r.u32()? as usize;
            let hash = r.take(32)?;
            let payload = r.take(len)?;
            if Sha256::digest(payload).as_slice() != hash {
                return Err(Lib2Error::SectionHashMismatch(id));
            }
            match id {
                SECTION_META => meta = Some(payload.to_vec()),
                SECTION_CODE => code_bytes = Some(payload.to_vec()),
                SECTION_STACKMAP => stack_bytes = Some(payload.to_vec()),
                SECTION_SOURCE => {
                    source = Some(String::from_utf8(payload.to_vec()).map_err(|_| Lib2Error::Wire(WireError::BadUtf8))?)
                }
                SECTION_PROGRAM => program_bytes = Some(payload.to_vec()),
                // 可选段：native-slab / assets 未识别时跳过，不参与校验。
                SECTION_NATIVE_SLAB | SECTION_ASSETS => {}
                _ => return Err(Lib2Error::UnknownSection(id)),
            }
        }

        let image = WangImage::decode(&meta.ok_or(Lib2Error::MissingMeta)?)?;
        if image.abi_version != abi_version {
            return Err(Lib2Error::AbiMismatch { expected: abi_version, found: image.abi_version });
        }
        let code = CodeUnit::decode(&code_bytes.ok_or(Lib2Error::MissingCode)?)?;
        let stack_section = stack_bytes.ok_or(Lib2Error::MissingStackMap)?;
        let mut sr = Reader::new(&stack_section);
        let map_count = sr.u32()? as usize;
        if map_count != code.methods.len() {
            return Err(Lib2Error::MissingStackMap);
        }
        let mut stackmaps = Vec::with_capacity(map_count.min(64));
        for _ in 0..map_count {
            stackmaps.push(StackMap::decode(sr.bytes()?)?);
        }
        if sr.remaining() != 0 {
            return Err(Lib2Error::TrailingBytes);
        }
        let program = match program_bytes {
            Some(bytes) => Some(WbcProgram::decode(&bytes, code.methods.len() as u32)?),
            None => None,
        };
        Self::new(target, image, code, stackmaps, source, program)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hybrid::abi::{AbiScalar, AbiSignature, AbiType, ImageId, MethodHandle, TypeHandle};
    use crate::hybrid::bytecode::{Instruction, MethodCode, MethodSig, Op, RegType};
    use crate::hybrid::image::{CodeRef, MethodDef, MethodFlags, TypeRef};
    use crate::hybrid::stackmap::{Safepoint, SlotKind};

    fn sample() -> Lib2Image {
        let mut image = WangImage::new(ImageId(2), 5, 7);
        image.types.push({
            let layout = crate::hybrid::image::compute_struct_layout(&[
                crate::hybrid::image::FieldLayoutInput { size: 8, align: 8, is_ref: false },
            ])
            .unwrap();
            let fields = vec![crate::hybrid::image::FieldDef {
                name: "hp".into(),
                ty: TypeRef::I64,
                offset: 0,
                size: 8,
            }];
            let hash = crate::hybrid::image::layout_hash("Hero", crate::hybrid::image::TypeKind::Class, &layout, &fields);
            crate::hybrid::image::TypeDef {
                id: TypeHandle(1),
                name: "Hero".into(),
                kind: crate::hybrid::image::TypeKind::Class,
                generic_params: 0,
                fields,
                interfaces: vec![],
                layout,
                layout_hash: hash,
            }
        });
        image.methods.push(MethodDef {
            handle: MethodHandle(0),
            owner: TypeHandle(1),
            name: "Twice".into(),
            params: vec![TypeRef::I64],
            ret: TypeRef::I64,
            abi: AbiSignature::new(vec![AbiType::Scalar(AbiScalar::I64)], AbiType::Scalar(AbiScalar::I64)),
            flags: MethodFlags(MethodFlags::HOT_UPDATABLE | MethodFlags::EXPORTED),
            code: Some(CodeRef { unit: 0, method: 0 }),
        });
        let code = CodeUnit {
            methods: vec![MethodCode {
                sig: MethodSig::new(vec![RegType::I64], RegType::I64),
                num_regs: 3,
                pool: vec![],
                handlers: Vec::new(),
                code: vec![
                    Instruction::new(Op::AddI64, 1, 0, 0, 0),
                    Instruction::new(Op::Ret, 1, 1, 0, 0),
                ],
            }],
        };
        let stackmaps = vec![StackMap::new(vec![Safepoint {
            pc: 0,
            slots: vec![SlotKind::Scalar, SlotKind::Dead, SlotKind::Dead],
        }])
        .unwrap()];
        Lib2Image::new(ArchiveTarget::Android, image, code, stackmaps, Some("fn Twice(x: int64) -> int64 { return x + x; }".into()), None).unwrap()
    }

    #[test]
    fn roundtrip_and_version_peek() {
        let lib = sample();
        let bytes = lib.encode().unwrap();
        assert_eq!(peek_version(&bytes), ArchiveVersion::V2);
        assert_eq!(peek_version(b"WANGLIB\x01...."), ArchiveVersion::V1);
        assert_eq!(peek_version(b"junk"), ArchiveVersion::Unknown);
        let back = Lib2Image::decode(&bytes).unwrap();
        assert_eq!(lib, back);
        assert_eq!(back.image.generation, 5);
        assert_eq!(back.target, ArchiveTarget::Android);
    }

    #[test]
    fn tampering_is_rejected() {
        let bytes = sample().encode().unwrap();
        // 翻转任意负载字节 → 整体摘要失败。
        let mut bad = bytes.clone();
        let mid = bad.len() / 2;
        bad[mid] ^= 0x01;
        assert_eq!(Lib2Image::decode(&bad), Err(Lib2Error::DigestMismatch));

        // 截断 → 摘要失败或截断。
        let short = &bytes[..bytes.len() - 1];
        assert!(Lib2Image::decode(short).is_err());

        // 旧 WANGLIB 魔数（v1 源码归档 / v2 迁移期容器）一律拒绝，明确报告版本。
        let mut v1 = bytes.clone();
        v1[..8].copy_from_slice(b"WANGLIB\x01");
        assert_eq!(Lib2Image::decode(&v1), Err(Lib2Error::UnsupportedVersion(1)));
        let mut v2 = bytes.clone();
        v2[..8].copy_from_slice(WANGLIB2_MAGIC);
        assert_eq!(Lib2Image::decode(&v2), Err(Lib2Error::UnsupportedVersion(2)));
    }

    #[test]
    fn stackmap_count_must_match_methods() {
        let mut lib = sample();
        lib.stackmaps.clear();
        assert_eq!(lib.encode(), Err(Lib2Error::MissingStackMap));
    }

    #[test]
    fn program_section_roundtrips_through_container() {
        use crate::hybrid::program::{FunctionEntry, ModuleEntry, WbcProgram};
        let mut lib = sample();
        let program = WbcProgram {
            modules: vec![ModuleEntry {
                id: 0,
                name: "main.wang".into(),
                is_entry: true,
                imports: vec![],
                policy_hash: [0u8; 32],
            }],
            functions: vec![FunctionEntry {
                id: 0,
                module: 0,
                name: "Twice".into(),
                param_regs: vec![0],
                num_regs: 3,
                code_index: 0,
                exception_table: u32::MAX,
                debug_index: u32::MAX,
            }],
            ..Default::default()
        };
        lib.program = Some(program);
        let bytes = lib.encode().unwrap();
        let back = Lib2Image::decode(&bytes).unwrap();
        assert_eq!(lib, back);
        assert!(back.program.is_some());
    }
}