use wang_core::{
    checker::Res,
    driver::{build_script, build_sources},
    ir::{PackedReadWindow, PACKED_F32_PACKET_LANES},
    manifest::{Manifest, Project},
    parser::ScriptInput,
    Build, Diagnostic,
};

const HEALTHY: &str = include_str!("../../../tests/fixtures/CheckedPackedFloat32Packets.wang");
const PREP: &str = "let rows: PackedList<float32> = List.NewPackedFloat32(4);
    for i in 0..4 { rows.TryPush(0.0); }";

fn check(source: &str, allow: &[&str]) -> Result<Build, Vec<Diagnostic>> {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut manifest = Manifest::synthetic("packed-packet", "main.wang");
    manifest.modules.allow = allow.iter().map(|name| name.to_string()).collect();
    let project = Project { entry: root.join("main.wang"), root, manifest, single_file: true };
    build_script(&project, None, source.into(), ScriptInput::None).map(|(build, _)| build)
}

#[test]
fn checked_packed_float_packets_keep_exact_loan_and_authority() {
    let permitted = ["Bytes", "List", "Simd"];
    build_sources("main.wang", &[("main.wang".into(), HEALTHY.into())]).unwrap();

    // No direct call to a Simd namespace builtin: the packed span site alone
    // must retain Simd in the effective capability requirement.
    let read = format!("fn main() {{ {PREP} {{ let r: PackedRead<float32> = rows.ReadSpan(0, 4);
        let packet = r.Load4(0); }} }}");
    let build = check(&read, &permitted).unwrap();
    assert!(!build.program.resolutions.iter().any(|res| matches!(res, Res::Simd { .. })));
    let errors = check(&read, &["Bytes", "List"]).err().unwrap();
    assert!(errors.iter().any(|e| e.code.as_deref() == Some("E_MODULE_DENIED")));

    for (span, use_it, code) in [
        ("let r: PackedRead<float32> = rows.ReadSpan(0, 4);",
            "r.Store4(0, Simd.Float32x4(1.0, 2.0, 3.0, 4.0));", "E_PACKED_READ_SIMD"),
        ("let r: PackedRead<float32> = rows.ReadSpan(0, 4);",
            "let offset: any = 0; let v = r.Load4(offset);", "E_PACKED_READ_SIMD"),
        ("let w: PackedWrite<float32> = rows.WriteSpan(0, 4);",
            "w.Store4(0, Simd.Int32x4(1, 2, 3, 4));", "E_PACKED_WRITE_SIMD"),
        ("let w: PackedWrite<float32> = rows.WriteSpan(0, 4);",
            "let v = w.Load4(0);", "E_PACKED_WRITE_SIMD"),
    ] {
        let source = format!("fn main() {{ {PREP} {{ {span} {use_it} }} }}");
        let errors = check(&source, &permitted).err().unwrap();
        assert!(errors.iter().any(|e| e.code.as_deref() == Some(code)), "{errors:?}");
    }
    let integral = "fn main() { let rows: PackedList<int32> = List.NewPackedInt32(4);
        rows.TryPush(1); rows.TryPush(2); rows.TryPush(3); rows.TryPush(4);
        { let r: PackedRead<int32> = rows.ReadSpan(0, 4); let v = r.Load4(0); } }";
    let errors = check(integral, &permitted).err().unwrap();
    assert!(errors.iter().any(|e| e.code.as_deref() == Some("E_PACKED_READ_SIMD")));
}

#[test]
fn packed_float_packet_range_checks_every_lane_before_payload() {
    assert_eq!(PACKED_F32_PACKET_LANES, 4);
    let w = PackedReadWindow::checked(8, 1, 5).unwrap();
    assert_eq!(w.packet_byte_range(8, 1), Some(12..28));
    assert_eq!(w.packet_byte_range(8, 2), None); // relative range too short despite backing
    assert_eq!(w.packet_byte_range(5, 1), None); // current absolute range too short
    assert_eq!(w.packet_byte_range(8, -1), None);
    assert_eq!(w.packet_byte_range(8, i64::MAX), None);
    assert_eq!(PackedReadWindow::checked(8, 1, 3).unwrap().packet_byte_range(8, 0), None);
}
