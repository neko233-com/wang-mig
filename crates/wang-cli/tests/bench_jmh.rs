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

#[test]
fn jmh_style_bench_emits_per_function_scores_under_five_seconds() {
    let fixture = Fixture::new("bench-jmh");
    let source = include_str!("../../../tests/BenchJmhDemo.wang");
    fs::write(fixture.0.join("main.wang"), source).unwrap();

    let out = fixture.run(&[
        "bench", "main.wang", "--iterations", "20", "--warmup", "3", "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "one JSON document per bench run");
    let doc: Value = serde_json::from_str(stdout.trim_end()).unwrap();
    assert_eq!(doc["format"], "wang-bench/1");
    assert_eq!(doc["mode"], "jmh");
    assert_eq!(doc["ok"], true);
    let benches = doc["benches"].as_array().unwrap();
    assert_eq!(benches.len(), 3, "{benches:?}");
    let names: Vec<&str> = benches.iter().map(|b| b["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        ["bench_bytes_sum", "bench_integer_loop", "bench_math_round"]
    );
    for bench in benches {
        assert_eq!(bench["iterations"], 20);
        assert_eq!(bench["warmup"], 3);
        assert_eq!(bench["samples_ms"].as_array().unwrap().len(), 20);
        let mean = bench["mean_ms"].as_f64().unwrap();
        let ns = bench["ns_per_op"].as_f64().unwrap();
        let ops = bench["ops_per_sec"].as_f64().unwrap();
        assert!(mean >= 0.0 && ns >= 0.0 && ops >= 0.0, "{bench}");
    }
    let total_ms = doc["total_ms"].as_f64().unwrap();
    assert!(total_ms < 5000.0, "JMH demo must finish under 5s, took {total_ms}ms");
}