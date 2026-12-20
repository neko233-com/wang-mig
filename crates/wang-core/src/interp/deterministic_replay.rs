//! Bounded replay of explicit inputs through the existing checked scalar VM.
//!
//! Two acceptance paths share the same preflight:
//! - [`replay_scalar_frames`] compares each frame against a caller-declared
//!   expected prefix and stops at the first mismatch or trap.
//! - [`record_scalar_summaries`] records a per-frame digest (and a final
//!   summary) from one run; [`compare_summaries`] diffs two recorded runs so
//!   the first divergent frame is located with both digests.
use std::num::NonZeroU64;

use crate::checker::{CheckedProject, FnDef};
use crate::ir::register::{Kind, Op, Program};
use crate::types::IntTy;
use crate::{BufferHost, Diagnostic, Type, Value};

use super::Vm;

/// Maximum declared prefix length per scalar replay.
pub const MAX_SCALAR_REPLAY_FRAMES: usize = 10_000;

/// Strict deterministic mode RNG seed. The replay VM never reads wall time
/// and this seed is fixed for the whole deterministic mode, so the xorshift64
/// stream is identical across processes and hosts. The value is nonzero and
/// odd, matching the VM seed contract.
pub const STRICT_DETERMINISTIC_SEED: u64 = 0x9e3779b97f4a7c15;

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

/// Per-frame observable digest recorded by one strict replay run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameDigest {
    pub frame: usize,
    pub state: i32,
    pub digest: u64,
}

/// First disagreement between two recorded summary streams.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SummaryMismatch {
    Length { expected: usize, actual: usize },
    Diverged { frame: usize, expected: u64, actual: u64 },
}

/// Fixed non-cryptographic digest over the three signed 32-bit replay inputs.
/// splitmix64 finalizer; only used to compare two in-process runs, never as a
/// hash table key or proof of secrecy.
fn mix_digest(state: i32, time: i32, random: i32) -> u64 {
    let mut x = (state as u32 as u64)
        .wrapping_add((time as u32 as u64) << 32)
        .wrapping_add((random as u32 as u64) ^ 0x9e3779b97f4a7c15);
    x = x.wrapping_add(0x9e3779b97f4a7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

/// Shared preflight: eligibility check, register program compilation and the
/// fixed-seed replay VM. No project is installed, including in the private
/// VM; no scheduler or profiler is attached, and the checked op allowlist
/// forbids VM calls, clock reads and random draws.
fn prepare<'a>(
    project: &'a CheckedProject,
    module: usize,
    function: &str,
    frame_count: usize,
) -> Result<(&'a FnDef, Program, Vm<BufferHost>), ScalarReplayFailure> {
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

    let seed = NonZeroU64::new(STRICT_DETERMINISTIC_SEED)
        .expect("the strict deterministic seed is nonzero");
    let vm = Vm::with_random_seed(BufferHost::new(), seed);
    Ok((function, program, vm))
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
    let (function, program, mut vm) = prepare(project, module, function, frame_count)?;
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

/// Record per-frame digests from one strict replay run without an expected
/// prefix. Each digest mixes the resulting state, time input and random input;
/// the raw state is retained alongside for the comparison report.
pub fn record_scalar_summaries(
    project: &CheckedProject,
    module: usize,
    function: &str,
    initial_state: i32,
    frame_count: usize,
    inputs: &mut impl Iterator<Item = (i32, i32)>,
) -> Result<Vec<FrameDigest>, ScalarReplayFailure> {
    let (function, program, mut vm) = prepare(project, module, function, frame_count)?;
    let mut state = initial_state;
    let mut summaries = Vec::with_capacity(frame_count);
    for frame in 0..frame_count {
        let Some((time_input, random_input)) = inputs.next() else {
            return Err(ScalarReplayFailure::MissingFrame { frame });
        };
        let args = [
            Value::Int(i64::from(state)),
            Value::Int(i64::from(time_input)),
            Value::Int(i64::from(random_input)),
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
        let actual = bits as i32;
        summaries.push(FrameDigest {
            frame,
            state: actual,
            digest: mix_digest(actual, time_input, random_input),
        });
        state = actual;
    }
    Ok(summaries)
}

/// Final summary digest of a recorded stream, if any frame was recorded.
pub fn final_digest(summaries: &[FrameDigest]) -> Option<u64> {
    summaries.last().map(|summary| summary.digest)
}

/// Compare two recorded summary streams. The first disagreement locates the
/// frame and reports both digests; a length mismatch is reported separately.
pub fn compare_summaries(
    expected: &[FrameDigest],
    actual: &[FrameDigest],
) -> Result<(), SummaryMismatch> {
    if expected.len() != actual.len() {
        return Err(SummaryMismatch::Length {
            expected: expected.len(),
            actual: actual.len(),
        });
    }
    for (expected, actual) in expected.iter().zip(actual.iter()) {
        if expected.digest != actual.digest {
            return Err(SummaryMismatch::Diverged {
                frame: expected.frame,
                expected: expected.digest,
                actual: actual.digest,
            });
        }
    }
    Ok(())
}
