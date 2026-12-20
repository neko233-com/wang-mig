//! Bounded replay of explicit inputs through the existing checked scalar VM.
use std::num::NonZeroU64;

use crate::checker::CheckedProject;
use crate::ir::register::{Kind, Op};
use crate::types::IntTy;
use crate::{BufferHost, Diagnostic, Type, Value};

use super::Vm;

/// Maximum declared prefix length per scalar replay.
pub const MAX_SCALAR_REPLAY_FRAMES: usize = 10_000;

/// One caller-supplied input row and its expected next state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScalarReplayFrame {
    pub time_input: i32,
    pub random_input: i32,
    pub expected_state: i32,
}

/// A replay stops at its first failure. Frame indices are zero-based.
#[derive(Debug)]
pub enum ScalarReplayFailure {
    FrameLimit,
    IneligibleFunction,
    MissingFrame {
        frame: usize,
    },
    Diverged {
        frame: usize,
        expected: i32,
        actual: i32,
    },
    Trap {
        frame: usize,
        diagnostic: Diagnostic,
    },
}

/// Compare a declared prefix, returning the final state on an exact match.
///
/// The selected function must be an ordinary checked `@Deterministic` function
/// with three `int32` parameters (state, time input, random input) and an
/// `int32` result. Only the call-free, acyclic scalar register subset is
/// executed. This never loads the project, runs its initializers, reads a real
/// clock or draws random numbers.
///
/// No rows are pulled before preflight. A truncated prefix, first mismatch or
/// checked trap stops replay without asking the iterator for any later row.
/// After success no rows beyond `frame_count` are pulled.
pub fn replay_scalar_frames(
    project: &CheckedProject,
    module: usize,
    function: &str,
    initial_state: i32,
    frame_count: usize,
    frames: &mut impl Iterator<Item = ScalarReplayFrame>,
) -> Result<i32, ScalarReplayFailure> {
    if frame_count > MAX_SCALAR_REPLAY_FRAMES {
        return Err(ScalarReplayFailure::FrameLimit);
    }
    let key = format!("m{module}::{function}");
    let signed32 = Type::Int(IntTy::I32);
    let function = project
        .functions
        .get(&key)
        .filter(|f| {
            f.key == key
                && f.module == module
                && f.name == function
                && !f.is_async
                && !f.is_extern
                && f.type_params.is_empty()
                && f.generic_instance.is_none()
                && f.take_params.is_empty()
                && f.mutable_params.is_empty()
                && f.params.len() == 3
                && f.params.iter().all(|(_, ty)| *ty == signed32)
                && f.ret == signed32
        })
        .ok_or(ScalarReplayFailure::IneligibleFunction)?;

    let kind = Kind::of(&signed32).expect("int32 has a scalar register kind");
    let body = crate::ir::executable_body(project, function)
        .ok()
        .flatten()
        .ok_or(ScalarReplayFailure::IneligibleFunction)?;
    let program = crate::ir::register::compile_scalar_replay(project, function, body)
        .filter(|p| {
            p.params == 3
                && p.kinds.get(..3) == Some(&[kind; 3][..])
                && p.result == kind
                && p.ops.iter().enumerate().all(|(pc, op)| match op {
                    Op::Statement(_)
                    | Op::EndStatement
                    | Op::Const(_, _)
                    | Op::Copy(_, _)
                    | Op::CastInteger { .. }
                    | Op::Unary { .. }
                    | Op::Binary { .. }
                    | Op::Return(_) => true,
                    Op::If { target, .. } | Op::Jump(target) => {
                        *target > pc && *target < p.ops.len()
                    }
                    _ => false,
                })
        })
        .ok_or(ScalarReplayFailure::IneligibleFunction)?;

    // No project is installed, including in the private VM. No scheduler or
    // profiler is attached. A fixed unused seed avoids even reading wall time
    // when creating the executor; the checked op allowlist forbids VM calls.
    let mut vm = Vm::with_random_seed(BufferHost::new(), NonZeroU64::MIN);
    let mut state = initial_state;
    for frame in 0..frame_count {
        let row = frames
            .next()
            .ok_or(ScalarReplayFailure::MissingFrame { frame })?;
        let args = [
            Value::Int(i64::from(state)),
            Value::Int(i64::from(row.time_input)),
            Value::Int(i64::from(row.random_input)),
        ];
        let value = vm.invoke_register(module, &program, &args, function.span).map_err(|err| {
            ScalarReplayFailure::Trap {
                frame,
                diagnostic: err.diagnostic(project),
            }
        })?;
        let Value::Int(bits) = value else {
            unreachable!("verified int32 register result")
        };
        // invoke_register already checks canonical signed Int32 bits.
        let actual = bits as i32;
        if actual != row.expected_state {
            return Err(ScalarReplayFailure::Diverged {
                frame,
                expected: row.expected_state,
                actual,
            });
        }
        state = actual;
    }
    Ok(state)
}
