//! JSONL diagnostics for one explicit, non-watching run. Watch lifecycle
//! events and the program's own stderr are not CLI diagnostics.
use std::path::Path;
use std::process::exit;

use super::{check_cli_run_source, emit_diagnostics};
use wang_core::{
    host::StdHost, interp::FreshCliFailure,
    source::Diagnostic, Vm,
};

pub(super) fn run_source(path: &Path, workspace_member: Option<&str>, args: Vec<String>, profile: Option<&str>) {
    let result = || -> Result<i32, Vec<Diagnostic>> {
        let source = check_cli_run_source(path, workspace_member, profile)
            .map_err(|error| error.into_diagnostics())?;
        Vm::<StdHost>::run_fresh_cli_run_source(source, args, |diagnostics| {
            emit_diagnostics(diagnostics, "json");
            exit(1)
        }).map_err(fresh_diagnostics)
    };
    finish(result(), "source run failed");
}

pub(super) fn run_archive(
    path: &Path, args: Vec<String>, profile: Option<&str>,
    host_policy: Option<&wang_core::manifest::ModulePolicy>,
) {
    let result = || -> Result<i32, Vec<Diagnostic>> {
        let package = wang_core::wanglib::open_fresh_cli_run_archive_diagnostics(path, profile, host_policy)?;
        Vm::<StdHost>::run_opened_cli_run_archive(package, args, |diagnostics| {
            emit_diagnostics(diagnostics, "json");
            exit(1)
        }).map_err(fresh_diagnostics)
    };
    finish(result(), "archive run failed");
}

fn fresh_diagnostics(failure: FreshCliFailure) -> Vec<Diagnostic> {
    match failure {
        FreshCliFailure::Load(diagnostics) | FreshCliFailure::Run(diagnostics) => diagnostics,
    }
}

// The VM and its loaded program leave scope before an explicit process exit.
fn finish(result: Result<i32, Vec<Diagnostic>>, fallback: &str) {
    match result {
        Ok(0) => {}
        Ok(code) => exit(code),
        Err(mut diagnostics) => {
            if diagnostics.is_empty() {
                diagnostics.push(Diagnostic::error_plain(fallback));
            }
            emit_diagnostics(&diagnostics, "json");
            // A returned error string would add a non-JSON footer in main.
            exit(1);
        }
    }
}
