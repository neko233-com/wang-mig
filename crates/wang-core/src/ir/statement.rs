//! Structured, executable statement control flow. Expression operands keep
//! their checked IDs; the existing typed expression engine consumes them.
use std::fmt;
use std::sync::{Arc, OnceLock};

use crate::ast::{self, Expr};
use crate::checker::{CheckedProject, FnDef, Res};
use crate::{Span, Type};

use super::{Integer, PackedRecords, ResultPropagation, Store};

/// A lexical region. Only the outermost region shares the parameter scope.
/// Falling out of a child region leaves its locals before taking the next edge.
#[derive(Debug)]
pub struct Body {
    pub span: Span,
    /// Full checked source, including instructions after a lexical transfer.
    pub instructions: Box<[Instruction]>,
    stop_after: Option<usize>,
}

#[derive(Debug)]
pub struct Instruction {
    pub span: Span,
    pub op: Statement,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) ordinary_await: Option<super::OrdinaryAwaitFrame>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) ordinary_await_call: Option<super::OrdinaryAwaitCall>,
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) ordinary_await_condition: Option<super::OrdinaryAwaitCondition>,
}

#[derive(Debug)]
pub enum Statement {
    Bind {
        name: String,
        init: Expr,
    },
    PropagateResult {
        success: ResultSuccess,
        operand: Expr,
        plan: ResultPropagation,
    },
    Assign(Store),
    Evaluate(Expr),
    Spawn(Expr),
    Scope(Body),
    Branch {
        condition: Expr,
        if_true: Body,
        if_false: Option<Body>,
    },
    While {
        id: LoopId,
        condition: Expr,
        body: Body,
    },
    Range {
        id: LoopId,
        binding: String,
        bounds: RangeBounds,
        body: Body,
    },
    Jump(Jump),
    Return(Option<Expr>),
}

/// The Err edge always returns. Only a local binding continues on Ok.
#[derive(Debug)]
pub enum ResultSuccess {
    Bind(String),
    ReturnOk,
}

impl ResultSuccess {
    pub const fn returns(&self) -> bool {
        matches!(self, Self::ReturnOk)
    }
}

/// Function-local, opaque control-flow destination.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct LoopId(usize);

/// Continue targets a while condition or a range step, never a range init.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Jump {
    Break(LoopId),
    Continue(LoopId),
}

impl Jump {
    pub fn loop_id(self) -> LoopId {
        match self {
            Self::Break(id) | Self::Continue(id) => id,
        }
    }
}

/// An exclusive integer range. Evaluate start, then end, before iteration.
/// The checked integer representation controls comparison and binding type.
#[derive(Debug)]
pub struct RangeBounds {
    pub start: Expr,
    pub end: Expr,
    pub integer: Integer,
}

impl RangeBounds {
    pub fn less_than(&self, current: i64, end: i64) -> bool {
        match self.integer {
            Integer::Unsigned(_) => (current as u64) < (end as u64),
            Integer::Signed(_) => current < end,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LowerError {
    pub span: Span,
    message: &'static str,
}

impl fmt::Display for LowerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid checked statement IR: {}", self.message)
    }
}

/// Cloning a checked definition shares its IR, even before initialization.
/// A newly checked or reloaded definition owns a new cache.
#[derive(Clone, Debug, Default)]
pub(crate) struct FunctionBody(Arc<BodyCache>);

impl FunctionBody {
    pub(crate) fn same_cache(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Debug, Default)]
struct BodyCache {
    statements: OnceLock<Result<Body, LowerError>>,
    registers: OnceLock<Option<super::register::Program>>,
    wbc_registers: OnceLock<Option<super::register::Program>>,
}

pub(crate) fn register_program<'a>(
    project: &CheckedProject, function: &'a FnDef,
) -> Option<&'a super::register::Program> {
    function.statements.0.registers.get_or_init(|| {
        let body = executable_body(project, function).ok().flatten()?;
        super::register::compile(project, function, body)
    }).as_ref()
}

fn register_entry_program<'a>(
    project: &CheckedProject, function: &'a FnDef,
) -> Option<&'a super::register::Program> {
    function.statements.0.registers.get_or_init(|| {
        let body = executable_body(project, function).ok().flatten()?;
        super::register::compile_entry(project, function, body)
    }).as_ref()
}

fn register_wbc_program<'a>(
    project: &CheckedProject, function: &'a FnDef,
) -> Option<&'a super::register::Program> {
    function.statements.0.wbc_registers.get_or_init(|| {
        let body = executable_body(project, function).ok().flatten()?;
        super::register::compile_wbc(project, function, body)
    }).as_ref()
}

fn register_wbc_entry_program<'a>(
    project: &CheckedProject, function: &'a FnDef,
) -> Option<&'a super::register::Program> {
    function.statements.0.wbc_registers.get_or_init(|| {
        let body = executable_body(project, function).ok().flatten()?;
        super::register::compile_wbc_entry(project, function, body)
    }).as_ref()
}

/// WBC lowering view that accepts annotation metadata without touching the
/// ordinary scalar graph cache or dispatch query.
pub(crate) fn checked_scalar_register_graph_wbc<'a>(
    project: &'a CheckedProject,
    function: &FnDef,
) -> Option<super::register::ScalarRegisterGraph<'a>> {
    let current = project.functions.get(&function.key)?;
    if !function.statements.same_cache(&current.statements) {
        return None;
    }
    register_wbc_program(project, current).map(super::register::ScalarRegisterGraph::new)
}

/// Entry variant of the WBC lowering view.
pub(crate) fn checked_scalar_register_graph_wbc_entry<'a>(
    project: &'a CheckedProject,
    function: &FnDef,
) -> Option<super::register::ScalarRegisterGraph<'a>> {
    let current = project.functions.get(&function.key)?;
    if !function.statements.same_cache(&current.statements) {
        return None;
    }
    register_wbc_entry_program(project, current).map(super::register::ScalarRegisterGraph::new)
}

/// Entry variant used only by executable WBC bundles; ordinary builds keep main AOT-only.
pub(crate) fn checked_scalar_register_graph_entry<'a>(
    project: &'a CheckedProject,
    function: &FnDef,
) -> Option<super::register::ScalarRegisterGraph<'a>> {
    let current = project.functions.get(&function.key)?;
    if !function.statements.same_cache(&current.statements) {
        return None;
    }
    register_entry_program(project, current).map(super::register::ScalarRegisterGraph::new)
}

/// Internal backend view: do not attach a graph from another checked body.
#[doc(hidden)]
pub fn checked_scalar_register_graph<'a>(
    project: &'a CheckedProject,
    function: &FnDef,
) -> Option<super::register::ScalarRegisterGraph<'a>> {
    let current = project.functions.get(&function.key)?;
    if !function.statements.same_cache(&current.statements) {
        return None;
    }
    register_program(project, current).map(super::register::ScalarRegisterGraph::new)
}

pub fn executable_body<'a>(
    project: &CheckedProject,
    function: &'a FnDef,
) -> Result<Option<&'a Body>, LowerError> {
    let Some(source) = &function.body else {
        return Ok(None);
    };
    function
        .statements
        .0
        .statements
        .get_or_init(|| Body::lower(project, source))
        .as_ref()
        .map(Some)
        .map_err(|error| *error)
}

impl Body {
    /// Conservative executable prefix of this lexical region. The transfer
    /// itself is included, so its operands and cleanup still execute. A
    /// plain scope propagates a definite transfer; branches and loops remain
    /// conservative, independently of their conditions or arm exits.
    pub fn executable_prefix(&self) -> &[Instruction] {
        &self.instructions[..self.stop_after.unwrap_or(self.instructions.len())]
    }

    pub(crate) fn lower(project: &CheckedProject, source: &ast::Block) -> Result<Self, LowerError> {
        Lowerer {
            types: &project.types,
            resolutions: &project.resolutions,
            packed_records: &project.packed_records,
            next: 0,
        }
        .block(source, None)
    }
}

struct Lowerer<'a> {
    types: &'a [Type],
    resolutions: &'a [Res],
    packed_records: &'a PackedRecords,
    next: usize,
}

impl Lowerer<'_> {
    fn block(
        &mut self,
        source: &ast::Block,
        enclosing_loop: Option<LoopId>,
    ) -> Result<Body, LowerError> {
        let instructions: Box<[Instruction]> = source
            .stmts
            .iter()
            .map(|stmt| self.instruction(stmt, enclosing_loop))
            .collect::<Result<_, _>>()?;
        let stop_after = instructions
            .iter()
            .position(|instruction| match &instruction.op {
                Statement::Return(_) | Statement::Jump(_) => true,
                Statement::PropagateResult { success, .. } => success.returns(),
                Statement::Scope(child) => child.stop_after.is_some(),
                _ => false,
            })
            .map(|index| index + 1);
        Ok(Body {
            span: source.span,
            instructions,
            stop_after,
        })
    }

    fn loop_id(&mut self) -> LoopId {
        let id = LoopId(self.next);
        self.next += 1;
        id
    }

    fn condition(&self, expr: &Expr) -> Result<Expr, LowerError> {
        if self.types.get(expr.id as usize) != Some(&Type::Bool) {
            return Err(LowerError {
                span: expr.span,
                message: "branch condition is not bool",
            });
        }
        Ok(expr.clone())
    }

    fn store(
        &self,
        target: &Expr,
        op: ast::AssignOp,
        rhs: &Expr,
    ) -> Result<Store, LowerError> {
        let bad_store = LowerError {
            span: target.span,
            message: "missing checked store destination",
        };
        let ty = self.types.get(target.id as usize).ok_or(bad_store)?;
        let resolution = self.resolutions.get(target.id as usize).ok_or(bad_store)?;
        let packed = self
            .packed_records
            .write_target(self.types, target, rhs)
            .map_err(|message| LowerError { span: target.span, message })?;
        Store::lower(target, op, rhs, ty, resolution, packed).ok_or(bad_store)
    }

    fn propagation(
        &self,
        source: &Expr,
        success: ResultSuccess,
    ) -> Result<Option<Statement>, LowerError> {
        let Some(Res::ResultPropagation { plan }) = self.resolutions.get(source.id as usize) else {
            return Ok(None);
        };
        fn operand(call: &Expr) -> Result<&Expr, LowerError> {
            if let ast::ExprKind::Call { args, .. } = &call.kind {
                if let [operand] = args.as_slice() {
                    return Ok(operand);
                }
            }
            Err(LowerError { span: call.span, message: "checked propagation expected one call operand" })
        }
        let attempt = if success.returns() { operand(source)? } else { source };
        Ok(Some(Statement::PropagateResult {
            success,
            operand: operand(attempt)?.clone(),
            plan: *plan,
        }))
    }

    fn instruction(
        &mut self,
        source: &ast::Stmt,
        enclosing_loop: Option<LoopId>,
    ) -> Result<Instruction, LowerError> {
        use ast::Stmt;
        let (span, op) = match source {
            Stmt::Let { name, init, span, .. } => {
                let op = self.propagation(init, ResultSuccess::Bind(name.clone()))?
                    .unwrap_or_else(|| Statement::Bind { name: name.clone(), init: init.clone() });
                (*span, op)
            }
            Stmt::Assign { target, op, value, span } => (
                *span,
                Statement::Assign(self.store(target, *op, value)?),
            ),
            Stmt::Expr(expr) => (expr.span, Statement::Evaluate(expr.clone())),
            Stmt::Spawn { call, span } => (*span, Statement::Spawn(call.clone())),
            Stmt::Block(child) => (
                child.span,
                Statement::Scope(self.block(child, enclosing_loop)?),
            ),
            Stmt::If { cond, then_block, else_block, span } => (
                *span,
                Statement::Branch {
                    condition: self.condition(cond)?,
                    if_true: self.block(then_block, enclosing_loop)?,
                    if_false: else_block
                        .as_ref()
                        .map(|block| self.block(block, enclosing_loop))
                        .transpose()?,
                },
            ),
            Stmt::While { cond, body, span } => {
                let id = self.loop_id();
                (
                    *span,
                    Statement::While {
                        id,
                        condition: self.condition(cond)?,
                        body: self.block(body, Some(id))?,
                    },
                )
            }
            Stmt::For { var, start, end, body, span } => {
                let id = self.loop_id();
                let integer = self
                    .types
                    .get(start.id as usize)
                    .and_then(Integer::of)
                    .filter(|integer| self.types.get(end.id as usize) == Some(&integer.ty()))
                    .ok_or(LowerError {
                        span: *span,
                        message: "range bounds lack a common integer type",
                    })?;
                (
                    *span,
                    Statement::Range {
                        id,
                        binding: var.clone(),
                        bounds: RangeBounds {
                            start: start.clone(),
                            end: end.clone(),
                            integer,
                        },
                        body: self.block(body, Some(id))?,
                    },
                )
            }
            Stmt::Break(span) | Stmt::Continue(span) => {
                let id = enclosing_loop.ok_or(LowerError {
                    span: *span,
                    message: "loop transfer has no destination",
                })?;
                (
                    *span,
                    Statement::Jump(if matches!(source, Stmt::Break(_)) {
                        Jump::Break(id)
                    } else {
                        Jump::Continue(id)
                    }),
                )
            }
            Stmt::Return { value, span } => {
                let propagation = match value {
                    Some(result) => self.propagation(result, ResultSuccess::ReturnOk)?,
                    None => None,
                };
                (*span, propagation.unwrap_or_else(|| Statement::Return(value.clone())))
            }
        };
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        let ordinary_await = match &op {
            Statement::Bind { init, .. } | Statement::Evaluate(init) =>
                super::OrdinaryAwaitFrame::seal(init, self.types, self.resolutions),
            _ => None,
        };
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        let ordinary_await_call = match &op {
            Statement::Bind { init, .. } | Statement::Evaluate(init) | Statement::Return(Some(init)) =>
                super::OrdinaryAwaitCall::seal(init, self.types, self.resolutions),
            _ => None,
        };
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        let ordinary_await_condition = match &op {
            Statement::Branch { condition, .. } | Statement::While { condition, .. } =>
                super::OrdinaryAwaitCondition::seal(condition, self.types, self.resolutions),
            _ => None,
        };
        Ok(Instruction {
            span, op,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            ordinary_await_condition,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            ordinary_await_call,
            #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
            ordinary_await,
        })
    }
}
