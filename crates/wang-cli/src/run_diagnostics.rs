//! JSONL diagnostics for one explicit, non-watching run. Watch lifecycle
//! events and the program's own stderr are not CLI diagnostics.
use std::path::Path;
use std::process::exit;

use super::{check_cli_run_source, emit_diagnostics};
use wang_core::{interp::FreshCliFailure, source::Diagnostic};

pub(super) fn run_source(path: &Path, workspace_member: Option<&str>, args: Vec<String>, profile: Option<&str>) {
    let result = || -> Result<i32, Vec<Diagnostic>> {
        let source = check_cli_run_source(path, workspace_member, profile)
            .map_err(|error| error.into_diagnostics())?;
        wang_core::Vm::<wang_core::host::StdHost>::run_fresh_cli_run_source(source, args, |diagnostics| {
            emit_diagnostics(diagnostics, "json");
            exit(1)
        }).map_err(fresh_diagnostics)
    };
    finish(result(), "source run failed");
}

pub(super) fn run_archive(path: &Path, args: Vec<String>) {
    let result = || -> Result<i32, Vec<Diagnostic>> {
        let bytes = std::fs::read(path)
            .map_err(|e| vec![Diagnostic::error_plain(format!("cannot read {}: {e}", path.display()))])?;
        if !bytes.starts_with(wang_core::hybrid::WBC_MAGIC) {
            return Err(vec![Diagnostic::error_plain(format!(
                "{} is not a WBC wanglib/1 archive (expected WANGWBC1); legacy WANGLIB source archives are not executable",
                path.display()
            ))]);
        }
        super::run_wbc_payload(&bytes, args).map_err(|message| vec![Diagnostic::error_plain(message)])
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
