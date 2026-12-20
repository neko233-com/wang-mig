//! Acceptance for the strict determinism contract: same inputs replay to
//! identical per-frame summaries and an identical final summary across two
//! independent runs, and the first divergent frame is located with both
//! digests.
use wang_core::driver::build_sources;
use wang_core::interp::deterministic_replay::{
    compare_summaries, final_digest, record_scalar_summaries, replay_scalar_frames,
    ScalarReplayFrame, SummaryMismatch, MAX_SCALAR_REPLAY_FRAMES,
};

const STEP: &str = r#"
    @Deterministic
    fn step(state: int32, time_input: int32, random_input: int32) -> int32 {
        let zero: int32 = 0;
        if (time_input < zero) { return state - random_input; }
        return state + time_input + random_input;
    }
    fn main() {}
"#;

fn project() -> std::sync::Arc<wang_core::checker::CheckedProject> {
    build_sources("main.wang", &[("main.wang".into(), STEP.into())]).unwrap()
}

/// Deterministic input stream: the same sequence fed to both recorded runs.
fn inputs(count: usize) -> Vec<(i32, i32)> {
    (0..count)
        .map(|i| {
            let time = (i as i32 % 13) - 6;
            let random = ((i as i32 * 7) % 17) - 8;
            (time, random)
        })
        .collect()
}

#[test]
fn two_runs_of_ten_thousand_frames_agree_frame_by_frame_and_final_summary() {
    let project = project();
    let count = MAX_SCALAR_REPLAY_FRAMES;
    let inputs = inputs(count);

    let first = record_scalar_summaries(&project, 0, "step", 10, count, &mut inputs.clone().into_iter())
        .expect("first strict replay records");
    let second = record_scalar_summaries(&project, 0, "step", 10, count, &mut inputs.clone().into_iter())
        .expect("second strict replay records");

    assert_eq!(first.len(), count);
    assert_eq!(second.len(), count);
    compare_summaries(&first, &second).expect("two runs must match");
    assert_eq!(final_digest(&first), final_digest(&second));
    // Raw states agree too, not only the mixed digests.
    assert!(first.iter().zip(second.iter()).all(|(a, b)| a.state == b.state));

    // The recorded first run also re-validates against the declared-prefix
    // path: every recorded state is the expected next state.
    let prefix = first
        .iter()
        .map(|frame| ScalarReplayFrame {
            time_input: inputs[frame.frame].0,
            random_input: inputs[frame.frame].1,
            expected_state: frame.state,
        })
        .collect::<Vec<_>>();
    let final_state = replay_scalar_frames(
        &project, 0, "step", 10, count,
        &mut prefix.into_iter(),
    )
    .expect("declared prefix replays");
    assert_eq!(final_state, first.last().unwrap().state);
}

#[test]
fn first_divergent_frame_is_located_with_both_digests() {
    let project = project();
    let count = 5_003;
    let inputs = inputs(count);

    let expected = record_scalar_summaries(&project, 0, "step", 10, count, &mut inputs.clone().into_iter())
        .expect("baseline replay records");

    // Mutate only the random input at frame 2,500; later inputs are restored.
    let mut diverged = inputs.clone();
    diverged[2_500].1 = diverged[2_500].1.wrapping_add(5);
    let actual = record_scalar_summaries(&project, 0, "step", 10, count, &mut diverged.into_iter())
        .expect("mutated replay records");

    // Frames before the mutation still match; the first disagreement is
    // reported at the mutated frame with both digests.
    for (a, b) in expected.iter().zip(actual.iter()).take(2_500) {
        assert_eq!(a.digest, b.digest);
    }
    match compare_summaries(&expected, &actual) {
        Err(SummaryMismatch::Diverged { frame, expected: expected_digest, actual: actual_digest }) => {
            assert_eq!(frame, 2_500);
            assert_ne!(expected_digest, actual_digest);
            assert_eq!(expected_digest, expected[2_500].digest);
            assert_eq!(actual_digest, actual[2_500].digest);
        }
        other => panic!("expected a located divergence, got {other:?}"),
    }
}

#[test]
fn summary_length_mismatch_is_reported_separately_from_frame_divergence() {
    let project = project();
    let inputs = inputs(128);
    let expected = record_scalar_summaries(&project, 0, "step", 10, 128, &mut inputs.clone().into_iter())
        .expect("baseline replay records");
    let actual = record_scalar_summaries(&project, 0, "step", 10, 96, &mut inputs.into_iter())
        .expect("short replay records");
    match compare_summaries(&expected, &actual) {
        Err(SummaryMismatch::Length { expected, actual }) => {
            assert_eq!((expected, actual), (128, 96));
        }
        other => panic!("expected a length mismatch, got {other:?}"),
    }
}
