//! Machine-readable execution result for `wang test --result-json`.
//!
//! Unlike the declaration-only `--list --json` manifest (`wang-tests/1`), this
//! path really loads each selected `*.test.wang` file and runs its `@Test`
//! functions on the reference VM. The single result document is written to
//! stdout; runner progress and captured test output never leak onto stdout
//! outside the JSON fields. A non-zero exit code reports build errors or
//! failed cases. Discovery/check diagnostics are serialized through the
//! same stable-sorted shape as the other read-only agent queries.
//!
//! Boundary: this is the only agent query that executes user code, and only
//! test functions through the VM entry; it does not run lifecycle hooks,
//! plugins or a program entry point. Native (`--native`) unsupported
//! classification is not covered by this flag yet.

use serde::Serialize;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Instant;

use wang_core::driver::build_project;
use wang_core::host::BufferHost;
use wang_core::manifest::Project;
use wang_core::testing::{self, SelectedTestFile};
use wang_core::value::Value as WangValue;
use wang_core::{Diagnostic, Vm};

const FORMAT: &str = "wang-tests-result/1";

#[derive(Serialize, Default, Clone, Copy)]
struct Totals {
    files: usize,
    passed: usize,
    failed: usize,
    skipped: usize,
    unsupported: usize,
    total: usize,
}

#[derive(Serialize, Default, Clone, Copy)]
struct CaseCounts {
    passed: usize,
    failed: usize,
    skipped: usize,
    unsupported: usize,
    total: usize,
}

#[derive(Serialize)]
struct CaseRow {
    name: String,
    module: usize,
    platform: Option<String>,
    status: &'static str,
    elapsed_ms: u128,
    skip_reason: Option<&'static str>,
    output: String,
    diagnostics: Vec<Value>,
}

#[derive(Serialize)]
struct ExcludedRow {
    function: String,
    module: usize,
    reason: &'static str,
}

#[derive(Serialize)]
struct FileRow {
    file: String,
    group: String,
    status: &'static str,
    counts: CaseCounts,
    cases: Vec<CaseRow>,
    excluded: Vec<ExcludedRow>,
    diagnostics: Vec<Value>,
}

fn plain(message: impl Into<String>) -> Vec<Diagnostic> {
    vec![Diagnostic::error_plain(message.into())]
}

pub fn run(
    root: &Path,
    filter: Option<&str>,
    group: Option<&str>,
    profile: Option<&str>,
    compact: bool,
) {
    let outcome = collect(root, filter, group, profile);
    let failed = match &outcome {
        Ok(doc) => doc["ok"] != json!(true),
        Err(_) => true,
    };
    let doc = outcome.unwrap_or_else(|diagnostics| failure_document(&diagnostics));
    print_document(doc, compact);
    if failed {
        std::process::exit(1);
    }
}

fn collect(
    root: &Path,
    filter: Option<&str>,
    group: Option<&str>,
    profile: Option<&str>,
) -> Result<Value, Vec<Diagnostic>> {
    let selected = testing::preflight_test_files(root, None)
        .map_err(|error| plain(error.into_message()))?;
    let selected = testing::filter_test_group(selected, group).map_err(plain)?;

    let mut files = Vec::with_capacity(selected.len());
    let mut totals = Totals { files: selected.len(), ..Totals::default() };
    let mut any_failed = false;

    for entry in selected {
        let (row, failed) = run_file(&entry, filter, profile);
        any_failed |= failed;
        totals.passed += row.counts.passed;
        totals.failed += row.counts.failed;
        totals.skipped += row.counts.skipped;
        totals.unsupported += row.counts.unsupported;
        totals.total += row.counts.total;
        files.push(row);
    }

    Ok(json!({
        "format": FORMAT,
        "ok": !any_failed,
        "host": std::env::consts::OS,
        "scope": "executed-vm-tests",
        "root": root.display().to_string(),
        "filter": filter,
        "group": group,
        "counts": totals,
        "files": files,
        "diagnostics": [],
    }))
}

fn run_file(
    entry: &SelectedTestFile,
    filter: Option<&str>,
    profile: Option<&str>,
) -> (FileRow, bool) {
    let project = match Project::discover(&entry.path) {
        Ok(project) => project,
        Err(message) => {
            let diagnostics = plain(message);
            let row = FileRow {
                file: entry.file.clone(),
                group: entry.group.clone(),
                status: "build-error",
                counts: CaseCounts::default(),
                cases: Vec::new(),
                excluded: Vec::new(),
                diagnostics: crate::inspect::query_diagnostics(&diagnostics),
            };
            return (row, true);
        }
    };
    if let Err(message) = project.validate_profile(profile) {
        let diagnostics = plain(message);
        let row = FileRow {
            file: entry.file.clone(),
            group: entry.group.clone(),
            status: "build-error",
            counts: CaseCounts::default(),
            cases: Vec::new(),
            excluded: Vec::new(),
            diagnostics: crate::inspect::query_diagnostics(&diagnostics),
        };
        return (row, true);
    }

    let build = match build_project(&project, profile) {
        Ok(build) => build,
        Err(diagnostics) => {
            let row = FileRow {
                file: entry.file.clone(),
                group: entry.group.clone(),
                status: "build-error",
                counts: CaseCounts::default(),
                cases: Vec::new(),
                excluded: Vec::new(),
                diagnostics: crate::inspect::query_diagnostics(&diagnostics),
            };
            return (row, true);
        }
    };

    let mut excluded = Vec::new();
    let cases = match testing::discover_cases(&build.program, filter, |name, module, reason| {
        excluded.push(ExcludedRow {
            function: name.to_owned(),
            module,
            reason,
        });
    }) {
        Ok(cases) => cases,
        Err(error) => {
            let diagnostics = plain(format!("{}: {error}", entry.file));
            let row = FileRow {
                file: entry.file.clone(),
                group: entry.group.clone(),
                status: "build-error",
                counts: CaseCounts::default(),
                cases: Vec::new(),
                excluded,
                diagnostics: crate::inspect::query_diagnostics(&diagnostics),
            };
            return (row, true);
        }
    };

    // Stable ordering: name first, module as the deterministic tie-break.
    let mut cases = cases;
    cases.sort_by(|a, b| (&a.name, a.module).cmp(&(&b.name, b.module)));

    let mut rows = Vec::with_capacity(cases.len());
    let mut counts = CaseCounts::default();
    let mut file_failed = false;

    for case in cases {
        let row = run_case(&build.program, build.allowed_modules.as_ref(), &case);
        match row.status {
            "pass" => counts.passed += 1,
            "fail" => {
                counts.failed += 1;
                file_failed = true;
            }
            "skip" => counts.skipped += 1,
            _ => unreachable!("case status is pass, fail or skip"),
        }
        counts.total += 1;
        rows.push(row);
    }

    let status = if file_failed { "fail" } else { "pass" };
    (
        FileRow {
            file: entry.file.clone(),
            group: entry.group.clone(),
            status,
            counts,
            cases: rows,
            excluded,
            diagnostics: Vec::new(),
        },
        file_failed,
    )
}

fn run_case(
    program: &std::sync::Arc<wang_core::checker::CheckedProject>,
    allowed: Option<&std::collections::BTreeSet<String>>,
    case: &testing::TestCase,
) -> CaseRow {
    if let Some(reason) = case.skip_reason {
        return CaseRow {
            name: case.name.clone(),
            module: case.module,
            platform: case.platform.clone(),
            status: "skip",
            elapsed_ms: 0,
            skip_reason: Some(reason),
            output: String::new(),
            diagnostics: Vec::new(),
        };
    }

    let started = Instant::now();
    let mut vm = Vm::new(BufferHost::new());
    if let Some(allowed) = allowed {
        vm.set_allowed_modules(Some(allowed));
    }
    let (passed, diagnostics) = match vm.load(program.clone(), false) {
        Ok(()) => match vm.run_function(case.module, &case.name, Vec::<WangValue>::new()) {
            Ok(_) => (true, Vec::new()),
            Err(diags) => (false, crate::inspect::query_diagnostics(&diags)),
        },
        Err(diags) => (false, crate::inspect::query_diagnostics(&diags)),
    };
    let elapsed_ms = started.elapsed().as_millis();
    let host = vm.host();
    let output = format!("{}{}", host.out, host.err);

    CaseRow {
        name: case.name.clone(),
        module: case.module,
        platform: case.platform.clone(),
        status: if passed { "pass" } else { "fail" },
        elapsed_ms,
        skip_reason: None,
        output,
        diagnostics,
    }
}

fn failure_document(diagnostics: &[Diagnostic]) -> Value {
    json!({
        "format": FORMAT,
        "ok": false,
        "host": std::env::consts::OS,
        "scope": "executed-vm-tests",
        "root": Value::Null,
        "filter": Value::Null,
        "group": Value::Null,
        "counts": Totals::default(),
        "files": [],
        "diagnostics": crate::inspect::query_diagnostics(diagnostics),
    })
}

fn print_document(doc: Value, compact: bool) {
    if compact {
        println!("{doc}");
    } else {
        println!("{doc:#}");
    }
}
