use wang_core::{driver::build_sources, AnalysisSink, BufferHost, Value, Vm};

fn loaded(source: &str) -> (Vm<BufferHost>, AnalysisSink) {
    let project = build_sources("main.wang", &[("main.wang".into(), source.into())]).unwrap();
    let sink = AnalysisSink::new();
    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    vm.load(project, false).unwrap();
    (vm, sink)
}

#[test]
fn float_unary_neg_in_register_leaf_negates_ieee_bits() {
    let src = r#"
fn inside_neg_eps(b: float64) -> bool { return b >= -1e-10; }
fn neg_outside() -> float64 { return -1e-10; }
fn neg_var(x: float64) -> float64 { return -x; }
fn neg_f32(x: float32) -> float32 { return -x; }
fn pit(px: float64, py: float64, ax: float64, ay: float64, bx: float64, by: float64, cx: float64, cy: float64) -> bool {
    let d1 = (bx - ax) * (py - ay) - (by - ay) * (px - ax);
    let d2 = (cx - bx) * (py - by) - (cy - by) * (px - bx);
    let d3 = (ax - cx) * (py - cy) - (ay - cy) * (px - cx);
    if (d1 < -1e-10) { return d2 <= 1e-10 && d3 <= 1e-10; }
    if (d1 > 1e-10) { return d2 >= -1e-10 && d3 >= -1e-10; }
    if (d2 < -1e-10) { return d3 <= 1e-10; }
    if (d2 > 1e-10) { return d3 >= -1e-10; }
    return true;
}
fn main() {
    if (inside_neg_eps(-300.0)) { Io.Println("bad-inside"); }
    Io.Println("eps=" + ToString(neg_outside()));
    Io.Println("negvar=" + ToString(neg_var(2.5)));
    Io.Println("negf32=" + ToString(neg_f32(1.25)));
    Io.Println("pit=" + ToString(pit(10.0, 10.0, 0.0, 0.0, 40.0, 0.0, 40.0, 10.0)));
}
"#;
    let (mut vm, sink) = loaded(src);
    vm.run().unwrap();
    assert_eq!(
        vm.host().out,
        "eps=-0.0000000001\nnegvar=-2.5\nnegf32=-1.25\npit=false\n",
        "register leaf must match IEEE-754 semantics"
    );
    assert!(
        sink.snapshot().register_calls >= 4,
        "pure scalar leaves must exercise register fast path, got {:?}",
        sink.snapshot().register_calls
    );

    // Direct run_function on a leaf without main entry must also match.
    let (mut vm2, _s2) = loaded(src);
    let v = vm2
        .run_function(0, "inside_neg_eps", vec![Value::Float(-300.0)])
        .unwrap();
    assert!(matches!(v, Value::Bool(false)), "got {v:?}");
    let v2 = vm2
        .run_function(0, "inside_neg_eps", vec![Value::Float(0.0)])
        .unwrap();
    assert!(matches!(v2, Value::Bool(true)), "got {v2:?}");
}
