use wang_core::{
    driver::{build_sources, Build},
    hybrid::build::build_lib2,
    wanglib::ArchiveTarget,
};
use wang_host::{
    wang_host_session_abi_version, wang_host_session_apply, wang_host_session_create,
    wang_host_session_drop, wang_host_session_tick,
};

const OK: i32 = 0;
const UNCHANGED: i32 = 1;
const COMMITTED: i32 = 2;
const UNAVAILABLE: i32 = -2;
const REJECTED: i32 = -4;

fn archive(increment: i32, entry: &str) -> Vec<u8> {
    let text = format!(
        "hot var count: int32 = 10; pub fn {entry}() -> int32 {{ count += {increment}; return count; }}",
    );
    let checked = build_sources("main.wang", &[("main.wang".into(), text)]).unwrap();
    let build = Build::from_checked(checked, ".".into(), "hosted-session-abi", "1");
    let (_image, bytes, report) = build_lib2(&build, ArchiveTarget::Server).unwrap();
    assert!(
        report.aot_only.is_empty(),
        "unexpected aot_only: {:?}",
        report.aot_only
    );
    bytes
}

#[test]
fn session_abi_runs_wbc_ticks_and_rejects_legacy_candidates() {
    let first = archive(1, "Tick");
    let second = archive(10, "Tick");
    let missing = archive(100, "Other");
    let legacy_v1 = b"WANGLIB\x01{\"format\":\"wanglib/1\"}";
    let legacy_v2 = b"WANGLIB\x02legacy-container";
    let entry = b"Tick";
    let mut token = 0u64;
    let mut value = -99i32;

    unsafe {
        assert_eq!(wang_host_session_abi_version(), 1);
        assert_eq!(
            wang_host_session_create(
                legacy_v1.as_ptr(),
                legacy_v1.len(),
                entry.as_ptr(),
                entry.len(),
                &mut token,
            ),
            REJECTED
        );
        assert_eq!(token, 0);
        assert_eq!(
            wang_host_session_create(
                first.as_ptr(),
                first.len(),
                entry.as_ptr(),
                entry.len(),
                &mut token,
            ),
            OK
        );
        assert_ne!(token, 0);
        assert_eq!(wang_host_session_tick(token, &mut value), OK);
        assert_eq!(value, 11);

        for rejected in [
            legacy_v1.as_slice(),
            legacy_v2.as_slice(),
            missing.as_slice(),
            b"not an archive".as_slice(),
        ] {
            assert_eq!(
                wang_host_session_apply(token, rejected.as_ptr(), rejected.len()),
                REJECTED
            );
        }
        assert_eq!(
            wang_host_session_apply(token, first.as_ptr(), first.len()),
            UNCHANGED
        );
        assert_eq!(wang_host_session_tick(token, &mut value), OK);
        assert_eq!(value, 12);
        assert_eq!(
            wang_host_session_apply(token, second.as_ptr(), second.len()),
            COMMITTED
        );
        assert_eq!(wang_host_session_tick(token, &mut value), OK);
        assert_eq!(value, 22);
        assert_eq!(
            wang_host_session_apply(token, second.as_ptr(), second.len()),
            UNCHANGED
        );
        assert_eq!(wang_host_session_drop(token), OK);
        value = -99;
        assert_eq!(wang_host_session_tick(token, &mut value), UNAVAILABLE);
        assert_eq!(value, -99);
    }
}
