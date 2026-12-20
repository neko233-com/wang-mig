use super::{fs, one_json_error, Scratch};

const MAGIC: &[u8; 8] = b"WANGLIB\x02";
const RUN: &[&str] = &["run", "cold.wanglib", "--error-format", "json"];
const MANIFEST: &str = "[package]\nname='cold-deadline'\nversion='0.1.0'\nentry='main.wang'\n\
                        [modules]\nallow=['Assert','Io','Task']\n";

fn pack(scratch: &Scratch, capture: i32) -> Vec<u8> {
    scratch.write_source(capture);
    let output = scratch.invoke(&["build-lib", "--format", "1", "main.wang", "-o", "cold.wanglib"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let bytes = fs::read(scratch.0.join("cold.wanglib")).unwrap();
    let header: serde_json::Value = serde_json::from_slice(bytes.strip_prefix(MAGIC).unwrap()).unwrap();
    assert_eq!(header["format"], "wanglib/2");
    assert_eq!(header["abi"], 2);
    assert_eq!(header["target"], "server");
    assert_eq!(header["files"].as_array().unwrap().len(), 1);
    assert_eq!(header["entry"], header["files"][0]["name"]);
    assert_eq!(header["links"], serde_json::json!([]));
    assert_eq!(header["required"], serde_json::json!(["Assert", "Io", "Task"]));
    fs::remove_file(scratch.0.join("main.wang")).unwrap();
    assert!(!scratch.0.join("main.wang").exists());
    bytes
}

#[test]
fn cold_abi2_deadline_runs_from_its_member_and_retires_on_failure_or_expiry() {
    // Separate filesystem origins so no archive or report is reused.
    let completed = Scratch::new();
    pack(&completed, 7);
    let output = completed.invoke(RUN);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"7\n", "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");

    let failed = Scratch::new();
    pack(&failed, -1);
    one_json_error(&failed.invoke(RUN), "E_TYPED_TASK_FAILED");

    let expired = Scratch::new();
    pack(&expired, 60_000);
    one_json_error(&expired.invoke(RUN), "E_TYPED_TASK_TIMEOUT");
}

#[test]
fn cold_abi2_deadline_rechecks_capabilities_and_refuses_noncanonical_bytes() {
    let scratch = Scratch::new();
    let manifest = scratch.0.join("wang.toml");
    fs::write(&manifest, MANIFEST).unwrap();
    let archive = scratch.0.join("cold.wanglib");
    let bytes = pack(&scratch, 7);

    // In non-JSON mode keep the pre-existing archive lifecycle banner.
    let output = scratch.invoke(&["run", "cold.wanglib"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"7\n", "{output:?}");
    let banner = std::str::from_utf8(&output.stderr).unwrap();
    assert!(banner.starts_with("[wanglib] installed ") && banner.lines().count() == 1, "{banner}");

    one_json_error(&scratch.invoke(&["run", "cold.wanglib", "--profile", "default",
                                    "--error-format", "json"]), "E_MODULE_DENIED");
    let watch = scratch.invoke(&["run", "cold.wanglib", "--watch"]);
    assert_eq!(watch.status.code(), Some(1), "{watch:?}");
    assert!(watch.stdout.is_empty(), "{watch:?}");

    // These byte changes preserve serialization order. Tampering must not
    // become authority, even when the result can still be parsed as JSON.
    let canonical = std::str::from_utf8(&bytes).unwrap();
    for (old, new, expected) in [
        (r#""required":["Assert","Io","Task"]"#, r#""required":["Assert","Io"]"#, "E_ARCHIVE_TYPED_CAPABILITIES"),
        (r#""allow":["Assert","Io","Task"]"#, r#""allow":["Assert","Io"]"#, "E_MODULE_DENIED"),
    ] {
        assert_eq!(canonical.matches(old).count(), 1);
        fs::write(&archive, canonical.replacen(old, new, 1)).unwrap();
        let output = scratch.invoke(RUN);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let stderr = std::str::from_utf8(&output.stderr).unwrap();
        assert!(stderr.lines().map(|row| serde_json::from_str::<serde_json::Value>(row).unwrap())
            .any(|row| row["code"] == expected), "{stderr}");
    }
    let mut extra = bytes;
    extra.push(b' ');
    fs::write(&archive, extra).unwrap();
    one_json_error(&scratch.invoke(RUN), "E_ARCHIVE_TYPED_FORMAT");

    // The pack's input check must apply the real enclosing default policy.
    // Refusal cannot replace the pre-existing archive even when requested.
    fs::write(&manifest, MANIFEST.replace("'Assert','Io','Task'", "'Assert','Io'")).unwrap();
    scratch.write_source(7);
    let prior = fs::read(&archive).unwrap();
    let denied = scratch.invoke(&["build-lib", "--format", "1", "main.wang", "-o", "cold.wanglib"]);
    assert_eq!(denied.status.code(), Some(1), "{denied:?}");
    assert!(denied.stdout.is_empty(), "{denied:?}");
    assert!(String::from_utf8_lossy(&denied.stderr).contains("E_MODULE_DENIED"), "{denied:?}");
    assert_eq!(fs::read(archive).unwrap(), prior);
}
