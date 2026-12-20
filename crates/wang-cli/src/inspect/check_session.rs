//! Synchronous, bounded checks for one trusted local input. The protocol
//! carries no source paths, package settings, commands or program arguments.
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{json, Value};
use wang_core::driver::{Build, SourceWatchSession};
use wang_core::manifest::Project;
use wang_core::Diagnostic;

use super::{check_result, document, Input, CHECK_FORMAT};

mod workspace;
pub(crate) use workspace::bounded_source_diagnostics;

const FORMAT: &str = "wang-check-session/1";
const MAX_LINE: usize = 256; // includes LF or CRLF
const MAX_CHECKS: usize = 128;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    format: String,
    op: String,
}

struct Session {
    checker: SourceWatchSession,
    project: Option<(PathBuf, bool)>,
    // The checker's reuse proof is weak. Only keep the last success alive;
    // never read this field to answer a failed or unvalidated request.
    last_success: Option<Build>,
}

impl Session {
    fn new() -> Self {
        Self { checker: SourceWatchSession::local_only_with_body_replay(), project: None, last_success: None }
    }

    fn check(&mut self, input: &Input, ownership: super::OwnershipMode) -> Result<Value, Vec<Diagnostic>> {
        let plain = |message: String| vec![Diagnostic::error_plain(message)];
        let project = Project::discover(&input.path).map_err(plain)?;
        if project.single_file && !input.path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wang")) {
            return Err(plain("check sessions require a .wang file or package directory".into()));
        }
        let root = project.root.canonicalize().map_err(|e| plain(format!("cannot resolve project root: {e}")))?;
        let current = (root, project.single_file);
        let bound = self.project.get_or_insert_with(|| current.clone());
        if *bound != current {
            return Err(plain("check session project changed; start a new session".into()));
        }
        let profile = input.profile.as_deref();
        project.validate_profile(profile).map_err(plain)?;
        let build = self.checker.build_project(&project, profile)?;
        if build.root != bound.0 {
            return Err(plain("check session project changed during loading".into()));
        }
        let value = check_result(&build.program, ownership)?;
        self.last_success = Some(build);
        Ok(value)
    }
}

fn send(output: &mut impl Write, value: Value) -> io::Result<()> {
    writeln!(output, "{value}")?;
    output.flush()
}

#[derive(Clone, Copy)]
struct Protocol {
    format: &'static str,
    operation: &'static str,
    limit: usize,
    frame_error: &'static str,
    version_error: &'static str,
    limit_error: &'static str,
}

const CHECK_PROTOCOL: Protocol = Protocol {
    format: FORMAT, operation: "check", limit: MAX_CHECKS,
    frame_error: "E_CHECK_SESSION_FRAME", version_error: "E_CHECK_SESSION_VERSION",
    limit_error: "E_CHECK_SESSION_LIMIT",
};

const BUILD_PROTOCOL: Protocol = Protocol {
    format: "wang-build-session/1", operation: "build", limit: 8,
    frame_error: "E_NATIVE_BUILD_SESSION_FRAME", version_error: "E_NATIVE_BUILD_SESSION_VERSION",
    limit_error: "E_NATIVE_BUILD_SESSION_LIMIT",
};

fn refuse(output: &mut impl Write, format: &str, code: &str) -> io::Result<i32> {
    send(output, json!({"format":format, "ok":false, "code":code}))?;
    Ok(2)
}

pub(crate) struct Frame {
    pub(crate) ok: bool,
    pub(crate) doc: Value,
    pub(crate) log: Option<String>,
}

fn serve_frames(
    reader: impl BufRead,
    output: impl Write,
    stats: Option<&mut dyn Write>,
    check: impl FnMut(usize, bool) -> Frame,
) -> io::Result<i32> {
    serve_protocol(CHECK_PROTOCOL, reader, output, stats, check)
}

pub(crate) fn serve_build_frames(
    reader: impl BufRead,
    output: impl Write,
    build: impl FnMut(usize, bool) -> Frame,
) -> io::Result<i32> {
    serve_protocol(BUILD_PROTOCOL, reader, output, None, build)
}

fn serve_protocol(
    protocol: Protocol,
    mut reader: impl BufRead,
    mut output: impl Write,
    mut stats: Option<&mut dyn Write>,
    mut check: impl FnMut(usize, bool) -> Frame,
) -> io::Result<i32> {
    let mut status = 0;
    let mut count = 0;
    let mut line = Vec::with_capacity(MAX_LINE + 1);
    loop {
        line.clear();
        let n = reader.by_ref().take((MAX_LINE + 1) as u64).read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(status);
        }
        // Derived structs can deserialize from a JSON sequence too. Only an
        // object is a frame, with exactly one format and one operation.
        if n > MAX_LINE || line.last() != Some(&b'\n')
            || line.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{')
        {
            return refuse(&mut output, protocol.format, protocol.frame_error);
        }
        let Ok(request) = serde_json::from_slice::<Request>(&line) else {
            return refuse(&mut output, protocol.format, protocol.frame_error);
        };
        if request.format != protocol.format {
            return refuse(&mut output, protocol.format, protocol.version_error);
        }
        match request.op.as_str() {
            "quit" => return Ok(status),
            op if op == protocol.operation && count < protocol.limit => count += 1,
            op if op == protocol.operation => return refuse(&mut output, protocol.format, protocol.limit_error),
            _ => return refuse(&mut output, protocol.format, protocol.frame_error),
        }

        let frame = check(count, stats.is_some());
        if !frame.ok {
            status = 1;
        }
        send(&mut output, frame.doc)?;
        if let (Some(out), Some(line)) = (stats.as_deref_mut(), frame.log) {
            writeln!(out, "{line}")?;
        }
    }
}

fn serve(
    input: &Input,
    ownership: super::OwnershipMode,
    reader: impl BufRead,
    output: impl Write,
    stats: Option<&mut dyn Write>,
) -> io::Result<i32> {
    let mut session = Session::new();
    serve_frames(reader, output, stats, |count, trace| {
        let syntax = session.checker.parse_stats();
        let semantic = session.checker.check_stats();
        let result = session.check(input, ownership);
        let log = trace.then(|| {
            let parsed = session.checker.parse_stats();
            let checked = session.checker.check_stats();
            format!("[wang] check-session n={count} syntax_hits={} syntax_misses={} semantic_hits={} checks={}",
                parsed.hits - syntax.hits, parsed.misses - syntax.misses,
                checked.hits - semantic.hits, checked.checks - semantic.checks)
        });
        Frame { ok: result.is_ok(), doc: document(CHECK_FORMAT, result), log }
    })
}

pub(crate) fn run(input: Input, ownership: super::OwnershipMode) -> i32 {
    run_mode(input, ownership, false)
}

pub(crate) fn run_workspace(input: Input, ownership: super::OwnershipMode) -> i32 {
    run_mode(input, ownership, true)
}

fn run_mode(input: Input, ownership: super::OwnershipMode, all: bool) -> i32 {
    let trace = std::env::var("WANG_WATCH_STATS").as_deref() == Ok("1");
    let mut stderr = io::stderr();
    let stats = trace.then_some(&mut stderr as &mut dyn Write);
    let stdin = io::stdin().lock();
    let stdout = io::stdout().lock();
    let result = if all {
        workspace::serve(&input, ownership, stdin, stdout, stats)
    } else {
        serve(&input, ownership, stdin, stdout, stats)
    };
    match result {
        Ok(status) => status,
        Err(error) => {
            let _ = writeln!(stderr, "check session I/O failed: {error}");
            2
        }
    }
}

#[cfg(test)]
mod tests;
