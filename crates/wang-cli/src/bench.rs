//! Read-only machine-readable micro benchmark for one checked Wang source.
//!
//! `wang bench <PATH> [--iterations N] [--warmup N] [--json]` builds the
//! ordinary checked project graph, then runs the entry point in-process on a
//! fresh VM per sample behind a [`BufferHost`]. Wall-clock time is measured
//! around each measured run; warmup samples are executed but excluded from the
//! statistics. The benchmark itself adds no filesystem or network side effect;
//! any IO the exercised program performs is still the program's own behavior.
//!
//! Output is one versioned `wang-bench/1` document. Exit codes: 0 when every
//! sampled run exits zero, 1 for a build or runtime failure, 2 for an invalid
//! argument such as an out-of-range iteration count.

use std::path::PathBuf;
use std::time::Instant;

use serde_json::{json, Value};
use wang_core::{BufferHost, Diagnostic, Span, Vm};

const FORMAT: &str = "wang-bench/1";
const DEFAULT_ITERATIONS: u32 = 10;
const DEFAULT_WARMUP: u32 = 2;
const MAX_ITERATIONS: u32 = 1000;
const MAX_WARMUP: u32 = 100;

#[derive(Clone, Debug)]
pub struct Options {
    pub path: PathBuf,
    pub iterations: Option<u32>,
    pub warmup: Option<u32>,
    pub profile: Option<String>,
    pub json: bool,
}

fn parse_counts(options: &Options) -> Result<(u32, u32), Vec<Diagnostic>> {
    let plain = |code: &str, message: String| {
        vec![Diagnostic::error_code(None, Span::default(), code, message)]
    };
    let iterations = options.iterations.unwrap_or(DEFAULT_ITERATIONS);
    let warmup = options.warmup.unwrap_or(DEFAULT_WARMUP);
    if iterations > MAX_ITERATIONS {
        return Err(plain(
            "E_BENCH_LIMIT",
            format!("--iterations {iterations} exceeds the {MAX_ITERATIONS} sample cap"),
        ));
    }
    if warmup > MAX_WARMUP {
        return Err(plain(
            "E_BENCH_LIMIT",
            format!("--warmup {warmup} exceeds the {MAX_WARMUP} sample cap"),
        ));
    }
    Ok((iterations, warmup))
}

fn run_once(
    program: &std::sync::Arc<wang_core::checker::CheckedProject>,
    allowed: Option<&std::collections::BTreeSet<String>>,
) -> Result<(i32, f64), Vec<Diagnostic>> {
    let mut vm = Vm::new(BufferHost::new());
    vm.set_allowed_modules(allowed);
    vm.load(program.clone(), false)?;
    let start = Instant::now();
    let code = vm.run()?;
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok((code, elapsed_ms))
}

fn jmh_benches(
    program: &std::sync::Arc<wang_core::checker::CheckedProject>,
) -> Vec<String> {
    let mut names: Vec<String> = program
        .functions
        .values()
        .filter(|f| {
            f.module == program.entry
                && f.annotations.iter().any(|a| a.name == "Bench")
                && f.params.is_empty()
                && !f.is_async
                && !f.is_extern
                && f.body.is_some()
                && !f.is_specialization_template()
        })
        .map(|f| f.name.clone())
        .collect();
    names.sort();
    names
}

/// JMH-style per-function benchmark: every `@Bench` zero-argument function in
/// the entry module is warmed up and then timed independently on an in-process
/// VM. A fresh VM is loaded per benchmark so setup is excluded from the timed
/// region; each measured call is one operation. The whole document also
/// reports total elapsed time so callers can enforce a short demo budget.
fn run_jmh(
    project: &wang_core::manifest::Project,
    program: &std::sync::Arc<wang_core::checker::CheckedProject>,
    allowed: Option<&std::collections::BTreeSet<String>>,
    names: &[String],
    iterations: u32,
    warmup: u32,
    options: &Options,
) -> i32 {
    let overall = Instant::now();
    let mut rows: Vec<Value> = Vec::with_capacity(names.len());
    let mut all_ok = true;
    for name in names {
        let mut vm = Vm::new(BufferHost::new());
        vm.set_allowed_modules(allowed);
        if let Err(diagnostics) = vm.load(program.clone(), false) {
            return fail(options, diagnostics);
        }
        let mut error = None;
        for _ in 0..warmup {
            if let Err(diagnostics) = vm.run_function(program.entry, name, Vec::new()) {
                error = Some(diagnostics);
                break;
            }
        }
        if let Some(diagnostics) = error {
            return fail(options, diagnostics);
        }
        let mut samples_ns: Vec<u64> = Vec::with_capacity(iterations as usize);
        for _ in 0..iterations {
            let start = Instant::now();
            match vm.run_function(program.entry, name, Vec::new()) {
                Ok(_) => samples_ns.push(start.elapsed().as_nanos() as u64),
                Err(diagnostics) => {
                    return fail(options, diagnostics);
                }
            }
        }
        if samples_ns.is_empty() {
            all_ok = false;
            continue;
        }
        let min_ns = *samples_ns.iter().min().unwrap() as f64;
        let max_ns = *samples_ns.iter().max().unwrap() as f64;
        let mean_ns = samples_ns.iter().map(|n| *n as f64).sum::<f64>() / samples_ns.len() as f64;
        let samples_ms: Vec<f64> = samples_ns.iter().map(|n| *n as f64 / 1_000_000.0).collect();
        let ops_per_sec = if mean_ns > 0.0 { 1_000_000_000.0 / mean_ns } else { 0.0 };
        rows.push(json!({
            "name": name,
            "iterations": iterations,
            "warmup": warmup,
            "samples_ms": samples_ms,
            "min_ms": min_ns / 1_000_000.0,
            "max_ms": max_ns / 1_000_000.0,
            "mean_ms": mean_ns / 1_000_000.0,
            "ns_per_op": mean_ns,
            "ops_per_sec": ops_per_sec,
        }));
    }
    let total_ms = overall.elapsed().as_secs_f64() * 1000.0;
    let doc = json!({
        "format": FORMAT,
        "ok": all_ok,
        "status": if all_ok { "ok" } else { "nonzero-exit" },
        "mode": "jmh",
        "scope": "checked-source-vm; each @Bench zero-argument entry-module function is warmed up and timed in-process behind a BufferHost; setup excluded from timed calls; total budget evidence included",
        "path": project.root.display().to_string(),
        "profile": options.profile,
        "iterations": iterations,
        "warmup": warmup,
        "total_ms": total_ms,
        "benches": rows,
        "diagnostics": [],
    });
    print_document(doc, options.json);
    if all_ok { 0 } else { 1 }
}

fn print_document(doc: Value, compact: bool) {
    if compact {
        println!("{doc}");
    } else {
        println!("{doc:#}");
    }
}

pub fn run(options: &Options) -> i32 {
    let counts = match parse_counts(options) {
        Ok(counts) => counts,
        Err(diagnostics) => {
            let doc = json!({
                "format": FORMAT,
                "ok": false,
                "status": "invalid-argument",
                "diagnostics": crate::inspect::query_diagnostics(&diagnostics),
            });
            print_document(doc, options.json);
            return 2;
        }
    };
    let (iterations, warmup) = counts;

    let plain = |e: String| vec![Diagnostic::error_plain(e)];
    let project = match wang_core::manifest::Project::discover(&options.path) {
        Ok(project) => project,
        Err(message) => {
            return fail(options, plain(message));
        }
    };
    if let Err(message) = project.validate_profile(options.profile.as_deref()) {
        return fail(options, plain(message));
    }
    let build = match wang_core::driver::build_project(&project, options.profile.as_deref()) {
        Ok(build) => build,
        Err(diagnostics) => return fail(options, diagnostics),
    };

    let program = build.program.clone();
    let allowed = build.allowed_modules.as_ref();

    let bench_names = jmh_benches(&program);
    if !bench_names.is_empty() {
        return run_jmh(
            &project, &program, allowed, &bench_names, iterations, warmup, options,
        );
    }

    // Warmup: exercise startup and caches, but do not record the timings.
    for _ in 0..warmup {
        if let Err(diagnostics) = run_once(&program, allowed) {
            return fail(options, diagnostics);
        }
    }

    let mut samples_ms: Vec<f64> = Vec::with_capacity(iterations as usize);
    let mut exit_codes: Vec<i32> = Vec::with_capacity(iterations as usize);
    let mut runtime_error: Option<Vec<Diagnostic>> = None;

    for _ in 0..iterations {
        match run_once(&program, allowed) {
            Ok((code, elapsed_ms)) => {
                samples_ms.push(elapsed_ms);
                exit_codes.push(code);
            }
            Err(diagnostics) => {
                runtime_error = Some(diagnostics);
                break;
            }
        }
    }

    if let Some(diagnostics) = runtime_error {
        return fail(options, diagnostics);
    }

    let min_ms = samples_ms.iter().copied().fold(f64::INFINITY, f64::min);
    let max_ms = samples_ms.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mean_ms = samples_ms.iter().copied().sum::<f64>() / samples_ms.len() as f64;
    let all_zero = exit_codes.iter().all(|code| *code == 0);

    let doc = json!({
        "format": FORMAT,
        "ok": all_zero,
        "status": if all_zero { "ok" } else { "nonzero-exit" },
        "scope": "checked-source-vm; entry point executed in-process behind a BufferHost; the benchmark adds no filesystem or network side effect",
        "path": project.root.display().to_string(),
        "profile": options.profile,
        "iterations": iterations,
        "warmup": warmup,
        "samples_ms": samples_ms,
        "min_ms": min_ms,
        "max_ms": max_ms,
        "mean_ms": mean_ms,
        "exit_codes": exit_codes,
        "diagnostics": [],
    });
    print_document(doc, options.json);
    if all_zero { 0 } else { 1 }
}

fn fail(options: &Options, diagnostics: Vec<Diagnostic>) -> i32 {
    let doc = json!({
        "format": FORMAT,
        "ok": false,
        "status": "build-or-runtime-error",
        "path": options.path.display().to_string(),
        "diagnostics": crate::inspect::query_diagnostics(&diagnostics),
    });
    print_document(doc, options.json);
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_bounded_and_invalid_counts_are_rejected() {
        let base = Options {
            path: PathBuf::from("main.wang"),
            iterations: None,
            warmup: None,
            profile: None,
            json: true,
        };
        let (iterations, warmup) = parse_counts(&base).unwrap();
        assert_eq!(iterations, DEFAULT_ITERATIONS);
        assert_eq!(warmup, DEFAULT_WARMUP);

        let over_iterations = Options { iterations: Some(MAX_ITERATIONS + 1), ..base.clone() };
        assert!(parse_counts(&over_iterations).is_err());

        let over_warmup = Options { warmup: Some(MAX_WARMUP + 1), ..base.clone() };
        assert!(parse_counts(&over_warmup).is_err());

        let at_cap = Options { iterations: Some(MAX_ITERATIONS), warmup: Some(MAX_WARMUP), ..base };
        assert!(parse_counts(&at_cap).is_ok());
    }

    #[test]
    fn summary_statistics_match_samples() {
        let samples = vec![1.0f64, 2.0, 3.0];
        let min = samples.iter().copied().fold(f64::INFINITY, f64::min);
        let max = samples.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let mean = samples.iter().copied().sum::<f64>() / samples.len() as f64;
        assert_eq!(min, 1.0);
        assert_eq!(max, 3.0);
        assert_eq!(mean, 2.0);
    }

}
