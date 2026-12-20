//! Observability contract: real invocation counts, call-tree edges and
//! module/source attribution, plus compile-time and runtime evidence for the
//! `@NoAlloc` zero-allocation contract.

#![cfg(not(target_arch = "wasm32"))]

use wang_core::analysis::AnalysisSink;
use wang_core::driver::build_sources;
use wang_core::host::BufferHost;
use wang_core::value::heap_alloc_count;
use wang_core::{Value, Vm};

fn row<'a>(
    state: &'a wang_core::analysis::AnalysisState,
    name: &str,
) -> &'a wang_core::profiler::ProfileEntry {
    let profile = &state.profile;
    profile
        .iter()
        .find(|row| row.name == name)
        .unwrap_or_else(|| panic!("missing profile row for `{name}`: {profile:?}"))
}

/// Profile counts match the real nested invocation count, edges reconstruct
/// the parent→child tree, and each row carries its module and source range.
#[test]
fn profile_counts_match_invocations_and_edges_reconstruct_the_tree() {
    let source = r#"
        fn leaf(n: int32) -> int32 { return n + 1; }
        fn inner(n: int32) -> int32 { return leaf(n) + leaf(n); }
        fn probe(n: int32) -> int32 { return inner(n) + inner(n + 1); }
        fn main() {}
    "#;
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();

    let analysis = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(analysis.clone());
    vm.load(project, false).unwrap();
    vm.run_function(0, "probe", vec![Value::Int(3)]).unwrap();

    let state = analysis.snapshot();

    // Real call count: probe 1, inner 2, leaf 4 (two per inner).
    assert_eq!(row(&state, "m0::probe").calls, 1);
    assert_eq!(row(&state, "m0::inner").calls, 2);
    assert_eq!(row(&state, "m0::leaf").calls, 4);

    // Call-tree edges are present as deduplicated parent→child pairs.
    let mut edges = state.edges.clone();
    edges.sort();
    edges.dedup();
    assert!(
        edges.contains(&("m0::probe".to_string(), "m0::inner".to_string())),
        "{edges:?}"
    );
    assert!(
        edges.contains(&("m0::inner".to_string(), "m0::leaf".to_string())),
        "{edges:?}"
    );

    // Attribution: every row is in module 0 and its span lies inside the source.
    for entry in &state.profile {
        assert_eq!(entry.module, 0, "row `{}` must attribute to module 0", entry.name);
        assert!(entry.start < entry.end, "row `{}` needs a source range", entry.name);
        assert!(entry.end as usize <= source.len(), "row `{}` range escapes source", entry.name);
    }
}

/// A scalar `@NoAlloc` body passes the compile-time effects check and leaves
/// the runtime allocation counter untouched; an allocating body fails the
/// compile-time check and raises the runtime counter.
#[test]
fn no_alloc_has_compile_time_and_runtime_evidence() {
    // Compile-time: a scalar arithmetic body is provably allocation-free.
    let scalar = r#"
        @NoAlloc fn scalar(n: int32) -> int32 { return n * 2 + 1; }
        fn main() {}
    "#;
    build_sources("main.wang", &[("main.wang".into(), scalar.into())])
        .expect("scalar NoAlloc body must pass the effects check");

    // Compile-time: an aggregate/builtin allocation is rejected at check time.
    let rejected = r#"
        @NoAlloc fn allocating() -> List<int32> { return List.New(); }
        fn main() {}
    "#;
    let errors = build_sources("main.wang", &[("main.wang".into(), rejected.into())])
        .expect_err("allocating NoAlloc body must be rejected");
    assert!(
        errors.iter().any(|d| d.code.as_deref() == Some("E_EFFECT_UNPROVEN")),
        "{errors:?}"
    );

    // Runtime evidence: the scalar body adds no tracked Wang heap allocation.
    let scalar_project = build_sources("main.wang", &[("main.wang".into(), scalar.into())])
        .unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(scalar_project, false).unwrap();
    let before = heap_alloc_count();
    let result = vm.run_function(0, "scalar", vec![Value::Int(6)]).unwrap();
    let after = heap_alloc_count();
    assert!(matches!(result, Value::Int(v) if v == 13), "{result:?}");
    assert_eq!(after - before, 0, "annotated NoAlloc body must not allocate");

    // Runtime contrast: a plain function that builds a tracked container allocates.
    let allocating = r#"
        fn make() -> List<int32> { return List.New(); }
        fn main() {}
    "#;
    let alloc_project = build_sources("main.wang", &[("main.wang".into(), allocating.into())])
        .unwrap();
    let mut vm = Vm::new(BufferHost::new());
    vm.load(alloc_project, false).unwrap();
    let before = heap_alloc_count();
    vm.run_function(0, "make", vec![]).unwrap();
    let after = heap_alloc_count();
    assert!(after - before > 0, "container construction must allocate a tracked slot");
}
