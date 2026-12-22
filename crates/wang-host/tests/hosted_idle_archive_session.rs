use wang_core::{
    driver::{build_sources, Build},
    host::BufferHost,
    hybrid::build::build_lib2,
    wanglib::ArchiveTarget,
};
use wang_host::{HostedArchiveSession, HostedArchiveUpdate};

fn archive(increment: i32, entry: &str, initializer: &str) -> Vec<u8> {
    let text = format!(
        "hot var count: int32 = 10; pub fn {entry}() -> int32 {{ count += {increment}; return count; }} {initializer}",
    );
    let checked = build_sources("main.wang", &[("main.wang".into(), text)]).unwrap();
    let build = Build::from_checked(checked, ".".into(), "hosted-game-tick", "1");
    let (_image, bytes, report) = build_lib2(&build, ArchiveTarget::Server).unwrap();
    assert!(
        report.aot_only.is_empty(),
        "unexpected aot_only: {:?}",
        report.aot_only
    );
    bytes
}

#[test]
fn ordinary_hosted_tick_commits_exact_idle_update_without_main() {
    let first = archive(1, "Tick", "");
    let missing = archive(100, "Other", "");
    let trap = archive(
        100,
        "Tick",
        "fn bad() -> int32 { Assert(false); return 0; } let unpublished: int32 = bad();",
    );
    let second = archive(10, "Tick", "");

    let mut game = HostedArchiveSession::open(BufferHost::new(), &first, "Tick").unwrap();
    let before = game.installed_image().unwrap();
    assert_eq!(game.step().unwrap(), 11);
    for rejected in [
        b"not an archive".as_slice(),
        b"WANGLIB\x01{\"format\":\"wanglib/1\"}".as_slice(),
        b"WANGLIB\x02legacy-container".as_slice(),
        missing.as_slice(),
        trap.as_slice(),
    ] {
        assert!(game.apply(rejected).is_err());
        assert_eq!(game.installed_image(), Some(before));
    }
    assert_eq!(game.step().unwrap(), 12);
    assert_eq!(game.apply(&first).unwrap(), HostedArchiveUpdate::Unchanged);
    assert_eq!(game.step().unwrap(), 13);
    assert_eq!(game.apply(&second).unwrap(), HostedArchiveUpdate::Committed);
    assert_ne!(game.installed_image(), Some(before));
    assert_eq!(game.step().unwrap(), 23);
    assert_eq!(game.apply(&second).unwrap(), HostedArchiveUpdate::Unchanged);
    assert_eq!(game.step().unwrap(), 33);
}

#[test]
fn hosted_session_rejects_legacy_archives_before_install() {
    for legacy in [
        b"WANGLIB\x01{\"format\":\"wanglib/1\"}".as_slice(),
        b"WANGLIB\x02legacy-container".as_slice(),
    ] {
        let errors = match HostedArchiveSession::open(BufferHost::new(), legacy, "Tick") {
            Ok(_) => panic!("legacy archive must be rejected"),
            Err(errors) => errors,
        };
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("WANGWBC1")),
            "{errors:?}"
        );
    }
}
