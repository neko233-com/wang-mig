use super::{fs, support, Scratch};

const RUN: &[&str] = &["run", "cold.wanglib", "--error-format", "json"];

fn pack(scratch: &Scratch, capture: i32) -> Vec<u8> {
    scratch.write_source(capture);
    support::wbc_archive(&scratch.0, "main.wang", "cold.wanglib");
    let bytes = fs::read(scratch.0.join("cold.wanglib")).unwrap();
    assert_eq!(&bytes[..8], b"WANGWBC1");
    fs::remove_file(scratch.0.join("main.wang")).unwrap();
    assert!(!scratch.0.join("main.wang").exists());
    bytes
}

fn plain_json_error(output: &super::Output) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = std::str::from_utf8(&output.stderr).unwrap();
    let mut lines = stderr.lines();
    let row: serde_json::Value =
        serde_json::from_str(lines.next().expect("json diagnostic")).unwrap();
    assert_eq!(row["severity"], "error");
    assert!(lines.next().is_none(), "{stderr}");
}

#[test]
fn wbc_server_deadline_runs_from_its_member_and_retires_on_failure() {
    // Separate filesystem origins so no archive or report is reused.
    let completed = Scratch::new();
    let _bytes = pack(&completed, 7);
    let output = completed.invoke(RUN);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"7\n", "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");

    let failed = Scratch::new();
    pack(&failed, -1);
    plain_json_error(&failed.invoke(RUN));
}

#[test]
fn wbc_server_deadline_rejects_legacy_and_corrupt_bytes_before_execution() {
    let scratch = Scratch::new();
    let archive = scratch.0.join("cold.wanglib");
    let bytes = pack(&scratch, 7);
    assert!(bytes.starts_with(b"WANGWBC1"));

    for replacement in [
        b"WANGLIB\x02{\"format\":\"wanglib/2\"}".to_vec(),
        b"WANGLIB\x01{\"format\":\"wanglib/1\"}".to_vec(),
        b"WANGWBC1 truncated".to_vec(),
    ] {
        fs::write(&archive, &replacement).unwrap();
        let output = scratch.invoke(RUN);
        plain_json_error(&output);
        assert_eq!(fs::read(&archive).unwrap(), replacement, "rejected archive changed");
    }
}
