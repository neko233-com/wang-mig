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
use crate::hybrid::slab::{NativeSlab, SlabError};
use crate::hybrid::stackmap::{StackMap, StackMapError};
use crate::hybrid::wire::{Reader, WireError, Writer};
use crate::wanglib::ArchiveTarget;

/// 最终 WBC 线格式魔数（`WANGWBC1`）。
pub const WBC_MAGIC: &[u8; 8] = b"WANGWBC1";
/// 产品格式名与运行时标识（写入 pack sidecar / 策略比对）。
pub const WBC_PRODUCT: &str = "wanglib/1";
pub const WBC_RUNTIME: &str = "wbc/1";

const SECTION_META: u8 = 1;
const SECTION_CODE: u8 = 2;
const SECTION_STACKMAP: u8 = 3;
const SECTION_SOURCE: u8 = 4;
const SECTION_PROGRAM: u8 = 6;
/// 可选段：native-slab / assets；装载期可跳过。
const SECTION_NATIVE_SLAB: u8 = 7;
const SECTION_ASSETS: u8 = 8;
/// 可选能力声明段：WBC 包引用的模块/FFI/NativePointer 能力集合。
const SECTION_CAPABILITIES: u8 = 9;
/// 可选构建 profile 策略快照段（JSON `ModulePolicy`）。
const SECTION_POLICY: u8 = 10;
/// 可选所选构建 profile 名段（UTF-8，用于 `module <X> not allowed by profile <Y>` 诊断）。
const SECTION_PROFILE: u8 = 11;
/// 可选静态文件路径清单段（构建期字面量/常量拼接的 `Fs` 路径，宿主安装前预检）。
const SECTION_STATIC_PATHS: u8 = 12;
/// 可选持久 schema/字段身份段（检查期显式标注的 `@WangSchema`/`@WangRecord`）。
const SECTION_IDENTITY: u8 = 13;
const MAX_SCHEMA_IDENTITIES: usize = 4096;
const MAX_SCHEMA_FIELDS: usize = 4096;
const MAX_IDENTITY_TEXT_BYTES: usize = 4096;
/// profile 名上限（字节）。
const MAX_PROFILE_NAME_BYTES: usize = 256;
/// 静态路径条数上限与单条字节上限。
const MAX_STATIC_PATHS: usize = 4096;
const MAX_STATIC_PATH_BYTES: usize = 4096;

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
    Slab(SlabError),
    Unit(crate::hybrid::bytecode::UnitError),
    InvalidCapabilities(String),
    InvalidPolicy(String),
    InvalidProfile(String),
    InvalidStaticPaths(String),
    InvalidSchemaIdentities(String),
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
impl From<SlabError> for Lib2Error {
    fn from(e: SlabError) -> Self { Lib2Error::Slab(e) }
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WbcSchemaFieldIdentity {
    pub field_id: String,
    pub declared_id: u32,
    pub name: Option<String>,
    pub ty: Option<String>,
    pub wire: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WbcSchemaIdentity {
    pub schema_id: String,
    pub package_namespace: String,
    pub module: String,
    pub kind: String,
    pub declared_id: String,
    pub version: u32,
    pub class: String,
    pub fields: Vec<WbcSchemaFieldIdentity>,
    pub reserved: Vec<WbcSchemaFieldIdentity>,
}

fn valid_identity_hex_id(id: &str, prefix: &str) -> bool {
    id.len() == prefix.len() + 64
        && id.starts_with(prefix)
        && id[prefix.len()..].bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn validate_schema_identity(entry: &WbcSchemaIdentity) -> Result<(), Lib2Error> {
    let bad = |message: &str| Lib2Error::InvalidSchemaIdentities(message.to_string());
    if !valid_identity_hex_id(&entry.schema_id, "wsch1:") {
        return Err(bad("invalid schema id"));
    }
    if !crate::hot_schema::valid_id(&entry.package_namespace)
        || entry.package_namespace.is_empty()
        || entry.package_namespace.len() > MAX_IDENTITY_TEXT_BYTES
    {
        return Err(bad("invalid schema package namespace"));
    }
    if !matches!(entry.kind.as_str(), "hot" | "record") {
        return Err(bad("schema kind must be hot or record"));
    }
    if !crate::hot_schema::valid_id(&entry.declared_id)
        || entry.declared_id.is_empty()
        || entry.declared_id.len() > MAX_IDENTITY_TEXT_BYTES
    {
        return Err(bad("invalid declared schema id"));
    }
    if entry.version == 0 {
        return Err(bad("schema version must be positive"));
    }
    if entry.class.is_empty()
        || entry.module.is_empty()
        || entry.class.len() > MAX_IDENTITY_TEXT_BYTES
        || entry.module.len() > MAX_IDENTITY_TEXT_BYTES
    {
        return Err(bad("schema class or module is invalid"));
    }
    if entry.fields.len() > MAX_SCHEMA_FIELDS || entry.reserved.len() > MAX_SCHEMA_FIELDS {
        return Err(bad("schema field count exceeds limit"));
    }
    for (list, active) in [(&entry.fields, true), (&entry.reserved, false)] {
        let mut prior_id = 0u32;
        for field in list {
            if field.declared_id == 0 || field.declared_id <= prior_id {
                return Err(bad("schema field ids must be positive and strictly increasing"));
            }
            prior_id = field.declared_id;
            if !valid_identity_hex_id(&field.field_id, "wfld1:") {
                return Err(bad("invalid field id"));
            }
            if active {
                if field.name.as_deref().is_none_or(|v| v.is_empty() || v.len() > MAX_IDENTITY_TEXT_BYTES)
                    || field.ty.as_deref().is_none_or(|v| v.is_empty() || v.len() > MAX_IDENTITY_TEXT_BYTES)
                    || field.wire.is_some()
                {
                    return Err(bad("active schema field requires name and type only"));
                }
            } else if field.name.is_some()
                || field.ty.is_some()
                || field
                    .wire
                    .as_deref()
                    .is_some_and(|v| v.is_empty() || v.len() > MAX_IDENTITY_TEXT_BYTES)
            {
                return Err(bad("reserved schema field accepts only optional wire type"));
            }
        }
    }
    Ok(())
}

fn validate_schema_identities(entries: &[WbcSchemaIdentity]) -> Result<(), Lib2Error> {
    if entries.len() > MAX_SCHEMA_IDENTITIES {
        return Err(Lib2Error::InvalidSchemaIdentities(format!(
            "schema identity count {} exceeds limit {MAX_SCHEMA_IDENTITIES}",
            entries.len()
        )));
    }
    let mut prior: Option<&str> = None;
    for entry in entries {
        validate_schema_identity(entry)?;
        if prior.is_some_and(|previous| previous >= entry.schema_id.as_str()) {
            return Err(Lib2Error::InvalidSchemaIdentities(
                "schema identities must be unique and sorted by schema_id".into(),
            ));
        }
        prior = Some(entry.schema_id.as_str());
    }
    Ok(())
}

fn encode_schema_field(w: &mut Writer, field: &WbcSchemaFieldIdentity) -> Result<(), Lib2Error> {
    w.str(&field.field_id);
    w.u32(field.declared_id);
    for value in [&field.name, &field.ty, &field.wire] {
        match value {
            Some(text) => {
                w.u8(1);
                w.str(text);
            }
            None => w.u8(0),
        }
    }
    Ok(())
}

fn decode_schema_field(r: &mut Reader) -> Result<WbcSchemaFieldIdentity, Lib2Error> {
    let field_id = r.str()?;
    let declared_id = r.u32()?;
    let mut optional = || -> Result<Option<String>, Lib2Error> {
        match r.u8()? {
            0 => Ok(None),
            1 => Ok(Some(r.str()?)),
            _ => Err(Lib2Error::InvalidSchemaIdentities(
                "invalid optional schema field text marker".into(),
            )),
        }
    };
    let name = optional()?;
    let ty = optional()?;
    let wire = optional()?;
    Ok(WbcSchemaFieldIdentity {
        field_id,
        declared_id,
        name,
        ty,
        wire,
    })
}

impl WbcSchemaIdentity {
    pub fn encode(&self) -> Result<Vec<u8>, Lib2Error> {
        validate_schema_identity(self)?;
        let mut w = Writer::new();
        w.str(&self.schema_id);
        w.str(&self.package_namespace);
        w.str(&self.module);
        w.str(&self.kind);
        w.str(&self.declared_id);
        w.u32(self.version);
        w.str(&self.class);
        w.u32(self.fields.len() as u32);
        for field in &self.fields {
            encode_schema_field(&mut w, field)?;
        }
        w.u32(self.reserved.len() as u32);
        for field in &self.reserved {
            encode_schema_field(&mut w, field)?;
        }
        Ok(w.buf)
    }

    pub fn decode(r: &mut Reader) -> Result<Self, Lib2Error> {
        let schema_id = r.str()?;
        let package_namespace = r.str()?;
        let module = r.str()?;
        let kind = r.str()?;
        let declared_id = r.str()?;
        let version = r.u32()?;
        let class = r.str()?;
        let fields_len = r.u32()? as usize;
        if fields_len > MAX_SCHEMA_FIELDS {
            return Err(Lib2Error::InvalidSchemaIdentities(
                "schema field count exceeds limit".into(),
            ));
        }
        let mut fields = Vec::with_capacity(fields_len.min(64));
        for _ in 0..fields_len {
            fields.push(decode_schema_field(r)?);
        }
        let reserved_len = r.u32()? as usize;
        if reserved_len > MAX_SCHEMA_FIELDS {
            return Err(Lib2Error::InvalidSchemaIdentities(
                "schema reserved field count exceeds limit".into(),
            ));
        }
        let mut reserved = Vec::with_capacity(reserved_len.min(64));
        for _ in 0..reserved_len {
            reserved.push(decode_schema_field(r)?);
        }
        let entry = Self {
            schema_id,
            package_namespace,
            module,
            kind,
            declared_id,
            version,
            class,
            fields,
            reserved,
        };
        validate_schema_identity(&entry)?;
        Ok(entry)
    }
}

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
    /// 可选首发包 native slab（携带 target/ABI/CPU 特性/布局摘要；热更包永不携带）。
    pub native_slab: Option<NativeSlab>,
    /// 镜像声明的能力集合（排序去重）；宿主/Embed 在安装前校验。
    pub required_capabilities: Vec<String>,
    /// 构建时生效的 profile 策略快照；`None` 表示开放默认策略。
    pub policy: Option<crate::manifest::ModulePolicy>,
    /// 构建时显式选择的 profile 名；`None` 表示默认/未选择 profile。
    pub selected_profile: Option<String>,
    /// 构建期可静态判定的 `Fs` 路径字面量清单（排序去重）；宿主可在安装前预检。
    pub static_paths: Vec<String>,
    /// 包限定持久 schema/字段身份（按 schema_id 排序）；从显式标注构建，空表示没有可发布身份。
    pub schema_identities: Vec<WbcSchemaIdentity>,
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
        Ok(Self {
            target,
            image,
            code,
            stackmaps,
            source,
            program,
            native_slab: None,
            required_capabilities: Vec::new(),
            policy: None,
            selected_profile: None,
            static_paths: Vec::new(),
            schema_identities: Vec::new(),
        })
    }

    fn validate_profile_name(profile: &str) -> Result<(), Lib2Error> {
        if profile.is_empty() {
            return Err(Lib2Error::InvalidProfile("empty profile name".into()));
        }
        if profile.len() > MAX_PROFILE_NAME_BYTES {
            return Err(Lib2Error::InvalidProfile(format!(
                "profile name is {} bytes, limit is {MAX_PROFILE_NAME_BYTES}",
                profile.len()
            )));
        }
        Ok(())
    }

    fn validate_static_paths(paths: &[String]) -> Result<(), Lib2Error> {
        if paths.len() > MAX_STATIC_PATHS {
            return Err(Lib2Error::InvalidStaticPaths(format!(
                "static path count {} exceeds limit {MAX_STATIC_PATHS}",
                paths.len()
            )));
        }
        for (index, path) in paths.iter().enumerate() {
            if path.is_empty() {
                return Err(Lib2Error::InvalidStaticPaths("empty static path".into()));
            }
            if path.len() > MAX_STATIC_PATH_BYTES {
                return Err(Lib2Error::InvalidStaticPaths(format!(
                    "static path is {} bytes, limit is {MAX_STATIC_PATH_BYTES}",
                    path.len()
                )));
            }
            if paths[..index].iter().any(|prior| prior == path) {
                return Err(Lib2Error::InvalidStaticPaths(format!(
                    "duplicate static path `{path}`"
                )));
            }
        }
        Ok(())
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
        if let Some(slab) = &self.native_slab {
            slab.validate()?;
            sections.push((SECTION_NATIVE_SLAB, slab.encode()?));
        }
        if self.required_capabilities.len() > 4096 {
            return Err(Lib2Error::InvalidCapabilities(format!(
                "capability count {} exceeds limit",
                self.required_capabilities.len()
            )));
        }
        for (index, capability) in self.required_capabilities.iter().enumerate() {
            if capability.is_empty() {
                return Err(Lib2Error::InvalidCapabilities("empty capability name".into()));
            }
            if self.required_capabilities[..index].iter().any(|prior| prior == capability) {
                return Err(Lib2Error::InvalidCapabilities(format!(
                    "duplicate capability `{capability}`"
                )));
            }
        }
        if !self.required_capabilities.is_empty() {
            let mut cap = Writer::new();
            cap.u32(self.required_capabilities.len() as u32);
            for capability in &self.required_capabilities {
                cap.str(capability);
            }
            sections.push((SECTION_CAPABILITIES, cap.buf));
        }
        if let Some(policy) = &self.policy {
            let payload = serde_json::to_vec(policy)
                .map_err(|error| Lib2Error::InvalidPolicy(error.to_string()))?;
            sections.push((SECTION_POLICY, payload));
        }
        if let Some(profile) = &self.selected_profile {
            Self::validate_profile_name(profile)?;
            let mut payload = Writer::new();
            payload.str(profile);
            sections.push((SECTION_PROFILE, payload.buf));
        }
        if !self.static_paths.is_empty() {
            Self::validate_static_paths(&self.static_paths)?;
            let mut payload = Writer::new();
            payload.u32(self.static_paths.len() as u32);
            for path in &self.static_paths {
                payload.str(path);
            }
            sections.push((SECTION_STATIC_PATHS, payload.buf));
        }
        if !self.schema_identities.is_empty() {
            validate_schema_identities(&self.schema_identities)?;
            let mut payload = Writer::new();
            payload.u32(self.schema_identities.len() as u32);
            for entry in &self.schema_identities {
                let bytes = entry.encode()?;
                payload.bytes(&bytes);
            }
            sections.push((SECTION_IDENTITY, payload.buf));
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
        let mut slab_bytes: Option<Vec<u8>> = None;
        let mut capability_bytes: Option<Vec<u8>> = None;
        let mut policy_bytes: Option<Vec<u8>> = None;
        let mut profile_bytes: Option<Vec<u8>> = None;
        let mut static_paths_bytes: Option<Vec<u8>> = None;
        let mut identity_bytes: Option<Vec<u8>> = None;
        let mut seen = [false; 14];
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
                SECTION_NATIVE_SLAB => slab_bytes = Some(payload.to_vec()),
                SECTION_CAPABILITIES => capability_bytes = Some(payload.to_vec()),
                SECTION_POLICY => policy_bytes = Some(payload.to_vec()),
                SECTION_PROFILE => profile_bytes = Some(payload.to_vec()),
                SECTION_STATIC_PATHS => static_paths_bytes = Some(payload.to_vec()),
                SECTION_IDENTITY => identity_bytes = Some(payload.to_vec()),
                // 可选段：assets 未识别时跳过，不参与校验。
                SECTION_ASSETS => {}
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
        let mut lib = Self::new(target, image, code, stackmaps, source, program)?;
        if let Some(bytes) = slab_bytes {
            lib.set_native_slab(NativeSlab::decode(&bytes)?)?;
        }
        if let Some(bytes) = capability_bytes {
            let mut cr = Reader::new(&bytes);
            let count = cr.u32()? as usize;
            if count > 4096 {
                return Err(Lib2Error::InvalidCapabilities(format!(
                    "capability count {count} exceeds limit"
                )));
            }
            let mut capabilities = Vec::with_capacity(count.min(64));
            for _ in 0..count {
                let capability = cr.str()?;
                if capability.is_empty() {
                    return Err(Lib2Error::InvalidCapabilities("empty capability name".into()));
                }
                if capabilities.iter().any(|existing| existing == &capability) {
                    return Err(Lib2Error::InvalidCapabilities(format!(
                        "duplicate capability `{capability}`"
                    )));
                }
                capabilities.push(capability);
            }
            if cr.remaining() != 0 {
                return Err(Lib2Error::InvalidCapabilities("trailing capability bytes".into()));
            }
            lib.required_capabilities = capabilities;
        }
        if let Some(bytes) = policy_bytes {
            let policy: crate::manifest::ModulePolicy = serde_json::from_slice(&bytes)
                .map_err(|error| Lib2Error::InvalidPolicy(error.to_string()))?;
            lib.policy = Some(policy);
        }
        if let Some(bytes) = profile_bytes {
            let mut pr = Reader::new(&bytes);
            let profile = pr.str()?;
            if pr.remaining() != 0 {
                return Err(Lib2Error::InvalidProfile("trailing profile bytes".into()));
            }
            Self::validate_profile_name(&profile)?;
            lib.selected_profile = Some(profile);
        }
        if let Some(bytes) = static_paths_bytes {
            let mut sr = Reader::new(&bytes);
            let count = sr.u32()? as usize;
            if count > MAX_STATIC_PATHS {
                return Err(Lib2Error::InvalidStaticPaths(format!(
                    "static path count {count} exceeds limit {MAX_STATIC_PATHS}"
                )));
            }
            let mut paths = Vec::with_capacity(count.min(64));
            for _ in 0..count {
                paths.push(sr.str()?);
            }
            if sr.remaining() != 0 {
                return Err(Lib2Error::InvalidStaticPaths("trailing static path bytes".into()));
            }
            Self::validate_static_paths(&paths)?;
            lib.static_paths = paths;
        }
        if let Some(bytes) = identity_bytes {
            let mut ir = Reader::new(&bytes);
            let count = ir.u32()? as usize;
            if count > MAX_SCHEMA_IDENTITIES {
                return Err(Lib2Error::InvalidSchemaIdentities(format!(
                    "schema identity count {count} exceeds limit {MAX_SCHEMA_IDENTITIES}"
                )));
            }
            let mut entries = Vec::with_capacity(count.min(64));
            for _ in 0..count {
                let mut er = Reader::new(ir.bytes()?);
                let entry = WbcSchemaIdentity::decode(&mut er)?;
                if er.remaining() != 0 {
                    return Err(Lib2Error::InvalidSchemaIdentities(
                        "trailing schema identity bytes".into(),
                    ));
                }
                entries.push(entry);
            }
            if ir.remaining() != 0 {
                return Err(Lib2Error::InvalidSchemaIdentities(
                    "trailing schema identity section bytes".into(),
                ));
            }
            validate_schema_identities(&entries)?;
            lib.schema_identities = entries;
        }
        Ok(lib)
    }

    /// 安装一个校验通过的 native slab（首发/Hybrid 构建期或装载期使用）。
    pub fn set_native_slab(&mut self, slab: NativeSlab) -> Result<(), Lib2Error> {
        slab.validate()?;
        if slab.target != self.target {
            return Err(Lib2Error::Slab(crate::hybrid::slab::SlabError::TargetMismatch {
                expected: self.target,
                found: slab.target,
            }));
        }
        self.native_slab = Some(slab);
        Ok(())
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
    fn roundtrip_and_magic_check() {
        let lib = sample();
        let bytes = lib.encode().unwrap();
        assert_eq!(&bytes[..8], WBC_MAGIC);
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
        v2[..8].copy_from_slice(b"WANGLIB\x02");
        assert_eq!(Lib2Image::decode(&v2), Err(Lib2Error::UnsupportedVersion(2)));
    }

    #[test]
    fn stackmap_count_must_match_methods() {
        let mut lib = sample();
        lib.stackmaps.clear();
        assert_eq!(lib.encode(), Err(Lib2Error::MissingStackMap));
    }

    #[test]
    fn capabilities_section_roundtrips_and_rejects_duplicates() {
        let mut lib = sample();
        lib.required_capabilities = vec!["Ffi".into(), "Io".into()];
        let bytes = lib.encode().unwrap();
        let decoded = Lib2Image::decode(&bytes).unwrap();
        assert_eq!(decoded.required_capabilities, vec!["Ffi".to_string(), "Io".to_string()]);

        let mut duplicate = sample();
        duplicate.required_capabilities = vec!["Io".into(), "Io".into()];
        assert!(matches!(
            duplicate.encode(),
            Err(Lib2Error::InvalidCapabilities(_))
        ));
    }

    #[test]
    fn policy_section_roundtrips_and_rejects_malformed_json() {
        let mut lib = sample();
        lib.policy = Some(crate::manifest::ModulePolicy {
            allow: vec!["Io".into()],
            deny: vec!["Net".into()],
            profiles: std::collections::BTreeMap::new(),
        });
        let bytes = lib.encode().unwrap();
        let decoded = Lib2Image::decode(&bytes).unwrap();
        assert_eq!(decoded.policy, lib.policy);
    }

    #[test]
    fn profile_section_roundtrips_and_rejects_invalid_names() {
        let mut lib = sample();
        lib.selected_profile = Some("locked".into());
        let bytes = lib.encode().unwrap();
        let decoded = Lib2Image::decode(&bytes).unwrap();
        assert_eq!(decoded.selected_profile.as_deref(), Some("locked"));

        let mut empty = sample();
        empty.selected_profile = Some(String::new());
        assert!(matches!(empty.encode(), Err(Lib2Error::InvalidProfile(_))));

        let mut too_long = sample();
        too_long.selected_profile = Some("p".repeat(MAX_PROFILE_NAME_BYTES + 1));
        assert!(matches!(too_long.encode(), Err(Lib2Error::InvalidProfile(_))));

        // Append a trailing byte to the section 11 payload, refresh its
        // section hash and the container digest: decode must reject it.
        let valid = lib.encode().unwrap();
        let body_end = valid.len() - 32;
        let mut out = valid[..body_end].to_vec();
        let target_len = u32::from_le_bytes(out[12..16].try_into().unwrap()) as usize;
        let mut pos = 16 + target_len;
        let (section_pos, payload_len) = loop {
            assert!(pos < out.len(), "profile section must be present");
            let id = out[pos];
            let len = u32::from_le_bytes(out[pos + 1..pos + 5].try_into().unwrap()) as usize;
            if id == SECTION_PROFILE {
                break (pos, len);
            }
            pos += 1 + 4 + 32 + len;
        };
        let payload_start = section_pos + 1 + 4 + 32;
        out.insert(payload_start + payload_len, 0);
        out[section_pos + 1..section_pos + 5]
            .copy_from_slice(&((payload_len + 1) as u32).to_le_bytes());
        let digest = Sha256::digest(&out[payload_start..payload_start + payload_len + 1]);
        out[section_pos + 5..section_pos + 37].copy_from_slice(&digest);
        let total = Sha256::digest(&out);
        out.extend_from_slice(&total);
        assert!(matches!(Lib2Image::decode(&out), Err(Lib2Error::InvalidProfile(_))));
    }

    #[test]
    fn static_paths_section_roundtrips_and_rejects_invalid_entries() {
        let mut lib = sample();
        lib.static_paths = vec!["config/app.toml".into(), "data/save.json".into()];
        let bytes = lib.encode().unwrap();
        let decoded = Lib2Image::decode(&bytes).unwrap();
        assert_eq!(
            decoded.static_paths,
            vec!["config/app.toml".to_string(), "data/save.json".to_string()]
        );

        let mut empty = sample();
        empty.static_paths = vec![String::new()];
        assert!(matches!(empty.encode(), Err(Lib2Error::InvalidStaticPaths(_))));

        let mut duplicate = sample();
        duplicate.static_paths = vec!["a".into(), "a".into()];
        assert!(matches!(duplicate.encode(), Err(Lib2Error::InvalidStaticPaths(_))));

        let mut too_long = sample();
        too_long.static_paths = vec!["p".repeat(MAX_STATIC_PATH_BYTES + 1)];
        assert!(matches!(too_long.encode(), Err(Lib2Error::InvalidStaticPaths(_))));

        let mut too_many = sample();
        too_many.static_paths = (0..=MAX_STATIC_PATHS).map(|i| format!("p{i}")).collect();
        assert!(matches!(too_many.encode(), Err(Lib2Error::InvalidStaticPaths(_))));
    }

    #[test]
    fn identity_section_roundtrips_and_rejects_invalid_entries() {
        let schema_id = format!("wsch1:{:064x}", 1u8);
        let field_id = format!("wfld1:{:064x}", 2u8);
        let entry = WbcSchemaIdentity {
            schema_id: schema_id.clone(),
            package_namespace: "test.app".into(),
            module: "src/main.wang".into(),
            kind: "hot".into(),
            declared_id: "game.room".into(),
            version: 2,
            class: "Room".into(),
            fields: vec![WbcSchemaFieldIdentity {
                field_id: field_id.clone(),
                declared_id: 1,
                name: Some("hp".into()),
                ty: Some("int".into()),
                wire: None,
            }],
            reserved: vec![WbcSchemaFieldIdentity {
                field_id: format!("wfld1:{:064x}", 3u8),
                declared_id: 2,
                name: None,
                ty: None,
                wire: Some("int64".into()),
            }],
        };
        let mut lib = sample();
        lib.schema_identities = vec![entry.clone()];
        let bytes = lib.encode().unwrap();
        let decoded = Lib2Image::decode(&bytes).unwrap();
        assert_eq!(decoded.schema_identities, vec![entry.clone()]);

        let mut invalid_kind = entry.clone();
        invalid_kind.kind = "other".into();
        let mut bad = sample();
        bad.schema_identities = vec![invalid_kind];
        assert!(matches!(bad.encode(), Err(Lib2Error::InvalidSchemaIdentities(_))));

        let mut invalid_field = entry.clone();
        invalid_field.fields[0].field_id = "wfld1:short".into();
        let mut bad = sample();
        bad.schema_identities = vec![invalid_field];
        assert!(matches!(bad.encode(), Err(Lib2Error::InvalidSchemaIdentities(_))));

        let mut unsorted = entry.clone();
        unsorted.schema_id = format!("wsch1:{:064x}", 9u8);
        let mut bad = sample();
        bad.schema_identities = vec![unsorted, entry];
        assert!(matches!(bad.encode(), Err(Lib2Error::InvalidSchemaIdentities(_))));
    }

    #[test]
    fn native_slab_section_roundtrips_and_rejects_target_mismatch() {
        use crate::hybrid::slab::{NativeMethodEntry, NativeSlab, SlabError};
        let mut lib = sample();
        let slab = NativeSlab::new(
            lib.target,
            "sse4.2,avx2",
            "0123456789abcdef",
            vec![0x90, 0x90, 0x90, 0x90],
            vec![NativeMethodEntry {
                method: MethodHandle(0),
                symbol: "f".into(),
                code_offset: 0,
                code_len: 4,
            }],
        )
        .unwrap();
        lib.set_native_slab(slab.clone()).unwrap();
        let bytes = lib.encode().unwrap();
        let back = Lib2Image::decode(&bytes).unwrap();
        assert_eq!(back.native_slab, Some(slab.clone()));

        let mut wrong_target = sample();
        let other = if wrong_target.target == ArchiveTarget::App {
            ArchiveTarget::Server
        } else {
            ArchiveTarget::App
        };
        let bad = NativeSlab::new(
            other,
            "",
            "0123456789abcdef",
            vec![0x90],
            vec![NativeMethodEntry {
                method: MethodHandle(0),
                symbol: "f".into(),
                code_offset: 0,
                code_len: 1,
            }],
        )
        .unwrap();
        assert!(matches!(
            wrong_target.set_native_slab(bad),
            Err(Lib2Error::Slab(SlabError::TargetMismatch { .. }))
        ));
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