#[allow(dead_code)]
mod support;

use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Fixture(PathBuf);

impl Fixture {
    fn new(label: &str) -> Self {
        Self(support::exclusive_temp_dir(label))
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source.as_bytes()).unwrap();
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_wang"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for entry in fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let _ = fs::remove_file(entry.path());
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn parse_doc(out: &std::process::Output) -> Value {
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    let doc: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert!(out.stderr.is_empty(), "unexpected stderr: {:?}", out.stderr);
    doc
}

const PROGRAM: &str = concat!(
    "fn main() -> int32 {\n",
    "    var sum: int32 = 0;\n",
    "    var i: int32 = 0;\n",
    "    while (i < 200) { sum += i; i += 1; }\n",
    "    return 0;\n",
    "}\n",
);

#[test]
fn bench_emits_stable_machine_readable_samples() {
    let fixture = Fixture::new("bench-ok");
    fixture.write("main.wang", PROGRAM);

    let out = fixture.run(&["bench", "main.wang", "--iterations", "5", "--warmup", "1", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let doc = parse_doc(&out);
    assert_eq!(doc["format"], "wang-bench/1");
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["status"], "ok");
    assert_eq!(doc["iterations"], 5);
    assert_eq!(doc["warmup"], 1);

    let samples = doc["samples_ms"].as_array().unwrap();
    assert_eq!(samples.len(), 5);
    let exit_codes = doc["exit_codes"].as_array().unwrap();
    assert_eq!(exit_codes.len(), 5);
    assert!(exit_codes.iter().all(|code| code.as_i64().unwrap() == 0));

    let min = doc["min_ms"].as_f64().unwrap();
    let max = doc["max_ms"].as_f64().unwrap();
    let mean = doc["mean_ms"].as_f64().unwrap();
    assert!(min >= 0.0 && max >= min && mean >= min && mean <= max);

    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "bench stdout must hold one JSON document");
}

#[test]
fn bench_rejects_out_of_range_counts_with_exit_two() {
    let fixture = Fixture::new("bench-invalid");
    fixture.write("main.wang", PROGRAM);

    let over_iterations = fixture.run(&["bench", "main.wang", "--iterations", "9999", "--json"]);
    assert_eq!(over_iterations.status.code(), Some(2), "{over_iterations:?}");
    let doc = parse_doc(&over_iterations);
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["status"], "invalid-argument");
    assert_eq!(doc["diagnostics"][0]["code"], "E_BENCH_LIMIT");

    let over_warmup = fixture.run(&["bench", "main.wang", "--warmup", "500", "--json"]);
    assert_eq!(over_warmup.status.code(), Some(2), "{over_warmup:?}");
    let doc = parse_doc(&over_warmup);
    assert_eq!(doc["diagnostics"][0]["code"], "E_BENCH_LIMIT");
}

#[test]
fn bench_reports_nonzero_entry_exit_code() {
    let fixture = Fixture::new("bench-nonzero");
    fixture.write("main.wang", "fn main() -> int32 { return 3; }\n");

    let out = fixture.run(&["bench", "main.wang", "--iterations", "3", "--warmup", "0", "--json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let doc = parse_doc(&out);
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["status"], "nonzero-exit");
    let exit_codes = doc["exit_codes"].as_array().unwrap();
    assert_eq!(exit_codes.len(), 3);
    assert!(exit_codes.iter().all(|code| code.as_i64().unwrap() == 3));
}

#[test]
fn bench_build_failure_emits_diagnostics_and_exit_one() {
    let fixture = Fixture::new("bench-build-fail");
    fixture.write("main.wang", "fn main() { return Missing(1); }\n");

    let out = fixture.run(&["bench", "main.wang", "--json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let doc = parse_doc(&out);
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["status"], "build-or-runtime-error");
    assert!(!doc["diagnostics"].as_array().unwrap().is_empty());
}

#[test]
fn repeated_bench_documents_parse_equal() {
    let fixture = Fixture::new("bench-stable");
    fixture.write("main.wang", PROGRAM);
    let first = fixture.run(&["bench", "main.wang", "--iterations", "4", "--warmup", "1", "--json"]);
    let second = fixture.run(&["bench", "main.wang", "--iterations", "4", "--warmup", "1", "--json"]);
    let first_doc = parse_doc(&first);
    let second_doc = parse_doc(&second);
    // Timing values may differ; the stable contract is the fixed schema and
    // matching sample/exit-code counts.
    assert_eq!(first_doc["iterations"], second_doc["iterations"]);
    assert_eq!(first_doc["warmup"], second_doc["warmup"]);
    assert_eq!(
        first_doc["samples_ms"].as_array().unwrap().len(),
        second_doc["samples_ms"].as_array().unwrap().len()
    );
    assert_eq!(first_doc["exit_codes"], second_doc["exit_codes"]);
}
