//! Execution-mode contract for AOT, WBC interpretation and Hybrid builds.
//!
//! The final product matrix has three modes:
//!
//! * [`ExecutionMode::FullAot`] — all reachable code is compiled at build time.
//! * [`ExecutionMode::Wbc`] — the portable WBC program is the complete payload.
//! * [`ExecutionMode::Hybrid`] — build-time AOT hot code plus WBC fallback.
//!
//! Downloaded hot-update modules are always WBC-only. There is no source
//! archive fallback carrier: a build is either complete WBC, complete native
//! AOT, or a Hybrid build-time native slab with a complete WBC cold path.

use crate::hybrid::BuildReport;
use crate::wanglib::ArchiveTarget;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutionMode {
    FullAot,
    Wbc,
    Hybrid,
}

impl ExecutionMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FullAot => "full-aot",
            Self::Wbc => "wbc",
            Self::Hybrid => "hybrid-aot-wbc",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionContract {
    pub requested: ExecutionMode,
    /// WBC methods lowered into the current container.
    pub wbc_methods: usize,
    /// Signable methods that were not lowered. In the final Hybrid model these
    /// may be selected for build-time AOT; today they are unresolved/fallback.
    pub unresolved_methods: usize,
    /// Functions outside the scalar/signable mirror.
    pub skipped_functions: usize,
    /// Whether a native slab is present. Hot-update packages must never carry one.
    pub native_slab_present: bool,
    /// Hard product policy: downloaded code is WBC only.
    pub hot_update_native_allowed: bool,
    /// Apple-family interpreters must not use JIT, executable mmap or dlopen.
    pub apple_pure_interpreter_required: bool,
    /// The WBC payload is complete enough for strict release execution.
    pub wbc_complete: bool,
}

impl ExecutionContract {
    /// WBC build facts: completeness is decided by lowering coverage.
    pub fn for_mode(
        requested: ExecutionMode,
        report: &BuildReport,
        target: ArchiveTarget,
    ) -> Self {
        let unresolved_methods = report.aot_only.len();
        let skipped_functions = report.skipped_functions;
        let wbc_complete =
            unresolved_methods == 0 && skipped_functions == 0 && !report.lowered.is_empty();
        Self {
            requested,
            wbc_methods: report.lowered.len(),
            unresolved_methods,
            skipped_functions,
            native_slab_present: false,
            hot_update_native_allowed: false,
            apple_pure_interpreter_required: target == ArchiveTarget::Ios,
            wbc_complete,
        }
    }

    /// Completed WBC build facts: the `wanglib/1` WBC container carries no
    /// source archive fallback, so completeness is decided by lowering coverage.
    /// The CLI pack sidecar reports this product mode as `hybrid-aot-wbc`.
    pub fn for_wbc_build(report: &BuildReport, target: ArchiveTarget) -> Self {
        Self::for_mode(ExecutionMode::Hybrid, report, target)
    }

    pub fn full_aot() -> Self {
        Self {
            requested: ExecutionMode::FullAot,
            wbc_methods: 0,
            unresolved_methods: 0,
            skipped_functions: 0,
            native_slab_present: true,
            hot_update_native_allowed: false,
            apple_pure_interpreter_required: false,
            wbc_complete: false,
        }
    }

    /// Strict WBC release gate. Unresolved methods, skipped language constructs
    /// and native hot-update payloads are rejected.
    pub fn require_strict_wbc(&self) -> Result<(), String> {
        if !self.wbc_complete {
            return Err(format!(
                "E_WBC_INCOMPLETE: {} unresolved method(s), {} skipped function(s)",
                self.unresolved_methods, self.skipped_functions
            ));
        }
        if self.hot_update_native_allowed {
            return Err("E_EXEC_POLICY: hot-update native code is forbidden".into());
        }
        if self.native_slab_present && self.requested != ExecutionMode::FullAot {
            return Err("E_EXEC_POLICY: WBC/hot-update package cannot carry a native slab".into());
        }
        if self.wbc_methods == 0 {
            return Err("E_WBC_INCOMPLETE: package contains no lowered WBC methods".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hybrid::UnloweredFunction;

    fn report(lowered: usize, unresolved: usize, skipped: usize) -> BuildReport {
        BuildReport {
            lowered: (0..lowered).map(|i| format!("m0::f{i}")).collect(),
            aot_only: (0..unresolved)
                .map(|i| UnloweredFunction { key: format!("m0::u{i}"), reason: "test".into() })
                .collect(),
            skipped_functions: skipped,
        }
    }

    #[test]
    fn unresolved_methods_fail_strict_gate() {
        let contract = ExecutionContract::for_mode(
            ExecutionMode::Hybrid,
            &report(2, 1, 0),
            ArchiveTarget::Ios,
        );
        assert_eq!(contract.requested, ExecutionMode::Hybrid);
        assert!(contract.apple_pure_interpreter_required);
        assert!(!contract.hot_update_native_allowed);
        assert!(!contract.wbc_complete);
        assert!(contract.require_strict_wbc().is_err());
    }

    #[test]
    fn complete_wbc_report_passes_strict_gate() {
        let contract = ExecutionContract::for_mode(
            ExecutionMode::Hybrid,
            &report(3, 0, 0),
            ArchiveTarget::Android,
        );
        assert!(contract.wbc_complete);
        assert!(!contract.apple_pure_interpreter_required);
        assert_eq!(contract.require_strict_wbc(), Ok(()));
    }

    #[test]
    fn skipped_language_constructs_fail_strict_gate() {
        let contract = ExecutionContract::for_mode(
            ExecutionMode::Hybrid,
            &report(3, 0, 2),
            ArchiveTarget::Server,
        );
        assert!(contract.require_strict_wbc().is_err());
    }

    #[test]
    fn wbc_build_contract_passes_strict_gate() {
        let contract = ExecutionContract::for_wbc_build(&report(3, 0, 0), ArchiveTarget::Ios);
        assert_eq!(contract.requested, ExecutionMode::Hybrid);
        assert!(contract.wbc_complete);
        assert!(contract.apple_pure_interpreter_required);
        assert_eq!(contract.require_strict_wbc(), Ok(()));
    }

    #[test]
    fn strict_gate_rejects_empty_native_and_policy_violations() {
        let empty = ExecutionContract::for_wbc_build(&report(0, 0, 0), ArchiveTarget::Server);
        assert!(!empty.wbc_complete);
        assert!(empty.require_strict_wbc().is_err());

        let mut native = ExecutionContract::for_wbc_build(&report(2, 0, 0), ArchiveTarget::Android);
        native.native_slab_present = true;
        assert!(native.require_strict_wbc().unwrap_err().contains("native slab"));

        let mut hot_native = ExecutionContract::for_wbc_build(&report(2, 0, 0), ArchiveTarget::Android);
        hot_native.hot_update_native_allowed = true;
        assert!(hot_native.require_strict_wbc().unwrap_err().contains("E_EXEC_POLICY"));

        let full = ExecutionContract::full_aot();
        assert!(full.require_strict_wbc().is_err());
    }

    #[test]
    fn incomplete_report_keeps_wbc_contract_incomplete() {
        let contract = ExecutionContract::for_mode(
            ExecutionMode::Wbc,
            &report(1, 1, 0),
            ArchiveTarget::Server,
        );
        assert!(!contract.wbc_complete);
        assert!(contract
            .require_strict_wbc()
            .unwrap_err()
            .contains("1 unresolved method"));
    }
}
