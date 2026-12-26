//! Private, checked register programs; none of these instructions are a wire ABI.
mod lower;
mod verify;

pub(crate) use lower::compile_global_inits;

use crate::ast::{BinOp, UnOp};
use crate::checker::{CheckedProject, FnDef};
use crate::ir::{Body, Integer};
use crate::layout::ValueFieldKind;
use crate::types::{FloatTy, InlineSum, InlineVariant, IntTy};
use crate::{Span, Type, Value};

const MAX_REGISTERS: usize = 256;
const MAX_OPS: usize = 4096;
const MAX_ARGS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc(hidden)]
pub enum Kind {
    /// Source width and signedness, independent of the VM word's storage width.
    Integer(Integer),
    /// Binary64 scalar. Binary32 is explicitly widened/lowered through casts;
    /// it has no register kind in this first WBC scalar contract.
    Float(FloatTy),
    Bool,
    /// UTF-8 字符串引用；跨 WBC 边界以宿主驻留句柄承载。
    Str,
    /// 其他宿主引用（集合 / 字节串等）；WBC 中统一为 Ref 寄存器。
    Ref,
    /// Closed named value enum. The register carries its canonical tag/payload
    /// word; the source checker proves the nominal declaration identity.
    PayloadEnum,
    /// Checked inline Option/Result carrier; WBC carries it as a host handle.
    InlineSum,
    /// No value; only valid as a void call/builtin result or method result.
    Void,
}

impl Kind {
    const SIGNED64: Self = Self::Integer(Integer::Signed(IntTy::I64));

    pub(crate) fn of(ty: &Type) -> Option<Self> {
        match ty {
            Type::Int(width) => Some(Self::Integer(Integer::Signed(*width))),
            Type::LitInt(_) => Some(Self::SIGNED64),
            Type::LitFloat(_) => Some(Self::Float(FloatTy::F64)),
            Type::UInt(width) => Some(Self::Integer(Integer::Unsigned(*width))),
            Type::Float(FloatTy::F32) => Some(Self::Float(FloatTy::F32)),
            Type::Float(FloatTy::F64) => Some(Self::Float(FloatTy::F64)),
            Type::Bool => Some(Self::Bool),
            Type::Enum(_) => Some(Self::Integer(Integer::Signed(IntTy::I64))),
            Type::PayloadEnum(_) => Some(Self::PayloadEnum),
            Type::InlineSum(_) | Type::RcOption(_) => Some(Self::InlineSum),
            Type::Str => Some(Self::Str),
            Type::Any | Type::Fn(_, _) => Some(Self::Ref),
            Type::Rc(_) | Type::Arc(_) | Type::Weak(_) => Some(Self::Ref),
            Type::Arena | Type::ArenaRef(_) => Some(Self::Ref),
            Type::Struct(_) => Some(Self::Ref),
            Type::Bytes
            | Type::MemView
            | Type::Int32x4
            | Type::Float32x4
            | Type::Array(_)
            | Type::List(_)
            | Type::ReadOnlyList(_)
            | Type::Map(_, _)
            | Type::ReadOnlyMap(_, _)
            | Type::Set(_)
            | Type::ReadOnlySet(_)
            | Type::Queue(_)
            | Type::Json
            | Type::Task
            | Type::TaskResult(_)
            | Type::Cancellation
            | Type::Channel(_) => Some(Self::Ref),
            Type::Void => Some(Self::Void),
            _ => None,
        }
    }

    pub fn ty(self) -> Type {
        match self {
            Self::Integer(width) => width.ty(),
            Self::Float(width) => Type::Float(width),
            Self::Bool => Type::Bool,
            Self::Str => Type::Str,
            Self::Ref => Type::Any,
            Self::PayloadEnum => Type::Any,
            Self::InlineSum => Type::Any,
            Self::Void => Type::Void,
        }
    }

    fn integer(self) -> Option<Integer> {
        match self {
            Self::Integer(width) => Some(width),
            Self::Float(_)
            | Self::Bool
            | Self::Str
            | Self::Ref
            | Self::PayloadEnum
            | Self::InlineSum
            | Self::Void => None,
        }
    }

    pub(crate) fn canonical(self, bits: i64) -> bool {
        match self {
            Self::Integer(width) => width.wrap(bits) == bits,
            // The register carries the exact IEEE-754 bit pattern, including
            // signed zero and NaN payloads. There is no integer-style range.
            Self::Float(_) => true,
            Self::Bool => matches!(bits, 0 | 1),
            Self::Str | Self::Ref | Self::PayloadEnum | Self::InlineSum | Self::Void => false,
        }
    }

    pub(crate) fn bits(self, value: &Value) -> Option<i64> {
        let bits = match (self, value) {
            (Self::Integer(Integer::Signed(_)), Value::Int(n)) => *n,
            (Self::Integer(Integer::Unsigned(_)), Value::UInt(n)) => *n as i64,
            (Self::Float(FloatTy::F32), Value::Float(n)) => i64::from((*n as f32).to_bits()),
            (Self::Float(FloatTy::F64), Value::Float(n)) => n.to_bits() as i64,
            (Self::Bool, Value::Bool(p)) => i64::from(*p),
            _ => return None,
        };
        self.canonical(bits).then_some(bits)
    }

    pub(crate) fn value(self, bits: i64) -> Option<Value> {
        if matches!(self, Self::Str | Self::PayloadEnum | Self::InlineSum) {
            return None;
        }
        self.canonical(bits).then(|| match self {
            Self::Integer(Integer::Signed(_)) => Value::Int(bits),
            Self::Integer(Integer::Unsigned(_)) => Value::UInt(bits as u64),
            Self::Float(FloatTy::F32) => Value::Float(f64::from(f32::from_bits(bits as u32))),
            Self::Float(FloatTy::F64) => Value::Float(f64::from_bits(bits as u64)),
            Self::Bool => Value::Bool(bits != 0),
            Self::Str | Self::Ref | Self::PayloadEnum | Self::InlineSum | Self::Void => unreachable!(),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc(hidden)]
pub struct Reg(u8);

impl Reg {
    pub fn index(self) -> usize {
        usize::from(self.0)
    }
}

#[derive(Debug)]
#[doc(hidden)]
pub enum Op {
    Statement(Span),
    EndStatement,
    Const(Reg, i64),
    /// 字符串字面量（仅纯文本段；插值由各自 lowering 处理或拒绝）。
    StrConst(Reg, Box<str>),
    /// 字节串字面量（`b"..."`）。
    BytesConst(Reg, Box<[u8]>),
    /// 分配一个类实例（按镜像类型句柄创建）。
    NewObj {
        dst: Reg,
        key: Box<str>,
        span: Span,
    },
    /// 生成模块级函数值（引用类型；WBC 中编码为方法句柄）。
    FnRef {
        dst: Reg,
        module: usize,
        name: Box<str>,
        span: Span,
    },
    /// 启动 Task：`func` 是函数值寄存器，`args` 是工作参数。
    TaskLaunch {
        dst: Reg,
        func: Reg,
        args: Box<[Reg]>,
        token: Option<Reg>,
        span: Span,
    },
    /// 读取模块级全局变量。
    GlobalGet {
        dst: Reg,
        module: usize,
        name: Box<str>,
        span: Span,
    },
    /// 写入模块级全局变量。
    GlobalSet {
        module: usize,
        name: Box<str>,
        input: Reg,
        span: Span,
    },
    /// Pack a named payload enum's canonical tag/payload word.
    PayloadPack {
        dst: Reg,
        input: Option<Reg>,
        tag_word: i64,
        mask: i64,
        span: Span,
    },
    /// Test a named payload enum word against one declared case tag.
    PayloadTest {
        dst: Reg,
        input: Reg,
        tag_word: i64,
        mask: i64,
        span: Span,
    },
    /// Extract a declared payload lane from a matched named payload enum word.
    PayloadExtract {
        dst: Reg,
        input: Reg,
        mask: i64,
        span: Span,
    },
    /// Construct a checked inline Option/Result value.
    InlineSumPack {
        dst: Reg,
        variant: InlineVariant,
        layout: InlineSum,
        input: Option<Reg>,
        span: Span,
    },
    /// Test whether an inline sum carries the requested variant.
    InlineSumVariant {
        dst: Reg,
        input: Reg,
        variant: InlineVariant,
        layout: InlineSum,
        span: Span,
    },
    /// Extract the payload of a matched inline sum variant.
    InlineSumPayload {
        dst: Reg,
        input: Reg,
        variant: InlineVariant,
        layout: InlineSum,
        span: Span,
    },
    /// Structural equality of two checked inline sums of the same layout.
    InlineSumEquals {
        dst: Reg,
        left: Reg,
        right: Reg,
        layout: InlineSum,
        span: Span,
    },
    /// Fixed-width integer shift with a checked compile-time count.
    IntegerShift {
        dst: Reg,
        input: Reg,
        operation: crate::ir::IntegerShiftOp,
        integer: Integer,
        count: u8,
        span: Span,
    },
    /// Widen a checked binary32 carrier to binary64 without changing value bits.
    FloatWiden {
        dst: Reg,
        input: Reg,
    },
    /// Write one inline fixed-array element of a value record.
    RecordSetLane {
        base: Reg,
        owner: Box<str>,
        field: Box<str>,
        lane: u8,
        kind: ValueFieldKind,
        input: Reg,
        span: Span,
    },
    /// Read one inline fixed-array element of a value record.
    RecordGetLane {
        dst: Reg,
        base: Reg,
        owner: Box<str>,
        field: Box<str>,
        lane: u8,
        kind: ValueFieldKind,
        span: Span,
    },
    /// Read a checked runtime inline fixed-array element of a value record.
    RecordGetLaneDynamic {
        dst: Reg,
        base: Reg,
        index: Reg,
        owner: Box<str>,
        field: Box<str>,
        kind: ValueFieldKind,
        span: Span,
    },
    /// 读取类字段。
    GetField {
        dst: Reg,
        base: Reg,
        owner: Box<str>,
        field: Box<str>,
        span: Span,
    },
    /// 写入类字段。
    SetField {
        base: Reg,
        owner: Box<str>,
        field: Box<str>,
        input: Reg,
        span: Span,
    },
    /// 直接调用类方法；`args[0]` 是 receiver。
    CallMethod {
        dst: Reg,
        key: Box<str>,
        args: Box<[Reg]>,
        span: Span,
    },
    /// 接口方法动态分发；`args[0]` 是 receiver。
    CallInterface {
        dst: Reg,
        key: Box<str>,
        args: Box<[Reg]>,
        span: Span,
    },
    /// 宿主内置调用（字符串/集合等）；`args[0]` 为 receiver。
    Builtin {
        dst: Reg,
        builtin: u32,
        args: Box<[Reg]>,
        span: Span,
    },
    Copy(Reg, Reg),
    /// Explicit integer cast. Both widths and signedness come from the verified
    /// register kinds, not from the containing expression's expected type.
    CastInteger {
        dst: Reg,
        input: Reg,
    },
    Unary {
        dst: Reg,
        operator: UnOp,
        input: Reg,
    },
    Binary {
        dst: Reg,
        operator: BinOp,
        left: Reg,
        right: Reg,
        width: Option<Integer>,
        span: Span,
    },
    If {
        input: Reg,
        equals: bool,
        target: usize,
    },
    Jump(usize),
    RangeStart {
        cursor: Reg,
        limit: Reg,
        start: Reg,
        end: Reg,
    },
    RangeCheck {
        cursor: Reg,
        limit: Reg,
        exit: usize,
        span: Span,
    },
    WhileHead {
        check: usize,
        exit: usize,
        span: Span,
    },
    WhileCheck {
        header: usize,
        input: Reg,
    },
    LoopNext {
        header: usize,
    },
    Call {
        dst: Reg,
        module: usize,
        name: Box<str>,
        args: Box<[Reg]>,
        /// The exact checked caller and direct source-file spelling at this
        /// call site. Other calls keep their existing execution boundaries.
        source_file: Option<(usize, Box<str>)>,
        span: Span,
    },
    Return(Reg),
    ReturnVoid,
}

#[derive(Debug)]
pub(crate) struct Program {
    pub(crate) params: usize,
    pub(crate) kinds: Box<[Kind]>,
    pub(crate) ops: Box<[Op]>,
    pub(crate) result: Kind,
    pub(crate) direct_leaf: bool,
    /// WBC lowering accepts annotated callees as metadata; ordinary graphs reject them.
    pub(crate) wbc_annotations: bool,
}

/// Borrow of the verified cache, with no constructor for downstream code.
#[doc(hidden)]
pub struct ScalarRegisterGraph<'a>(&'a Program);

impl<'a> ScalarRegisterGraph<'a> {
    pub(crate) fn new(program: &'a Program) -> Self {
        Self(program)
    }

    pub fn parameter_count(&self) -> usize {
        self.0.params
    }

    pub fn register_kinds(&self) -> &[Kind] {
        &self.0.kinds
    }

    pub fn instructions(&self) -> &[Op] {
        &self.0.ops
    }

    pub fn result(&self) -> Kind {
        self.0.result
    }
}

impl ScalarRegisterGraph<'_> {
    /// Consume only the per-call proof recorded while lowering this exact
    /// graph. Merely importing the same module elsewhere in the caller is
    /// not evidence about this call site.
    pub fn proves_direct_source_file_call(
        &self,
        project: &CheckedProject,
        caller: usize,
        pc: usize,
    ) -> bool {
        let Some(Op::Call {
            module,
            name,
            source_file: Some((owner, alias)),
            ..
        }) = self.0.ops.get(pc)
        else {
            return false;
        };
        *owner == caller && source_file_call_matches(project, caller, *module, alias, name)
    }
}

fn source_file_call_matches(
    project: &CheckedProject,
    caller: usize,
    module: usize,
    alias: &str,
    name: &str,
) -> bool {
    let (Some(source), Some(target)) = (project.modules.get(caller), project.modules.get(module))
    else {
        return false;
    };
    caller != module
        && source.id == caller
        && target.id == module
        && !source.is_dep
        && !target.is_dep
        && !source.ambiguous_link_target
        && !target.ambiguous_link_target
        && source.package_root == target.package_root
        && source.source_file_aliases.contains(alias)
        && source.aliases.get(alias) == Some(&module)
        && !source.package_imports.iter().any(|(_, id)| *id == module)
        && project
            .functions
            .get(&format!("m{module}::{name}"))
            .is_some_and(|f| {
                f.is_pub && f.module == module && f.name == name && signature(f).is_some()
            })
}

/// 类方法键 `m{module}::{Class}::{method}` → 归属类型键 `m{module}::{Class}`。
pub(crate) fn method_owner_key(f: &FnDef) -> Option<String> {
    let rest = f.key.strip_prefix(&format!("m{}::", f.module))?;
    let (owner, method) = rest.rsplit_once("::")?;
    if method.is_empty() || owner.is_empty() {
        return None;
    }
    if f.name != format!("{}.{}", owner, method) {
        return None;
    }
    Some(format!("m{}::{}", f.module, owner))
}

pub(crate) fn is_class_method(f: &FnDef) -> bool {
    method_owner_key(f).is_some()
}

fn is_scalar_annotation(name: &str) -> bool {
    // Reflection/effect annotations are metadata only for the ordinary scalar
    // graph; determinism replay and generic specialization keep their dedicated
    // paths and must not publish into ordinary dispatch.
    !matches!(name, "Deterministic" | "Specialize")
}

fn signature(f: &FnDef) -> Option<(Vec<Kind>, Kind)> {
    signature_with_annotations(f, false)
}

pub(super) fn signature_with_annotations(
    f: &FnDef,
    allow_annotations: bool,
) -> Option<(Vec<Kind>, Kind)> {
    if !allow_annotations
        && f.annotations.iter().any(|annotation| !is_scalar_annotation(&annotation.name))
    {
        return None;
    }
    scalar_signature(f)
}

fn entry_signature(f: &FnDef) -> Option<(Vec<Kind>, Kind)> {
    if f.annotations.iter().any(|annotation| !is_scalar_annotation(&annotation.name)) {
        return None;
    }
    scalar_signature_allow_main(f)
}

/// WBC compilation accepts any checked annotation as metadata; the ordinary
/// scalar graph query keeps its annotation refusal contract above.
fn wbc_signature(f: &FnDef) -> Option<(Vec<Kind>, Kind)> {
    if f.name == "main" {
        return None;
    }
    scalar_signature_allow_main(f)
}

fn scalar_signature(f: &FnDef) -> Option<(Vec<Kind>, Kind)> {
    if f.name == "main" {
        return None;
    }
    scalar_signature_allow_main(f)
}

fn scalar_signature_allow_main(f: &FnDef) -> Option<(Vec<Kind>, Kind)> {
    let top_level = f.key == format!("m{}::{}", f.module, f.name);
    let method = is_class_method(f);
    if (!f.is_extern && f.body.is_none())
        || !f.type_params.is_empty()
        || !f.take_params.is_empty()
        || (!f.mutable_params.is_empty()
            && !f.mutable_params.iter().all(|&i| {
                matches!(f.params.get(i), Some((_, Type::MemView)))
            }))
        || f.params.len() + usize::from(method) > MAX_ARGS
        || (!top_level && !method)
    {
        return None;
    }
    let mut params = Vec::with_capacity(f.params.len() + usize::from(method));
    if method {
        params.push(Kind::Ref);
    }
    for (_, ty) in &f.params {
        params.push(Kind::of(ty)?);
    }
    Some((params, Kind::of(&f.ret)?))
}

pub(crate) fn compile(project: &CheckedProject, f: &FnDef, body: &Body) -> Option<Program> {
    compile_with_signature(project, f, body, signature(f)?, false)
}

/// Compile the executable entry (`main`), which ordinary library compilation excludes.
pub(crate) fn compile_entry(project: &CheckedProject, f: &FnDef, body: &Body) -> Option<Program> {
    compile_with_signature(project, f, body, entry_signature(f)?, false)
}

/// Compile a scalar function for WBC lowering, ignoring annotation metadata.
pub(crate) fn compile_wbc(project: &CheckedProject, f: &FnDef, body: &Body) -> Option<Program> {
    compile_with_signature(project, f, body, wbc_signature(f)?, true)
}

/// Entry WBC compilation for `main`.
pub(crate) fn compile_wbc_entry(project: &CheckedProject, f: &FnDef, body: &Body) -> Option<Program> {
    compile_with_signature(project, f, body, scalar_signature_allow_main(f)?, true)
}

/// Deliberately not cached in the ordinary register slot: annotation support
/// here never changes ordinary dispatch or the native graph query.
pub(crate) fn compile_scalar_replay(
    project: &CheckedProject,
    f: &FnDef,
    body: &Body,
) -> Option<Program> {
    let [annotation] = f.annotations.as_slice() else {
        return None;
    };
    if annotation.name != "Deterministic" || !annotation.args.is_empty() {
        return None;
    }
    let (params, result) = scalar_signature(f)?;
    let i32_kind = Kind::Integer(Integer::Signed(IntTy::I32));
    if params.as_slice() != [i32_kind; 3] || result != i32_kind {
        return None;
    }
    compile_with_signature(project, f, body, (params, result), false)
}

fn compile_with_signature(
    project: &CheckedProject,
    f: &FnDef,
    body: &Body,
    (params, result): (Vec<Kind>, Kind),
    wbc_annotations: bool,
) -> Option<Program> {
    let mut program = lower::compile(project, f, body, params, result, wbc_annotations)?;
    if !program.verify(project) {
        return None;
    }
    // Cache only a local property of verified code. Resolving bodies here
    // would re-enter the OnceLock for a self or mutually recursive call.
    // Direct register leaves contain only the word-frame executor's
    // numeric/control-flow subset (no calls, casts, globals or host ops).
    program.direct_leaf = program.ops.iter().all(|op| {
        matches!(
            op,
            Op::Statement(_)
                | Op::EndStatement
                | Op::Const(..)
                | Op::Copy(..)
                | Op::Unary { .. }
                | Op::Binary { .. }
                | Op::If { .. }
                | Op::Jump(_)
                | Op::RangeStart { .. }
                | Op::RangeCheck { .. }
                | Op::WhileHead { .. }
                | Op::WhileCheck { .. }
                | Op::LoopNext { .. }
                | Op::Return(_)
        )
    });
    Some(program)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::build_sources;

    #[test]
    fn payload_ops_verify_declared_lane_and_reject_forged_shapes() {
        let project =
            build_sources("main.wang", &[("main.wang".into(), "fn main() {}".into())]).unwrap();
        let make = || Program {
            direct_leaf: false,
            wbc_annotations: false,
            params: 0,
            kinds: Box::new([
                Kind::PayloadEnum,
                Kind::Bool,
                Kind::Integer(Integer::Signed(IntTy::I32)),
                Kind::PayloadEnum,
            ]),
            ops: Box::new([
                Op::Const(Reg(1), 1),
                Op::PayloadPack {
                    dst: Reg(0),
                    input: None,
                    tag_word: (1i64) << 32,
                    mask: -1,
                    span: Span::default(),
                },
                Op::PayloadTest {
                    dst: Reg(1),
                    input: Reg(0),
                    tag_word: (1i64) << 32,
                    mask: -1,
                    span: Span::default(),
                },
                Op::PayloadExtract {
                    dst: Reg(2),
                    input: Reg(0),
                    mask: 0xffff_ffff,
                    span: Span::default(),
                },
                Op::Copy(Reg(3), Reg(0)),
                Op::Return(Reg(3)),
            ]),
            result: Kind::PayloadEnum,
        };
        assert!(make().verify(&project));
        let mut bad_tag = make();
        if let Op::PayloadPack { tag_word, .. } = &mut bad_tag.ops[1] {
            *tag_word = 0;
        }
        assert!(!bad_tag.verify(&project));
        let mut bad_lane = make();
        bad_lane.kinds[1] = Kind::Integer(Integer::Signed(IntTy::I32));
        assert!(!bad_lane.verify(&project));
        let mut bad_extract = make();
        bad_extract.kinds[2] = Kind::Bool;
        assert!(!bad_extract.verify(&project));
        let mut bad_dst = make();
        bad_dst.kinds[3] = Kind::Integer(Integer::Signed(IntTy::I64));
        bad_dst.result = Kind::Integer(Integer::Signed(IntTy::I64));
        assert!(!bad_dst.verify(&project));
    }

    #[test]
    fn wbc_annotation_graph_does_not_publish_into_ordinary_cache() {
        let source = "@Deterministic fn step(x:int32)->int32 { return x + 1; } fn main() {}";
        let project =
            build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
        let step = &project.functions["m0::step"];
        assert!(crate::ir::checked_scalar_register_graph(&project, step).is_none());
        assert!(crate::ir::checked_scalar_register_graph_wbc(&project, step).is_some());
        assert!(crate::ir::checked_scalar_register_graph(&project, step).is_none());
    }

    #[test]
    fn native_scalar_cfg_view_requires_this_checked_body_instance() {
        let source = "fn scalar(a: int) -> int { return a; } fn main() {}";
        let inputs = [("main.wang".into(), source.into())];
        let first = build_sources("main.wang", &inputs).unwrap();
        let next = build_sources("main.wang", &inputs).unwrap();
        let f = &first.functions["m0::scalar"];
        let current = crate::ir::checked_scalar_register_graph(&first, &f.clone()).unwrap();
        let cached = crate::ir::register_program(&first, f).unwrap();
        assert!(std::ptr::eq(current.instructions(), cached.ops.as_ref()));
        assert!(crate::ir::checked_scalar_register_graph(&next, f).is_none());
        assert!(
            crate::ir::checked_scalar_register_graph(&first, &next.functions["m0::scalar"])
                .is_none()
        );
        assert!(
            crate::ir::checked_scalar_register_graph(&next, &next.functions["m0::scalar"])
                .is_some()
        );
    }

    #[test]
    fn verifier_rejects_bad_registers_branches_and_incomplete_returns() {
        let project =
            build_sources("main.wang", &[("main.wang".into(), "fn main() {}".into())]).unwrap();
        let program = |ops, kinds: Vec<Kind>| Program {
            direct_leaf: false,
            wbc_annotations: false,
            params: 0,
            kinds: kinds.into_boxed_slice(),
            ops,
            result: Kind::SIGNED64,
        };
        let word = Kind::SIGNED64;
        let bool_kind = Kind::Bool;
        assert!(program(
            Box::new([Op::Const(Reg(0), 4), Op::Return(Reg(0))]),
            vec![word]
        )
        .verify(&project));
        assert!(!program(Box::new([Op::Return(Reg(0))]), vec![word]).verify(&project));
        assert!(!program(
            Box::new([Op::Copy(Reg(1), Reg(0)), Op::Return(Reg(1))]),
            vec![word, word]
        )
        .verify(&project));
        assert!(
            !program(Box::new([Op::Const(Reg(0), 1), Op::Jump(0)]), vec![word]).verify(&project)
        );
        assert!(
            !program(Box::new([Op::Const(Reg(0), 1), Op::Jump(2)]), vec![word]).verify(&project)
        );
        assert!(!program(Box::new([Op::Const(Reg(0), 1)]), vec![word]).verify(&project));
        assert!(!program(
            Box::new([
                Op::Const(Reg(0), 1),
                Op::If {
                    input: Reg(0),
                    equals: true,
                    target: 3
                },
                Op::Const(Reg(1), 8),
                Op::Return(Reg(1)),
            ]),
            vec![bool_kind, word]
        )
        .verify(&project));
        assert!(!program(
            Box::new([Op::Const(Reg(0), 2), Op::Return(Reg(0))]),
            vec![bool_kind]
        )
        .verify(&project));
    }
    #[test]
    fn match_join_rejects_a_missing_write_from_every_individual_arm() {
        let source = r#"
            fn choose(action: int, allowed: bool) -> int {
                return match (action) {
                    1 if (allowed) => 8,
                    1 => 20,
                    _ => 34,
                };
            }
            fn main() {}
        "#;
        let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
        let function = &project.functions["m0::choose"];
        let body = crate::ir::executable_body(&project, function)
            .unwrap()
            .unwrap();
        let make = || {
            let (params, result) = signature(function).unwrap();
            lower::compile(&project, function, body, params, result, false).unwrap()
        };
        let valid = make();
        assert!(valid.verify(&project));
        let Some(Op::Return(join)) = valid.ops.last() else {
            panic!("the checked match result must be returned");
        };
        let writes: Vec<_> = valid
            .ops
            .iter()
            .enumerate()
            .filter_map(|(pc, op)| match op {
                Op::Copy(dst, src) if dst == join => Some((pc, *src)),
                _ => None,
            })
            .collect();
        assert_eq!(writes.len(), 3);
        for (pc, initialized) in writes {
            let mut bad = make();
            // Keep the CFG and kinds valid; only remove definite assignment on
            // this predecessor. Includes the final unconditional wildcard.
            bad.ops[pc] = Op::Copy(initialized, initialized);
            assert!(!bad.verify(&project));
        }
    }

    #[test]
    fn range_verification_rejects_unguarded_edges_and_missing_incoming_writes() {
        let project =
            build_sources("main.wang", &[("main.wang".into(), "fn main() {}".into())]).unwrap();
        let make = || {
            let mut kinds = vec![Kind::SIGNED64; 7];
            kinds[0] = Kind::Bool;
            Program {
                direct_leaf: false,
                wbc_annotations: false,
                params: 1,
                kinds: kinds.into_boxed_slice(),
                ops: Box::new([
                    Op::Const(Reg(1), 0),
                    Op::Const(Reg(2), 3),
                    Op::RangeStart {
                        cursor: Reg(3),
                        limit: Reg(4),
                        start: Reg(1),
                        end: Reg(2),
                    },
                    Op::RangeCheck {
                        cursor: Reg(3),
                        limit: Reg(4),
                        exit: 8,
                        span: Span::default(),
                    },
                    Op::If {
                        input: Reg(0),
                        equals: true,
                        target: 7,
                    },
                    Op::Const(Reg(5), 21),
                    Op::Copy(Reg(6), Reg(5)),
                    Op::LoopNext { header: 3 },
                    Op::Return(Reg(1)),
                ]),
                result: Kind::SIGNED64,
            }
        };
        assert!(make().verify(&project));

        let mut missing_entry = make();
        // The zero-iteration edge reaches the return without this write.
        missing_entry.ops[8] = Op::Return(Reg(5));
        assert!(!missing_entry.verify(&project));

        let mut missing_join = make();
        // Enter the copy without the write in the other arm.
        missing_join.ops[4] = Op::If {
            input: Reg(0),
            equals: true,
            target: 6,
        };
        assert!(!missing_join.verify(&project));

        let mut bypass = make();
        bypass.ops[1] = Op::If {
            input: Reg(0),
            equals: true,
            target: 7,
        };
        assert!(!bypass.verify(&project));

        let mut wrong_step = make();
        wrong_step.ops[7] = Op::LoopNext { header: 4 };
        assert!(!wrong_step.verify(&project));

        let mut reset = make();
        reset.ops[5] = Op::Const(Reg(3), 0);
        reset.ops[6] = Op::Copy(Reg(6), Reg(3));
        assert!(!reset.verify(&project));
    }
    #[test]
    fn while_proof_rejects_stale_results_and_bypassed_or_mismatched_guards() {
        let project =
            build_sources("main.wang", &[("main.wang".into(), "fn main() {}".into())]).unwrap();
        let make = || Program {
            direct_leaf: false,
            wbc_annotations: false,
            params: 2,
            kinds: Box::new([Kind::SIGNED64, Kind::Bool, Kind::Bool]),
            result: Kind::SIGNED64,
            ops: Box::new([
                Op::Const(Reg(2), 0),
                Op::WhileHead {
                    check: 4,
                    exit: 7,
                    span: Span::default(),
                },
                Op::If {
                    input: Reg(1),
                    equals: true,
                    target: 3,
                },
                Op::Copy(Reg(2), Reg(1)),
                Op::WhileCheck {
                    header: 1,
                    input: Reg(2),
                },
                Op::Copy(Reg(0), Reg(0)),
                Op::LoopNext { header: 1 },
                Op::Return(Reg(0)),
            ]),
        };
        assert!(make().verify(&project));

        let mut stale = make();
        // The result was initialized before entering the loop, but this
        // guard path may not use the previous conclusion as a fresh one.
        stale.ops[2] = Op::If {
            input: Reg(1),
            equals: true,
            target: 4,
        };
        assert!(!stale.verify(&project));

        let mut bypass = make();
        bypass.ops[2] = Op::If {
            input: Reg(1),
            equals: true,
            target: 5,
        };
        assert!(!bypass.verify(&project));

        let mut illicit_entry = make();
        illicit_entry.ops[0] = Op::If {
            input: Reg(1),
            equals: false,
            target: 2,
        };
        assert!(!illicit_entry.verify(&project));

        let mut non_scalar_guard = make();
        non_scalar_guard.ops[3] = Op::Return(Reg(0));
        assert!(!non_scalar_guard.verify(&project));

        let mut wrong_latch = make();
        wrong_latch.ops[6] = Op::LoopNext { header: 2 };
        assert!(!wrong_latch.verify(&project));
    }
    #[test]
    fn unsigned_widths_verify_constants_operations_calls_and_value_boundaries() {
        use crate::types::UIntTy::{U16, U64, U8};
        let project = build_sources(
            "main.wang",
            &[(
                "main.wang".into(),
                "fn pass(value: uint8) -> uint8 { return value; } fn main() {}".into(),
            )],
        )
        .unwrap();
        let width = Integer::Unsigned(U8);
        let small = Kind::Integer(width);
        let wide = Kind::Integer(Integer::Unsigned(U64));
        let make = || Program {
            direct_leaf: false,
            wbc_annotations: false,
            params: 0,
            kinds: Box::new([small; 4]),
            ops: Box::new([
                Op::Const(Reg(0), 255),
                Op::Const(Reg(1), 2),
                Op::Binary {
                    dst: Reg(2),
                    operator: BinOp::Add,
                    left: Reg(0),
                    right: Reg(1),
                    width: Some(width),
                    span: Span::default(),
                },
                Op::Call {
                    dst: Reg(3),
                    module: 0,
                    name: "pass".into(),
                    args: Box::new([Reg(2)]),
                    source_file: None,
                    span: Span::default(),
                },
                Op::Return(Reg(3)),
            ]),
            result: small,
        };
        assert!(make().verify(&project));
        let mut too_large = make();
        too_large.ops[0] = Op::Const(Reg(0), 256);
        assert!(!too_large.verify(&project));
        let mut wrong_width = make();
        if let Op::Binary { width, .. } = &mut wrong_width.ops[2] {
            *width = Some(Integer::Unsigned(U16));
        }
        assert!(!wrong_width.verify(&project));
        let mut different_operand = make();
        different_operand.kinds[1] = wide;
        assert!(!different_operand.verify(&project));
        let mut different_call_result = make();
        different_call_result.kinds[3] = wide;
        different_call_result.result = wide;
        assert!(!different_call_result.verify(&project));
        let mut different_return = make();
        different_return.result = wide;
        assert!(!different_return.verify(&project));

        assert_eq!(small.bits(&Value::UInt(255)), Some(255));
        assert!(small.bits(&Value::Int(255)).is_none());
        assert!(small.bits(&Value::UInt(256)).is_none());
        assert!(small.value(-1).is_none());
        assert!(small.value(256).is_none());
        assert!(matches!(small.value(255), Some(Value::UInt(255))));
        assert_eq!(wide.bits(&Value::UInt(u64::MAX)), Some(-1));
        assert!(matches!(wide.value(-1), Some(Value::UInt(u64::MAX))));
    }
    #[test]
    fn scalar_integer_cast_verifier_demands_assigned_integer_registers() {
        use crate::types::UIntTy;
        let project =
            build_sources("main.wang", &[("main.wang".into(), "fn main() {}".into())]).unwrap();
        let input = Kind::Integer(Integer::Unsigned(UIntTy::U64));
        let result = Kind::Integer(Integer::Signed(IntTy::I8));
        let check = |params, from, result| {
            Program {
                direct_leaf: false,
                wbc_annotations: false,
                params,
                kinds: Box::new([from, result]),
                ops: Box::new([
                    Op::CastInteger {
                        dst: Reg(1),
                        input: Reg(0),
                    },
                    Op::Return(Reg(1)),
                ]),
                result,
            }
            .verify(&project)
        };
        assert!(check(1, input, result));
        assert!(
            !check(0, input, result),
            "an uninitialized source is not a cast operand"
        );
        assert!(
            !check(1, Kind::Bool, result),
            "Bool is not an integer source"
        );
        assert!(
            !check(1, input, Kind::Bool),
            "Bool is not an integer destination"
        );
    }

    #[test]
    fn narrow_signed_register_words_require_canonical_sign_extension() {
        let project =
            build_sources("main.wang", &[("main.wang".into(), "fn main() {}".into())]).unwrap();
        for width in [IntTy::I8, IntTy::I16, IntTy::I32] {
            let integer = Integer::Signed(width);
            let kind = Kind::Integer(integer);
            let mut program = Program {
                direct_leaf: false,
                wbc_annotations: false,
                params: 0,
                kinds: Box::new([kind; 3]),
                result: kind,
                ops: Box::new([
                    Op::Const(Reg(0), width.min()),
                    Op::Const(Reg(1), -1),
                    Op::Binary {
                        dst: Reg(2),
                        operator: BinOp::Div,
                        left: Reg(0),
                        right: Reg(1),
                        width: Some(integer),
                        span: Span::default(),
                    },
                    Op::Return(Reg(2)),
                ]),
            };
            assert!(program.verify(&project));
            program.ops[0] = Op::Const(Reg(0), width.max() + 1);
            assert!(!program.verify(&project));
            assert!(kind.value(width.max() + 1).is_none());
            assert!(kind.value(width.min() - 1).is_none());
            assert!(kind.bits(&Value::UInt(width.max() as u64)).is_none());
            assert!(kind.bits(&Value::Int(width.min() - 1)).is_none());
            assert!(matches!(kind.value(width.min()), Some(Value::Int(n)) if n == width.min()));
        }
    }
}
