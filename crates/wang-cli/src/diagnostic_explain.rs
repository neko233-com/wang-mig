//! Read-only diagnostic code explanation lookup (`wang explain <CODE>`).
//!
//! This registry is CLI-side and intentionally small: it only records codes
//! whose wording has been verified against their emit site. Canonical,
//! per-code help text belongs in `wang-core`; codes missing here are reported
//! as unregistered rather than guessed. The command parses nothing and never
//! runs a user program.

use serde_json::{json, Value};
use wang_core::Diagnostic;

const FORMAT: &str = "wang-explain/1";

struct Entry {
    code: &'static str,
    severity: &'static str,
    summary: &'static str,
    help: &'static str,
}

const REGISTRY: &[Entry] = &[
    Entry {
        code: "E_AST_SCOPE",
        severity: "error",
        summary: "ast query requires one existing source file",
        help: "`wang ast` parses a single explicit .wang file. Point it at a file that exists; directories and missing paths are out of scope.",
    },
    Entry {
        code: "E_AST_ENCODING",
        severity: "error",
        summary: "source is not valid UTF-8",
        help: "Re-save the file as UTF-8. The ast query addresses source ranges as UTF-8 byte offsets and cannot decode other encodings.",
    },
    Entry {
        code: "E_PAYLOAD_ENUM_DECL",
        severity: "error",
        summary: "named value enum declaration does not match the payload-enum shape",
        help: "A payload enum needs 2–16 unannotated cases, at least one unit case and one bool/int32/uint32 payload case, with a non-intrinsic name. Write payloads as explicit Case(), Case(bool), Case(int32) or Case(uint32); other payload types and integral enum values are unsupported here.",
    },
    Entry {
        code: "E_MODULE_DENIED",
        severity: "error",
        summary: "builtin module is disabled by the project module policy",
        help: "The project profile or module gate does not allow this builtin module. Allow it in the active profile configuration, or remove the import/usage that reaches it.",
    },
];

pub fn run(code: &str, compact: bool) {
    let normalized = code.trim();
    let found = REGISTRY.iter().find(|entry| entry.code == normalized);
    let failed = found.is_none();
    let doc = match found {
        Some(entry) => json!({
            "format": FORMAT,
            "ok": true,
            "registered": true,
            "code": entry.code,
            "severity": entry.severity,
            "summary": entry.summary,
            "help": entry.help,
        }),
        None => {
            let diagnostics = vec![Diagnostic::error_plain(format!(
                "diagnostic code `{normalized}` is not registered in this CLI build"
            ))];
            json!({
                "format": FORMAT,
                "ok": false,
                "registered": false,
                "code": normalized,
                "diagnostics": crate::inspect::query_diagnostics(&diagnostics),
            })
        }
    };
    print_document(doc, compact);
    if failed {
        std::process::exit(1);
    }
}

fn print_document(doc: Value, compact: bool) {
    if compact {
        println!("{doc}");
    } else {
        println!("{doc:#}");
    }
}
