//! `wangmeta`：随 native 代码一起打包的完整类型镜像，不做链接期裁剪。
//!
//! - `TypeDef` / `MethodDef` 是 AOT 与 VM 共享的唯一描述；AOT 发射器不从符号表反推布局。
//! - `TypeLayout` 是 ABI 视角的规范布局，由 [`compute_struct_layout`] 统一计算；
//!   `layout_hash` 用于热更兼容检查（布局/字段/类型任一变化即不兼容）。
//! - 泛型定义保留在镜像中，闭合实例由 [`InstantiationTable`] 按 `(def, args)` 按需实例化，
//!   因此不存在 HybridCLR 式「AOT 泛型缺失后补元数据」的步骤。

use std::collections::HashMap;

use sha2::{Digest, Sha256};

use crate::hybrid::abi::{
    AbiScalar, AbiSignature, AbiType, ImageId, MethodHandle, MethodKey, TypeHandle, WY_ABI_VERSION,
};
use crate::hybrid::wire::{Reader, Writer, WireError};

pub const WANGMETA_MAGIC: &[u8; 8] = b"WANGMETA";
pub const WANGMETA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    Wire(WireError),
    BadMagic,
    BadVersion(u32),
    AbiVersionMismatch { expected: u32, found: u32 },
    DuplicateType(u32),
    DuplicateMethod(u32),
    DuplicateExport(String),
    DuplicateField { owner: u32, name: String },
    InterfaceMissing { owner: u32, interface: u32 },
    InvalidAlignment(u32),
    LayoutOverflow,
    LayoutHashMismatch(u32),
    OwnerMissing(u32),
    ExportMissing(u32),
    TooMany(usize),
}

impl From<WireError> for ImageError {
    fn from(e: WireError) -> Self {
        ImageError::Wire(e)
    }
}

impl std::fmt::Display for ImageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ImageError {}

const MAX_ITEMS: usize = 1 << 20;

/// 结构字段与成员类型引用。镜像内用本镜像的 `TypeHandle`。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TypeRef {
    Void,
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
    Ref(TypeHandle),
    /// 泛型形参（0 起）。
    Generic(u16),
    /// 动态数组，元素类型。
    Array(Box<TypeRef>),
    /// 定长数组，元素类型 + 个数。
    FixedArray(Box<TypeRef>, u32),
}

impl TypeRef {
    fn encode(&self, w: &mut Writer) {
        match self {
            TypeRef::Void => w.u8(0),
            TypeRef::Bool => w.u8(1),
            TypeRef::I8 => w.u8(2),
            TypeRef::I16 => w.u8(3),
            TypeRef::I32 => w.u8(4),
            TypeRef::I64 => w.u8(5),
            TypeRef::U8 => w.u8(6),
            TypeRef::U16 => w.u8(7),
            TypeRef::U32 => w.u8(8),
            TypeRef::U64 => w.u8(9),
            TypeRef::F32 => w.u8(10),
            TypeRef::F64 => w.u8(11),
            TypeRef::Ref(h) => {
                w.u8(12);
                w.u32(h.0);
            }
            TypeRef::Generic(i) => {
                w.u8(13);
                w.u16(*i);
            }
            TypeRef::Array(inner) => {
                w.u8(14);
                inner.encode(w);
            }
            TypeRef::FixedArray(inner, n) => {
                w.u8(15);
                w.u32(*n);
                inner.encode(w);
            }
        }
    }

    fn decode(r: &mut Reader) -> Result<Self, ImageError> {
        Ok(match r.u8()? {
            0 => TypeRef::Void,
            1 => TypeRef::Bool,
            2 => TypeRef::I8,
            3 => TypeRef::I16,
            4 => TypeRef::I32,
            5 => TypeRef::I64,
            6 => TypeRef::U8,
            7 => TypeRef::U16,
            8 => TypeRef::U32,
            9 => TypeRef::U64,
            10 => TypeRef::F32,
            11 => TypeRef::F64,
            12 => TypeRef::Ref(TypeHandle(r.u32()?)),
            13 => TypeRef::Generic(r.u16()?),
            14 => TypeRef::Array(Box::new(TypeRef::decode(r)?)),
            15 => {
                let n = r.u32()?;
                TypeRef::FixedArray(Box::new(TypeRef::decode(r)?), n)
            }
            tag => return Err(ImageError::Wire(WireError::BadTag(tag))),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeKind {
    Struct,
    Class,
    Enum { repr: AbiScalar },
    Interface,
}

impl TypeKind {
    fn encode(self, w: &mut Writer) {
        match self {
            TypeKind::Struct => w.u8(0),
            TypeKind::Class => w.u8(1),
            TypeKind::Enum { repr } => {
                w.u8(2);
                encode_scalar(repr, w);
            }
            TypeKind::Interface => w.u8(3),
        }
    }

    fn decode(r: &mut Reader) -> Result<Self, ImageError> {
        Ok(match r.u8()? {
            0 => TypeKind::Struct,
            1 => TypeKind::Class,
            2 => TypeKind::Enum { repr: decode_scalar(r)? },
            3 => TypeKind::Interface,
            tag => return Err(ImageError::Wire(WireError::BadTag(tag))),
        })
    }
}

fn encode_scalar(s: AbiScalar, w: &mut Writer) {
    w.u8(match s {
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

fn decode_scalar(r: &mut Reader) -> Result<AbiScalar, ImageError> {
    Ok(match r.u8()? {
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
        tag => return Err(ImageError::Wire(WireError::BadTag(tag))),
    })
}

/// 规范对象布局（由打包期与运行期共用同一算法）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeLayout {
    pub size_bytes: u32,
    pub align_bytes: u32,
    /// 引用字段相对对象起始的字节偏移，升序；用于布局/引用槽校验与诊断（运行时无 GC）。
    pub ref_offsets: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldLayoutInput {
    pub size: u32,
    pub align: u32,
    pub is_ref: bool,
}

/// 按声明顺序自然对齐打包字段；对象整体对齐取字段最大对齐（至少 1）。
pub fn compute_struct_layout(fields: &[FieldLayoutInput]) -> Result<TypeLayout, ImageError> {
    let mut offset = 0u32;
    let mut max_align = 1u32;
    let mut refs = Vec::new();
    for f in fields {
        if f.align == 0 {
            return Err(ImageError::InvalidAlignment(0));
        }
        let align = f.align.next_power_of_two();
        max_align = max_align.max(align);
        offset = round_up(offset, align).ok_or(ImageError::LayoutOverflow)?;
        if f.is_ref {
            refs.push(offset);
        }
        offset = offset.checked_add(f.size).ok_or(ImageError::LayoutOverflow)?;
    }
    let size = round_up(offset, max_align).ok_or(ImageError::LayoutOverflow)?;
    Ok(TypeLayout {
        size_bytes: size,
        align_bytes: max_align,
        ref_offsets: refs,
    })
}

fn round_up(value: u32, align: u32) -> Option<u32> {
    let mask = align - 1;
    value.checked_add(mask).map(|v| v & !mask)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDef {
    pub name: String,
    pub ty: TypeRef,
    pub offset: u32,
    pub size: u32,
}

/// 热更兼容判定用的布局哈希。覆盖类型名、种类、每个字段的名字/偏移/大小/类型等完整描述。
pub fn layout_hash(type_name: &str, kind: TypeKind, layout: &TypeLayout, fields: &[FieldDef]) -> [u8; 32] {
    let mut w = Writer::new();
    w.bytes(b"wang.layout.v1");
    w.str(type_name);
    kind.encode(&mut w);
    w.u32(layout.size_bytes);
    w.u32(layout.align_bytes);
    w.u32(layout.ref_offsets.len() as u32);
    for off in &layout.ref_offsets {
        w.u32(*off);
    }
    w.u32(fields.len() as u32);
    for f in fields {
        w.str(&f.name);
        f.ty.encode(&mut w);
        w.u32(f.offset);
        w.u32(f.size);
    }
    let digest = Sha256::digest(&w.buf);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDef {
    pub id: TypeHandle,
    pub name: String,
    pub kind: TypeKind,
    /// 泛型形参数量；0 表示具体类型。
    pub generic_params: u16,
    pub fields: Vec<FieldDef>,
    pub interfaces: Vec<TypeHandle>,
    pub layout: TypeLayout,
    pub layout_hash: [u8; 32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MethodFlags(pub u32);

impl MethodFlags {
    pub const STATIC: u32 = 1 << 0;
    pub const VIRTUAL: u32 = 1 << 1;
    /// 允许被热更 WangLib 覆盖（公共 API 边界内）。
    pub const HOT_UPDATABLE: u32 = 1 << 2;
    pub const EXPORTED: u32 = 1 << 3;
    /// Source-checked-only method: carries a named payload enum or another
    /// carrier with no host/native export ABI. Hosts must reject it.
    pub const SOURCE_ONLY: u32 = 1 << 4;
    /// Extern declaration supplied by the embedding host (no WBC body).
    pub const NATIVE: u32 = 1 << 5;

    pub fn contains(self, flag: u32) -> bool {
        self.0 & flag == flag
    }

    pub fn with(self, flag: u32) -> Self {
        MethodFlags(self.0 | flag)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeRef {
    pub unit: u32,
    pub method: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodDef {
    pub handle: MethodHandle,
    pub owner: TypeHandle,
    pub name: String,
    pub params: Vec<TypeRef>,
    pub ret: TypeRef,
    /// WyABI 视角的签名，必须与 `params` / `ret` 的规范翻译一致。
    pub abi: AbiSignature,
    pub flags: MethodFlags,
    /// 有字节码实现时指向代码单元；纯 AOT 方法为 `None`。
    pub code: Option<CodeRef>,
}

impl MethodDef {
    pub fn key(&self, image: ImageId) -> MethodKey {
        MethodKey::new(image, self.owner, &self.name, &self.abi)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    Type,
    Method,
}

/// 热更公共边界：只有这里列出的符号允许被新代 WangLib 覆盖。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportEntry {
    pub name: String,
    pub kind: ExportKind,
    pub handle: u32,
}

/// 镜像声明自己引用的外部方法；装载时按 `MethodKey` 逐项解析，缺一即拒绝装载。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRequirement {
    pub key: MethodKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WangImage {
    pub image_id: ImageId,
    /// 发布序号 / 代际；热更新必须严格递增。
    pub generation: u32,
    pub abi_version: u32,
    /// 生成该镜像的编译器 ABI 标识，用于拒绝不兼容产物。
    pub compiler_abi: u32,
    pub types: Vec<TypeDef>,
    pub methods: Vec<MethodDef>,
    pub exports: Vec<ExportEntry>,
    pub imports: Vec<ImportRequirement>,
}

impl WangImage {
    pub fn new(image_id: ImageId, generation: u32, compiler_abi: u32) -> Self {
        Self {
            image_id,
            generation,
            abi_version: WY_ABI_VERSION,
            compiler_abi,
            types: Vec::new(),
            methods: Vec::new(),
            exports: Vec::new(),
            imports: Vec::new(),
        }
    }

    pub fn type_by_handle(&self, handle: TypeHandle) -> Option<&TypeDef> {
        self.types.iter().find(|t| t.id == handle)
    }

    pub fn method_by_handle(&self, handle: MethodHandle) -> Option<&MethodDef> {
        self.methods.iter().find(|m| m.handle == handle)
    }

    /// 装载前校验：ABI 版本、标识唯一、布局哈希可复算、导出与归属自洽。
    pub fn validate(&self) -> Result<(), ImageError> {
        if self.abi_version != WY_ABI_VERSION {
            return Err(ImageError::AbiVersionMismatch {
                expected: WY_ABI_VERSION,
                found: self.abi_version,
            });
        }
        if self.types.len() > MAX_ITEMS || self.methods.len() > MAX_ITEMS {
            return Err(ImageError::TooMany(self.types.len().max(self.methods.len())));
        }
        let mut seen = HashMap::with_capacity(self.types.len());
        for t in &self.types {
            if seen.insert(t.id, ()).is_some() {
                return Err(ImageError::DuplicateType(t.id.0));
            }
            let mut field_names = std::collections::HashSet::with_capacity(t.fields.len());
            for field in &t.fields {
                if !field_names.insert(field.name.as_str()) {
                    return Err(ImageError::DuplicateField {
                        owner: t.id.0,
                        name: field.name.clone(),
                    });
                }
            }
            let actual = layout_hash(&t.name, t.kind, &t.layout, &t.fields);
            if actual != t.layout_hash {
                return Err(ImageError::LayoutHashMismatch(t.id.0));
            }
            // 字段偏移必须落在对象尺寸内且与声明偏移自洽。
            for f in &t.fields {
                let end = f.offset.checked_add(f.size).ok_or(ImageError::LayoutOverflow)?;
                if end > t.layout.size_bytes {
                    return Err(ImageError::LayoutOverflow);
                }
            }
        }
        for t in &self.types {
            for interface in &t.interfaces {
                if !seen.contains_key(interface) {
                    return Err(ImageError::InterfaceMissing {
                        owner: t.id.0,
                        interface: interface.0,
                    });
                }
            }
        }
        let mut seen_methods = HashMap::with_capacity(self.methods.len());
        for m in &self.methods {
            if seen_methods.insert(m.handle, ()).is_some() {
                return Err(ImageError::DuplicateMethod(m.handle.0));
            }
            if !seen.contains_key(&m.owner) {
                return Err(ImageError::OwnerMissing(m.handle.0));
            }
        }
        let mut export_names = HashMap::with_capacity(self.exports.len());
        for e in &self.exports {
            if export_names.insert(e.name.as_str(), ()).is_some() {
                return Err(ImageError::DuplicateExport(e.name.clone()));
            }
            let exists = match e.kind {
                ExportKind::Type => self.types.iter().any(|t| t.id.0 == e.handle),
                ExportKind::Method => self.methods.iter().any(|m| m.handle.0 == e.handle),
            };
            if !exists {
                return Err(ImageError::ExportMissing(e.handle));
            }
        }
        Ok(())
    }

    /// `wangmeta` 段：magic + 版本 + 镜像负载。镜像负载的哈希由容器层记录。
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.buf.extend_from_slice(WANGMETA_MAGIC);
        w.u32(WANGMETA_VERSION);
        w.u32(self.abi_version);
        w.u32(self.image_id.0);
        w.u32(self.generation);
        w.u32(self.compiler_abi);

        w.u32(self.types.len() as u32);
        for t in &self.types {
            w.u32(t.id.0);
            w.str(&t.name);
            t.kind.encode(&mut w);
            w.u16(t.generic_params);
            w.u32(t.fields.len() as u32);
            for f in &t.fields {
                w.str(&f.name);
                f.ty.encode(&mut w);
                w.u32(f.offset);
                w.u32(f.size);
            }
            w.u32(t.interfaces.len() as u32);
            for i in &t.interfaces {
                w.u32(i.0);
            }
            w.u32(t.layout.size_bytes);
            w.u32(t.layout.align_bytes);
            w.u32(t.layout.ref_offsets.len() as u32);
            for o in &t.layout.ref_offsets {
                w.u32(*o);
            }
            w.buf.extend_from_slice(&t.layout_hash);
        }

        w.u32(self.methods.len() as u32);
        for m in &self.methods {
            w.u32(m.handle.0);
            w.u32(m.owner.0);
            w.str(&m.name);
            w.u32(m.params.len() as u32);
            for p in &m.params {
                p.encode(&mut w);
            }
            m.ret.encode(&mut w);
            w.u32(m.flags.0);
            match m.code {
                None => w.u8(0),
                Some(c) => {
                    w.u8(1);
                    w.u32(c.unit);
                    w.u32(c.method);
                }
            }
            w.u32(m.abi.params.len() as u32);
            for p in &m.abi.params {
                encode_abi_type(*p, &mut w);
            }
            encode_abi_type(m.abi.ret, &mut w);
        }

        w.u32(self.exports.len() as u32);
        for e in &self.exports {
            w.str(&e.name);
            w.u8(match e.kind {
                ExportKind::Type => 0,
                ExportKind::Method => 1,
            });
            w.u32(e.handle);
        }

        w.u32(self.imports.len() as u32);
        for i in &self.imports {
            w.u32(i.key.image.0);
            w.u32(i.key.owner.0);
            w.u64(i.key.name_hash);
            w.u64(i.key.signature_hash);
        }
        w.buf
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ImageError> {
        let mut r = Reader::new(bytes);
        let magic = r.take(8)?;
        if magic != WANGMETA_MAGIC {
            return Err(ImageError::BadMagic);
        }
        let version = r.u32()?;
        if version != WANGMETA_VERSION {
            return Err(ImageError::BadVersion(version));
        }
        let abi_version = r.u32()?;
        let image_id = ImageId(r.u32()?);
        let generation = r.u32()?;
        let compiler_abi = r.u32()?;

        let type_count = bounded(r.u32()?)?;
        let mut types = Vec::with_capacity(type_count.min(256));
        for _ in 0..type_count {
            let id = TypeHandle(r.u32()?);
            let name = r.str()?;
            let kind = TypeKind::decode(&mut r)?;
            let generic_params = r.u16()?;
            let field_count = bounded(r.u32()?)?;
            let mut fields = Vec::with_capacity(field_count.min(256));
            for _ in 0..field_count {
                fields.push(FieldDef {
                    name: r.str()?,
                    ty: TypeRef::decode(&mut r)?,
                    offset: r.u32()?,
                    size: r.u32()?,
                });
            }
            let iface_count = bounded(r.u32()?)?;
            let mut interfaces = Vec::with_capacity(iface_count.min(64));
            for _ in 0..iface_count {
                interfaces.push(TypeHandle(r.u32()?));
            }
            let size_bytes = r.u32()?;
            let align_bytes = r.u32()?;
            let ref_count = bounded(r.u32()?)?;
            let mut ref_offsets = Vec::with_capacity(ref_count.min(256));
            for _ in 0..ref_count {
                ref_offsets.push(r.u32()?);
            }
            let mut layout_hash_bytes = [0u8; 32];
            layout_hash_bytes.copy_from_slice(r.take(32)?);
            types.push(TypeDef {
                id,
                name,
                kind,
                generic_params,
                fields,
                interfaces,
                layout: TypeLayout {
                    size_bytes,
                    align_bytes,
                    ref_offsets,
                },
                layout_hash: layout_hash_bytes,
            });
        }

        let method_count = bounded(r.u32()?)?;
        let mut methods = Vec::with_capacity(method_count.min(256));
        for _ in 0..method_count {
            let handle = MethodHandle(r.u32()?);
            let owner = TypeHandle(r.u32()?);
            let name = r.str()?;
            let param_count = bounded(r.u32()?)?;
            let mut params = Vec::with_capacity(param_count.min(64));
            for _ in 0..param_count {
                params.push(TypeRef::decode(&mut r)?);
            }
            let ret = TypeRef::decode(&mut r)?;
            let flags = MethodFlags(r.u32()?);
            let code = match r.u8()? {
                0 => None,
                1 => Some(CodeRef {
                    unit: r.u32()?,
                    method: r.u32()?,
                }),
                tag => return Err(ImageError::Wire(WireError::BadTag(tag))),
            };
            let abi_param_count = bounded(r.u32()?)?;
            let mut abi_params = Vec::with_capacity(abi_param_count.min(64));
            for _ in 0..abi_param_count {
                abi_params.push(decode_abi_type(&mut r)?);
            }
            let abi_ret = decode_abi_type(&mut r)?;
            methods.push(MethodDef {
                handle,
                owner,
                name,
                params,
                ret,
                abi: AbiSignature::new(abi_params, abi_ret),
                flags,
                code,
            });
        }

        let export_count = bounded(r.u32()?)?;
        let mut exports = Vec::with_capacity(export_count.min(256));
        for _ in 0..export_count {
            let name = r.str()?;
            let kind = match r.u8()? {
                0 => ExportKind::Type,
                1 => ExportKind::Method,
                tag => return Err(ImageError::Wire(WireError::BadTag(tag))),
            };
            exports.push(ExportEntry {
                name,
                kind,
                handle: r.u32()?,
            });
        }

        let import_count = bounded(r.u32()?)?;
        let mut imports = Vec::with_capacity(import_count.min(256));
        for _ in 0..import_count {
            imports.push(ImportRequirement {
                key: MethodKey {
                    image: ImageId(r.u32()?),
                    owner: TypeHandle(r.u32()?),
                    name_hash: r.u64()?,
                    signature_hash: r.u64()?,
                },
            });
        }
        if r.remaining() != 0 {
            return Err(ImageError::Wire(WireError::Truncated));
        }
        let image = Self {
            image_id,
            generation,
            abi_version,
            compiler_abi,
            types,
            methods,
            exports,
            imports,
        };
        image.validate()?;
        Ok(image)
    }
}

fn bounded(n: u32) -> Result<usize, ImageError> {
    let n = n as usize;
    if n > MAX_ITEMS {
        return Err(ImageError::TooMany(n));
    }
    Ok(n)
}

fn encode_abi_type(ty: AbiType, w: &mut Writer) {
    match ty {
        AbiType::Void => w.u8(0),
        AbiType::Scalar(s) => {
            w.u8(1);
            encode_scalar(s, w);
        }
        AbiType::Ref => w.u8(2),
        AbiType::Aggregate { size, align } => {
            w.u8(3);
            w.u32(size);
            w.u32(align);
        }
    }
}

fn decode_abi_type(r: &mut Reader) -> Result<AbiType, ImageError> {
    Ok(match r.u8()? {
        0 => AbiType::Void,
        1 => AbiType::Scalar(decode_scalar(r)?),
        2 => AbiType::Ref,
        3 => AbiType::Aggregate {
            size: r.u32()?,
            align: r.u32()?,
        },
        tag => return Err(ImageError::Wire(WireError::BadTag(tag))),
    })
}

/// 泛型实例化键：定义 + 实参闭合。引用类型实参可共享代码；值类型实参按布局特化。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TypeInstKey {
    pub def: TypeHandle,
    pub args: Vec<TypeHandle>,
}

/// 全局泛型实例化表。同一 `(def, args)` 永远得到同一个 `TypeHandle`，
/// AOT 打包期预实例化与运行期按需实例化共用这一张表。
#[derive(Default)]
pub struct InstantiationTable {
    map: HashMap<TypeInstKey, TypeHandle>,
    next: u32,
}

impl InstantiationTable {
    /// `first_dynamic` 是第一个可分配给运行期实例的全局类型表下标。
    pub fn new(first_dynamic: u32) -> Self {
        Self {
            map: HashMap::new(),
            next: first_dynamic,
        }
    }

    pub fn get(&self, key: &TypeInstKey) -> Option<TypeHandle> {
        self.map.get(key).copied()
    }

    /// 取或创建。`create` 只能在该句柄上注册新布局，不得重入调用本表写方法。
    pub fn get_or_insert(&mut self, key: TypeInstKey, create: impl FnOnce(TypeHandle)) -> TypeHandle {
        if let Some(h) = self.map.get(&key) {
            return *h;
        }
        let handle = TypeHandle(self.next);
        self.next += 1;
        create(handle);
        self.map.insert(key, handle);
        handle
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hybrid::abi::{AbiType, MethodKey};

    fn sample_image() -> WangImage {
        let mut img = WangImage::new(ImageId(1), 1, 7);
        let fields = vec![
            FieldDef {
                name: "id".into(),
                ty: TypeRef::U64,
                offset: 0,
                size: 8,
            },
            FieldDef {
                name: "name".into(),
                ty: TypeRef::Ref(TypeHandle(10)),
                offset: 8,
                size: 8,
            },
        ];
        let layout = compute_struct_layout(&[
            FieldLayoutInput { size: 8, align: 8, is_ref: false },
            FieldLayoutInput { size: 8, align: 8, is_ref: true },
        ])
        .unwrap();
        let hash = layout_hash("Hero", TypeKind::Class, &layout, &fields);
        img.types.push(TypeDef {
            id: TypeHandle(1),
            name: "Hero".into(),
            kind: TypeKind::Class,
            generic_params: 0,
            fields,
            interfaces: vec![],
            layout,
            layout_hash: hash,
        });
        let abi = AbiSignature::new(vec![AbiType::Scalar(AbiScalar::I64)], AbiType::Scalar(AbiScalar::I64));
        img.methods.push(MethodDef {
            handle: MethodHandle(0),
            owner: TypeHandle(1),
            name: "Level".into(),
            params: vec![TypeRef::I64],
            ret: TypeRef::I64,
            abi,
            flags: MethodFlags(MethodFlags::EXPORTED).with(MethodFlags::HOT_UPDATABLE),
            code: Some(CodeRef { unit: 0, method: 0 }),
        });
        img.exports.push(ExportEntry {
            name: "Hero.Level".into(),
            kind: ExportKind::Method,
            handle: 0,
        });
        img.imports.push(ImportRequirement {
            key: MethodKey::new(ImageId(0), TypeHandle(0), "Log", &AbiSignature::new(vec![AbiType::Ref], AbiType::Void)),
        });
        img.validate().unwrap();
        img
    }

    #[test]
    fn image_roundtrip_and_deterministic() {
        let img = sample_image();
        let a = img.encode();
        let b = img.encode();
        assert_eq!(a, b);
        let back = WangImage::decode(&a).unwrap();
        assert_eq!(img, back);
    }

    #[test]
    fn layout_hash_changes_when_field_layout_changes() {
        let mut img = sample_image();
        let original = img.types[0].layout_hash;
        // 改字段名
        img.types[0].fields[0].name = "uid".into();
        assert_ne!(layout_hash(&img.types[0].name, img.types[0].kind, &img.types[0].layout, &img.types[0].fields), original);
        // 改偏移
        let mut fields = sample_image().types[0].fields.clone();
        fields[1].offset = 16;
        assert_ne!(layout_hash("Hero", TypeKind::Class, &sample_image().types[0].layout, &fields), original);
    }

    #[test]
    fn tampered_layout_hash_is_rejected() {
        let mut img = sample_image();
        img.types[0].layout_hash[0] ^= 0xFF;
        assert!(matches!(img.validate(), Err(ImageError::LayoutHashMismatch(1))));
        // 编码后再解码同样被拒。
        let mut bytes = img.encode();
        let last = bytes.len();
        bytes[last - 1] ^= 0; // no-op to keep length; decode validates too
        assert!(WangImage::decode(&bytes).is_err());
    }

    #[test]
    fn duplicate_exports_and_missing_interfaces_are_rejected() {
        let mut duplicate = sample_image();
        duplicate.exports.push(duplicate.exports[0].clone());
        assert_eq!(
            duplicate.validate(),
            Err(ImageError::DuplicateExport("Hero.Level".into()))
        );
        let mut missing = sample_image();
        missing.types[0].interfaces.push(TypeHandle(99));
        assert_eq!(
            missing.validate(),
            Err(ImageError::InterfaceMissing { owner: 1, interface: 99 })
        );
        let mut duplicate_field = sample_image();
        duplicate_field.types[0].fields[1].name = duplicate_field.types[0].fields[0].name.clone();
        assert_eq!(
            duplicate_field.validate(),
            Err(ImageError::DuplicateField { owner: 1, name: "id".into() })
        );
    }

    #[test]
    fn wrong_abi_version_rejected() {
        let mut img = sample_image();
        img.abi_version = 99;
        assert_eq!(
            img.validate(),
            Err(ImageError::AbiVersionMismatch { expected: WY_ABI_VERSION, found: 99 })
        );
    }

    #[test]
    fn struct_layout_packs_with_natural_alignment() {
        let layout = compute_struct_layout(&[
            FieldLayoutInput { size: 1, align: 1, is_ref: false },
            FieldLayoutInput { size: 8, align: 8, is_ref: true },
            FieldLayoutInput { size: 4, align: 4, is_ref: false },
        ])
        .unwrap();
        assert_eq!(layout.ref_offsets, vec![8]);
        assert_eq!(layout.size_bytes, 24);
        assert_eq!(layout.align_bytes, 8);
        assert_eq!(compute_struct_layout(&[]).unwrap().size_bytes, 0);
        assert_eq!(
            compute_struct_layout(&[FieldLayoutInput { size: 1, align: 0, is_ref: false }]),
            Err(ImageError::InvalidAlignment(0))
        );
    }

    #[test]
    fn instantiation_table_is_deduplicated() {
        let mut table = InstantiationTable::new(100);
        let key = TypeInstKey { def: TypeHandle(1), args: vec![TypeHandle(2)] };
        let mut created = 0;
        let h1 = table.get_or_insert(key.clone(), |_| created += 1);
        let h2 = table.get_or_insert(key.clone(), |_| created += 1);
        assert_eq!(h1, h2);
        assert_eq!(h1, TypeHandle(100));
        assert_eq!(created, 1);
        assert_eq!(table.len(), 1);
        let key2 = TypeInstKey { def: TypeHandle(1), args: vec![TypeHandle(3)] };
        assert_eq!(table.get_or_insert(key2, |_| created += 1), TypeHandle(101));
        assert_eq!(table.get(&key), Some(h1));
    }
}