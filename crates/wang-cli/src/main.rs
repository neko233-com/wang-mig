use std::collections::BTreeSet;
use std::io::{BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use wang_core::analysis::{AnalysisSink, AnalysisState};
use wang_core::driver::{build_project, Build, SourceWatchError, SourceWatchSession, SourceWatchSnapshot, WatchCheckStats};
use wang_core::checker::WatchBodyStats;
use wang_core::loader::ParseStats;
use wang_core::formatter::{format_source, validate_syntax};
use wang_core::host::{BufferHost, StdHost};
use wang_core::interp::LoadFailure;
use wang_core::manifest::{self, Project};
use wang_core::source::{render_diagnostics, render_diagnostics_json};
use wang_core::Vm;

#[cfg(test)]
mod library_profile_tests;
mod analysis_transport;
mod ast_query;
mod references;
mod bench;
mod refactor;
mod bundle;
mod build_plan;
mod bytemsg233;
mod hot_session;
mod archive_interface;
mod inspect;
mod native_build_session;
mod native_release_publish;
mod private_symbol_build;
mod native_test;
mod package_graph;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod module_trust;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod resource_pack;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod resource_chunk_index;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod resource_striped;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod resource_read;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod resource_partition_index;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod resource_partition_read;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod resource_partition_revision;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod resource_partition_candidate;
mod run_diagnostics;
mod run_batch_watch;
mod run_start;
mod test_list;
mod test_result;
mod diagnostic_explain;
mod layout_diff;
mod schema_diff;
mod verify_lib;
mod retention;
mod script;
mod workspace_output;
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
mod workspace_affected;
mod workspace_plan;
#[cfg(test)]
mod workspace_target_tests;

#[derive(Parser)]
#[command(
    name = "wang",
    version,
    about = "Wang: a game-first programming language with Cranelift AOT and a reference VM"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate Wang source from one explicit ByteMsg233 schema (stdout only).
    Bytemsg233 { schema: PathBuf },
    /// Run statements or an expression from -e CODE, a script file, or stdin.
    Script(script::Options),
    /// Serve a caller-trusted scalar preview over the owning process's stdin/stdout.
    HotSession {
        /// Explicitly opt in to processing trusted source snapshots over standard I/O.
        #[arg(long)]
        trusted_stdio: bool,
    },
    /// Run a Wang program with the interpreter.
    Run {
        /// File or package directory; with --workspace-member, the explicit workspace root.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Run one exact declared local-only workspace member ("." selects the root member).
        #[arg(long, conflicts_with = "watch")]
        workspace_member: Option<String>,
        /// Rebuild and re-run in-process whenever a source file changes.
        #[arg(long, short = 'w')]
        watch: bool,
        /// Watch only caller-committed batches (Windows x64 ordinary local source).
        #[arg(long, requires = "watch", conflicts_with_all = ["workspace_member", "profile"])]
        watch_batch: bool,
        /// Arguments passed to the program as `os.args()`.
        #[arg(last = true)]
        args: Vec<String>,
        /// Select a named `[modules.profiles]` entry for module gating.
        #[arg(long)]
        profile: Option<String>,
        /// Diagnostic output format: `text` (default) or `json`.
        #[arg(long, default_value = "text")]
        error_format: String,
    },
    /// Type check without running.
    Check {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Check every member of the surrounding `wang.project.toml` workspace.
        #[arg(long)]
        all: bool,
        /// Check the entry of one exact declared member of PATH (local only; "." selects the root member).
        #[arg(long, conflicts_with_all = ["all", "session"])]
        workspace_member: Option<String>,
        /// Select a named `[modules.profiles]` entry for module gating.
        #[arg(long)]
        profile: Option<String>,
        /// Diagnostic output format: `text` (default) or `json`.
        #[arg(long, default_value = "text")]
        error_format: String,
        /// Conservative single-owner ownership/borrow analysis (strict mode).
        #[arg(long, conflicts_with = "no_ownership")]
        ownership: bool,
        /// Disable the ownership/borrow analysis entirely.
        #[arg(long, conflicts_with = "ownership")]
        no_ownership: bool,
        /// Produce a single versioned document per check, including diagnostics.
        #[arg(long, conflicts_with = "error_format")]
        json: bool,
        /// Read bounded wang-check-session/1 JSON lines for a local project/workspace (no Git).
        #[arg(long, requires = "json")]
        session: bool,
        /// Check the declared affected entry closure on a fixed local workspace. Emits JSON.
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        #[arg(long, requires = "changed", conflicts_with_all = [
            "all", "workspace_member", "profile", "error_format", "ownership", "json", "session"
        ])]
        affected: bool,
        /// An existing exact workspace-relative changed file. Repeat for multiple files.
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        #[arg(long, value_name = "RELATIVE_FILE", requires = "affected")]
        changed: Vec<PathBuf>,
    },
    /// Look up a registered diagnostic code and its explanation; no source is read.
    Explain {
        /// Stable diagnostic code, for example `E_PAYLOAD_ENUM_DECL`.
        code: String,
    },
    /// Inspect logical value layouts, not VM object or C ABI sizes.
    Layout {
        #[command(flatten)]
        input: inspect::Input,
        /// Short type name or project-qualified key, e.g. m0::Vector3.
        #[arg(long = "type")]
        ty: Option<String>,
    },
    /// Compare checked symbol signatures of two checked projects; no entry is run.
    SchemaDiff {
        /// First checked project or source path.
        a: PathBuf,
        /// Second checked project or source path.
        b: PathBuf,
        /// Select a named `[modules.profiles]` entry for module gating.
        #[arg(long)]
        profile: Option<String>,
        /// Compact machine-readable output. The default is pretty JSON.
        #[arg(long)]
        json: bool,
    },
    /// Compare logical value layouts of two checked projects; no entry is run.
    LayoutDiff {
        /// First checked project or source path.
        a: PathBuf,
        /// Second checked project or source path.
        b: PathBuf,
        /// Select one type name or project-qualified key to compare.
        #[arg(long = "type")]
        ty: Option<String>,
        /// Select a named `[modules.profiles]` entry for module gating.
        #[arg(long)]
        profile: Option<String>,
        /// Compact machine-readable output. The default is pretty JSON.
        #[arg(long)]
        json: bool,
    },
    /// List checked declarations and their project-local identities.
    Symbols(inspect::Input),
    /// Parse one source file into a machine-readable AST; no check, no execution.
    Ast {
        /// Single .wang source file to parse.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Compact machine-readable output. The default is pretty JSON.
        #[arg(long)]
        json: bool,
    },
    /// List in-file declarations and spelling matches of one symbol; no check, no execution.
    References {
        /// Source file, or project directory in --project mode.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Exact symbol spelling to look up.
        #[arg(long)]
        symbol: String,
        /// Compact machine-readable output. The default is pretty JSON.
        #[arg(long)]
        json: bool,
        /// Checked-project cross-file lane over the imported file graph.
        #[arg(long)]
        project: bool,
        /// Select a named `[modules.profiles]` entry for module gating.
        #[arg(long)]
        profile: Option<String>,
    },
    /// Read-only machine-readable VM benchmark for one checked source.
    Bench {
        /// File or package directory to check and run.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Measured sample count (default 10, cap 1000).
        #[arg(long)]
        iterations: Option<u32>,
        /// Unmeasured warmup samples (default 2, cap 100).
        #[arg(long)]
        warmup: Option<u32>,
        /// Select a named `[modules.profiles]` entry for module gating.
        #[arg(long)]
        profile: Option<String>,
        /// Compact machine-readable output. The default is pretty JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect the checked local dependency graph and consumed lock hashes.
    PackageGraph(package_graph::Options),
    /// Manage explicitly approved exact offline releases for this Windows account.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    Module {
        #[command(subcommand)]
        command: module_trust::Command,
    },
    /// Plan declared local workspace dependencies without building or resolving packages.
    WorkspacePlan {
        /// Directory containing the exact wang.project.toml.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Inspect a named module profile independently in every member.
        #[arg(long)]
        profile: Option<String>,
        /// Prioritize declared test targets for an exact workspace-relative file (repeatable).
        #[arg(long, value_name = "RELATIVE_FILE")]
        changed: Vec<PathBuf>,
    },
    /// Prepare a digest-pinned local resource snapshot; does not build code.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ResourcePack(resource_pack::Options),
    /// Read a verified byte range from one explicitly pinned resource snapshot.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ResourceRead(resource_read::Options),
    /// Install one immutable ordinary chunk sidecar for an independently pinned shard.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ResourceChunkIndex(resource_chunk_index::Options),
    /// Seal one ordinary striped asset from an exact ordered plan; does not activate it.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ResourceStripedPack(resource_striped::PackOptions),
    /// Read an ordinary striped asset by independently approved receipt digest.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ResourceStripedRead(resource_striped::ReadOptions),
    /// Enroll one exact pinned immutable resource partition index.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ResourcePartitionIndex(resource_partition_index::Options),
    /// Read one verified byte range from an explicitly pinned partition index.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ResourcePartitionRead(resource_partition_read::Options),
    /// Publish one existing pinned resource partition candidate without activation.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ResourcePartitionRevision(resource_partition_revision::Options),
    /// Export an encoded candidate from an existing parent and selected receipt.
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    ResourcePartitionCandidate(resource_partition_candidate::Options),
    /// Inspect explicitly stable public symbols from checked, locked source.
    StableSymbols {
        #[command(flatten)]
        input: inspect::Input,
        /// Independently verify an archive against this authorized local source project.
        #[arg(long)]
        verify_source: Option<PathBuf>,
    },
    /// Inspect typed statement control flow (not executable bytecode).
    Ir(inspect::Input),
    /// Report compiler contracts and their implementation limits.
    Capabilities {
        #[arg(long)]
        json: bool,
    },
    /// Inspect a symbol in a stdin buffer at a zero-based UTF-16 offset.
    Editor {
        #[arg(long)]
        offset: usize,
        /// Validate a local rename without modifying the file.
        #[arg(long)]
        rename: Option<String>,
    },
    /// Prepare a read-only semantic source edit plan for an agent.
    Refactor {
        #[command(subcommand)]
        command: refactor::Command,
    },
    /// Format Wang sources in place. Use `--check` to verify without writing.
    Format {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Only report files that would change; does not write.
        #[arg(long)]
        check: bool,
    },
    /// Build a native AOT executable with the Cranelift backend.
    /// The hot-plugin host is embedded by default; `--no-plugins` removes it
    /// for maximum gateway performance.
    BuildBin {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Output directory.
        #[arg(long, short = 'o')]
        out: Option<PathBuf>,
        /// Packaging profile: server (default) or app (Windows x64 native GUI subsystem).
        /// Use `build-lib` or `build --mode lib` for libraries.
        #[arg(long, default_value = "server")]
        mode: String,
        /// VM runtime executable to wrap. Defaults to the running wang binary.
        #[arg(long)]
        runtime: Option<PathBuf>,
        /// Explicit shorthand for --backend vm.
        #[arg(long, conflicts_with = "backend")]
        vm: bool,
        /// Compile without the hot-plugin host for maximum AOT performance.
        #[arg(long)]
        no_plugins: bool,
        /// Opt in to private local COFF labels (standalone Win64 MSVC server/app with --no-plugins only).
        #[arg(long, requires = "no_plugins", conflicts_with_all = [
            "runtime", "vm", "target", "fast_compile", "incremental", "session", "publish_new", "prune"
        ])]
        private_symbols: bool,
        /// Target name or triple (for example windows, x86_64-pc-windows-msvc,
        /// x86_64-unknown-linux-gnu). Win64 MSVC uses the embedded in-tree PE
        /// linker on every host (macOS/Linux/Windows) without a Windows SDK.
        #[arg(long)]
        target: Option<String>,
        /// Select native (default, no fallback) or vm (interpreter bundle).
        #[arg(long)]
        backend: Option<String>,
        /// Disable Cranelift optimizations for faster compilation (slower runtime).
        #[arg(long)]
        fast_compile: bool,
        /// Reuse a verified local object (Win64 MSVC native self-link only, with --no-plugins).
        #[arg(long)]
        incremental: bool,
        /// Read bounded build frames for one local Win64 package, with --no-plugins and a new --out.
        #[arg(long)]
        session: bool,
        /// Publish a fresh Win64 server or app generation with --no-plugins and a new direct-child --out.
        #[arg(long)]
        publish_new: bool,
        /// Exclude native module stems or builtin namespaces, or pkg:KEY for the exact
        /// direct dependency's own files. Other packages remain. Never falls back to VM.
        #[arg(long, value_delimiter = ',')]
        prune: Vec<String>,
        /// Select a named `[modules.profiles]` entry for module gating.
        #[arg(long)]
        profile: Option<String>,
        /// Explicit absolute local Wang Bool field selector for @DeriveText (cold Win64 AOT only).
        #[arg(long, requires_all = ["derive_selector_sha256", "no_plugins"], conflicts_with_all = [
            "runtime", "vm", "target", "fast_compile", "incremental", "session", "publish_new", "prune", "private_symbols"
        ])]
        derive_selector: Option<PathBuf>,
        /// Expected lowercase SHA-256 of the exact selector source bytes.
        #[arg(long, requires = "derive_selector")]
        derive_selector_sha256: Option<String>,
    },
    /// Build a hot-reloadable `.wanglib`. Format 2 (default) = Hybrid AOT/WangLib
    /// final hot-update container (container format v2, `WANGLIB\x02`), not a
    /// "second generation" scheme. Format 1 = deprecated legacy source archive.
    BuildLib {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Output file or directory. Defaults to `build/<name>.wanglib`.
        #[arg(long, short = 'o')]
        out: Option<PathBuf>,
        /// Deployment target recorded in the archive: server, android or ios.
        #[arg(long, default_value = "server")]
        target: String,
        /// Include independently verifiable source claims (server only; no build hooks).
        #[arg(long)]
        provenance: bool,
        /// Archive format: 2 = default Hybrid AOT/WangLib container v2 (`WANGLIB\x02`,
        /// final hot-update format); 1 = deprecated legacy source archive (`WANGLIB\x01`).
        #[arg(long, default_value = "2")]
        format: String,
    },
    /// Compare ordinary .wanglib bytes against a fresh local-only check; no hooks or execution.
    VerifyLib(verify_lib::Options),
    /// Check an ordinary archive and report its local typed scalar interface; never run it.
    ArchiveInterface(archive_interface::Options),
    /// Build with Cranelift or generate an experimental WebAssembly bundle.
    Build {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// `native` (host Cranelift, no VM fallback), `wasm`, or a native target
        /// name/triple such as `windows` or `x86_64-pc-windows-msvc`.
        #[arg(long, default_value = "native")]
        target: String,
        /// Output directory.
        #[arg(long, short = 'o')]
        out: Option<PathBuf>,
        /// Packaging profile: server, app (Windows x64 native GUI subsystem) or lib.
        #[arg(long, default_value = "server")]
        mode: String,
        /// Compile without the hot-plugin host for maximum AOT performance.
        #[arg(long)]
        no_plugins: bool,
        /// Build every member of the surrounding `wang.project.toml` workspace.
        #[arg(long)]
        all: bool,
        /// Report checked local workspace routing without building (requires --all and --out).
        #[arg(long)]
        plan: bool,
        /// Select a named `[modules.profiles]` entry for module gating.
        #[arg(long)]
        profile: Option<String>,
        /// Diagnostic output format: `text` (default) or `json`.
        #[arg(long, default_value = "text")]
        error_format: String,
        /// Archive format for `--mode lib`: 2 = default Hybrid AOT/WangLib container v2
        /// (`WANGLIB\x02`, final hot-update format); 1 = deprecated legacy source archive.
        /// Ignored by bin/server/app builds unless explicitly passed.
        #[arg(long)]
        format: Option<String>,
    },
    /// Run a Wang program under the instrumented function profiler.
    Pprof {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Number of functions to print (0 = all).
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Emit JSON instead of a table.
        #[arg(long)]
        json: bool,
        /// Record one invocation out of `1/rate` (1.0 = every call; 0.2 = one
        /// in five). Cuts recursive-hot-path overhead at the cost of counts.
        #[arg(long, default_value_t = 1.0)]
        sample_rate: f64,
    },
    /// Online analysis: heap, live stack, function profile and runtime status.
    Analysis {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Keep a TCP NDJSON endpoint open while/after the program runs.
        /// Each request is at most 4096 wire bytes, including any newline.
        #[arg(long)]
        serve: bool,
        /// TCP address for `--serve`.
        #[arg(long, default_value = "127.0.0.1:19999")]
        addr: String,
        /// Seconds to keep the server alive after the program exits (0 = close).
        #[arg(long, default_value_t = 30)]
        idle_timeout: u64,
        /// Number of functions to print in report mode (0 = all).
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Emit a single JSON document instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Run `@Test` annotated functions in parallel.
    Test {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Select a group (file stem or subtree relative to PATH).
        #[arg(long)]
        group: Option<String>,
        /// List group paths without executing any tests or lifecycle hooks.
        #[arg(long, conflicts_with_all = ["filter", "strict"])]
        list_groups: bool,
        /// List checked test functions as JSON, without hooks or execution.
        #[arg(long, conflicts_with_all = ["list_groups", "strict", "quiet", "verbose", "native", "jobs"])]
        list: bool,
        /// Compact output for --list.
        #[arg(long, requires = "list")]
        json: bool,
        /// Reject empty runs and unsupported native files.
        #[arg(long)]
        strict: bool,
        /// Only print failures and the final summary.
        #[arg(long, short = 'q', conflicts_with = "verbose")]
        quiet: bool,
        /// Only run tests whose name contains this substring.
        filter: Option<String>,
        /// Number of parallel test workers.
        #[arg(long, short = 'j', default_value_t = 4)]
        jobs: usize,
        /// Print captured output for passing tests too.
        #[arg(long, short = 'v')]
        verbose: bool,
        /// Test one exact declared member of PATH (local VM only; "." selects the root member).
        #[arg(long, conflicts_with_all = ["all", "native", "list_groups", "jobs"])]
        workspace_member: Option<String>,
        /// Test every member of the surrounding `wang.project.toml` workspace.
        #[arg(long)]
        all: bool,
        /// Run `*.test.wang` through a native AOT binary; unsupported
        /// constructs are counted as unsupported, not failures.
        #[arg(long)]
        native: bool,
        /// Win64 native tests only: override the 60-second execution limit per file, excluding queue and AOT.
        #[arg(long, requires = "native", conflicts_with_all = ["list", "list_groups"],
            hide = !cfg!(all(windows, target_arch = "x86_64")))]
        native_timeout_ms: Option<std::num::NonZeroU64>,
        /// Native tests only: reuse AOT-compiled test executables from DIR keyed by source inputs, compiler identity, filter and profile.
        #[arg(long, requires = "native", conflicts_with_all = ["list", "list_groups"])]
        native_cache_dir: Option<PathBuf>,
        /// Select a named `[modules.profiles]` entry for module gating.
        #[arg(long)]
        profile: Option<String>,
        /// Emit one executed-test result document (`wang-tests-result/1`) to
        /// stdout. The existing `--json` flag only lists declarations; this
        /// flag really runs the selected test functions on the VM.
        #[arg(long, conflicts_with_all = ["list", "list_groups", "native", "workspace_member", "all"])]
        result_json: bool,
    },
    /// Run a task from wang.tasks.toml (Taskfile-style CI shortcuts).
    Task {
        /// Task name; omit to list tasks.
        name: Option<String>,
        /// Extra arguments appended to commands via `{{args}}`.
        #[arg(last = true)]
        args: Vec<String>,
        #[arg(long)]
        list: bool,
    },
    /// Create a new package.
    New {
        path: PathBuf,
        #[arg(long)]
        lib: bool,
        /// Template: default, plugin (hot reload), or extension (language methods).
        #[arg(long)]
        template: Option<String>,
    },
    /// Scaffold a package into an existing directory (keeps `.git` and other
    /// files already there; `wang new` insists on an empty path).
    Init {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        lib: bool,
        /// Template: default, plugin (hot reload), or extension (language methods).
        #[arg(long)]
        template: Option<String>,
    },
    /// List native targets and toolchain selection without probing installed SDKs.
    Targets {
        #[arg(long)]
        json: bool,
    },
    /// Resolve Git dependencies.
    Get {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Refresh legacy root lock revisions to the current tag/branch tip.
        #[arg(long)]
        update: bool,
        /// Install one direct git_package source at its exact named-ref commit.
        #[arg(long, value_name = "ALIAS", requires = "commit", conflicts_with = "update")]
        install: Option<String>,
        /// Full expected commit ID; never request a lock pin update.
        #[arg(long, value_name = "FULL_COMMIT", requires = "install")]
        commit: Option<String>,
    },
    /// Add a git tag dependency to wang.toml.
    Add {
        name: String,
        #[arg(long)]
        git: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        path: Option<String>,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Remove build artifacts.
    Clean {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Generate and run container workflows through Docker.
    Docker {
        #[command(subcommand)]
        action: DockerAction,
    },
    /// Print version information.
    Version,
}

#[derive(Subcommand)]
enum DockerAction {
    /// Write a multi-stage Dockerfile and .dockerignore for this package.
    Init {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Alpine-based runtime image used in the Dockerfile.
        #[arg(long, default_value = "alpine:3.20")]
        runtime: String,
    },
    /// Build the package image with `docker build`.
    Build {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Image tag.
        #[arg(long, short = 't', default_value = "wang-app:latest")]
        tag: String,
    },
    /// Run the package image with `docker run`.
    Run {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Image tag.
        #[arg(long, short = 't', default_value = "wang-app:latest")]
        tag: String,
        /// Arguments passed to the program.
        #[arg(last = true)]
        args: Vec<String>,
    },
}

fn main() {
    match bundle::embedded_payload() {
        Ok(Some(payload)) => {
            let args = std::env::args().skip(1).collect();
            if let Err(error) = run_embedded(&payload, args) {
                eprintln!("[wang-bin] {}", error);
                exit(1);
            }
            return;
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("[wang-bin] {}", error);
            exit(1);
        }
    }

    let cli = Cli::parse();
    let result = match cli.command {
        Command::Script(options) => exit(script::run(options)),
        Command::HotSession { trusted_stdio } => exit(hot_session::run(trusted_stdio)),
        Command::Run { path, workspace_member, watch, watch_batch, args, profile, error_format } => {
            if watch_batch {
                run_batch_watch::run(&path, args, &error_format)
            } else {
                cmd_run(&path, workspace_member.as_deref(), watch, args, profile.as_deref(), &error_format)
            }
        }
        Command::Check {
            path, all, workspace_member, profile, error_format, ownership, no_ownership, json, session,
            #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
            affected,
            #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
            changed,
        } => {
            let ownership = ownership_mode(ownership, no_ownership);
            #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
            if affected {
                exit(workspace_affected::run(&path, &changed));
            }
            if let Some(member) = workspace_member {
                let result = cmd_check_member(&path, &member, profile.as_deref(), &error_format, ownership, json);
                if let Err(message) = result {
                    eprintln!("{message}");
                    exit(1);
                }
                return;
            }
            if session {
                let input = inspect::Input { path, profile, json };
                if all {
                    exit(inspect::check_session::run_workspace(input, ownership));
                }
                exit(inspect::check_session::run(input, ownership));
            }
            if all && json {
                // Only an explicit editor session opts into the workspace
                // envelope. Keep Clap's usual --all/--json refusal otherwise.
                let _ = <Cli as clap::CommandFactory>::command()
                    .mut_subcommand("check", |cmd| cmd.mut_arg("json", |arg| arg.conflicts_with("all")))
                    .get_matches();
                unreachable!("Clap rejects a non-session --all --json invocation");
            }
            if json {
                inspect::query(inspect::Input { path, profile, json }, inspect::View::Check(ownership));
                return;
            }
            cmd_check(&path, all, profile.as_deref(), &error_format, ownership)
        }
        Command::Layout { input, ty } => return inspect::query(input, inspect::View::Layout(ty)),
        Command::LayoutDiff { a, b, ty, profile, json } => {
            exit(layout_diff::run(&layout_diff::Options { a, b, ty, profile, json }))
        }
        Command::SchemaDiff { a, b, profile, json } => {
            exit(schema_diff::run(&schema_diff::Options { a, b, profile, json }))
        }
        Command::Symbols(input) => return inspect::query(input, inspect::View::Symbols),
        Command::Ast { path, json } => {
            return ast_query::run(ast_query::Options { path, json })
        }
        Command::References { path, symbol, json, project, profile } => {
            return references::run(references::Options { path, symbol, json, project, profile })
        }
        Command::Bench { path, iterations, warmup, profile, json } => {
            exit(bench::run(&bench::Options { path, iterations, warmup, profile, json }))
        }
        Command::Explain { code } => {
            diagnostic_explain::run(&code, false);
            Ok(())
        }
        Command::PackageGraph(input) => return package_graph::run(input),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        Command::Module { command } => exit(module_trust::run(command)),
        Command::WorkspacePlan { path, profile, changed } =>
            exit(workspace_plan::run(&path, profile.as_deref(), &changed)),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        Command::ResourcePack(input) => resource_pack::run(input),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        Command::ResourceRead(input) => resource_read::run(input),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        Command::ResourceChunkIndex(input) => resource_chunk_index::run(input),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        Command::ResourceStripedPack(input) => resource_striped::run_pack(input),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        Command::ResourceStripedRead(input) => resource_striped::run_read(input),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        Command::ResourcePartitionIndex(input) => resource_partition_index::run(input),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        Command::ResourcePartitionRead(input) => resource_partition_read::run(input),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        Command::ResourcePartitionRevision(input) => resource_partition_revision::run(input),
        #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
        Command::ResourcePartitionCandidate(input) => resource_partition_candidate::run(input),
        Command::StableSymbols { input, verify_source } => {
            return inspect::query(input, inspect::View::StableSymbols(verify_source))
        }
        Command::Ir(input) => return inspect::query(input, inspect::View::Ir),
        Command::Capabilities { json } => return inspect::capabilities(json),
        Command::Editor { offset, rename } => (|| -> Result<(), String> {
            let text = std::io::read_to_string(std::io::stdin()).map_err(|e| e.to_string())?;
            let index = wang_core::editor::Index::new(&text)?;
            let symbol = index.query(offset, rename.as_deref())?;
            println!("{}\t{}\t{}", symbol.kind, symbol.name, symbol.offsets.iter()
                .map(usize::to_string).collect::<Vec<_>>().join("\t"));
            Ok(())
        })(),
        Command::Refactor { command } => exit(refactor::run(command)),
        Command::Format { path, check } => cmd_format(&path, check),
        Command::Bytemsg233 { schema } => bytemsg233::run(&schema),
        Command::BuildBin { path, out, mode, backend, profile, private_symbols: true, .. } =>
            private_symbol_build::run(&path, out.as_deref(), &mode, backend.as_deref(), profile.as_deref()),
        Command::BuildBin {
            path,
            out,
            mode,
            runtime,
            vm,
            no_plugins,
            private_symbols: false,
            target,
            backend,
            fast_compile,
            incremental,
            session,
            publish_new,
            prune,
            profile,
            derive_selector,
            derive_selector_sha256,
        } => {
            if publish_new {
                let defaults = no_plugins && !session && !vm && runtime.is_none()
                    && target.is_none() && backend.is_none()
                    && !fast_compile && !incremental && prune.is_empty() && profile.is_none();
                exit(native_release_publish::run(&path, out.as_deref(), &mode, defaults));
            }
            if session {
                if !no_plugins || vm || runtime.is_some() || target.is_some() || backend.is_some()
                    || !mode.eq_ignore_ascii_case("server") || fast_compile || incremental || !prune.is_empty()
                {
                    exit(native_build_session::unsupported());
                }
                exit(native_build_session::run(&path, out.as_deref(), profile.as_deref()));
            }
            cmd_build_bin(
                &path,
                out.as_deref(),
                &mode,
                runtime.as_deref(),
                vm,
                !no_plugins,
                target.as_deref(),
                backend.as_deref(),
                fast_compile,
                incremental,
                &prune,
                profile.as_deref(),
                derive_selector.as_deref().zip(derive_selector_sha256.as_deref()),
            )
        }
        Command::VerifyLib(options) => exit(verify_lib::run(options)),
        Command::ArchiveInterface(options) => exit(archive_interface::run(options)),
        Command::BuildLib { path, out, target, provenance, format } => {
            cmd_build_lib(&path, out.as_deref(), &target, provenance, &format)
        }
        Command::Build {
            path,
            target,
            out,
            mode,
            no_plugins,
            all,
            plan,
            profile,
            error_format,
            format,
        } => {
            if plan {
                exit(build_plan::run(
                    &path, &target, out.as_deref(), &mode, !no_plugins, all, profile.as_deref(),
                ));
            }
            cmd_build(
                &path,
                &target,
                out.as_deref(),
                &mode,
                !no_plugins,
                all,
                profile.as_deref(),
                &error_format,
                format.as_deref(),
            )
        }
        Command::Pprof { path, top, json, sample_rate } => {
            cmd_pprof(&path, top, json, sample_rate)
        }
        Command::Analysis {
            path,
            serve,
            addr,
            idle_timeout,
            top,
            json,
        } => cmd_analysis(&path, serve, &addr, idle_timeout, top, json),
        Command::Test {
            path, workspace_member: Some(member), filter, group, profile, list, json,
            verbose, quiet, strict, ..
        } => {
            let prepared = wang_core::testing::prepare_member_tests(
                &path, &member, profile.as_deref(), group.as_deref(), filter.as_deref(),
            );
            if list {
                test_list::query_member(member, prepared, json);
                Ok(())
            } else {
                prepared.and_then(|tests| tests.run(verbose, wang_core::testing::TestOptions {
                    strict, quiet, ..Default::default()
                }))
            }
        }
        Command::Test { path, filter, group, profile, list: true, json, all, .. } => {
            if all {
                test_list::query_workspace(&path, filter.as_deref(), group.as_deref(), profile.as_deref(), json);
            } else {
                test_list::query(&path, filter.as_deref(), group.as_deref(), profile.as_deref(), json);
            }
            Ok(())
        }
        Command::Test {
            path, filter, group, profile, result_json: true, ..
        } => {
            test_result::run(
                &path,
                filter.as_deref(),
                group.as_deref(),
                profile.as_deref(),
                false,
            );
            Ok(())
        }
        Command::Test {
            path, filter, jobs, verbose, all, native, profile,
            group, list_groups, strict, quiet, native_timeout_ms, native_cache_dir, ..
        } => cmd_test(
            &path, filter.as_deref(), jobs, verbose, all, native, list_groups,
            native_timeout_ms.map(|ms| Duration::from_millis(ms.get())),
            native_cache_dir.as_deref(),
            wang_core::testing::TestOptions {
                group: group.as_deref(), strict, quiet, profile: profile.as_deref(),
            },
        ),
        Command::Task { name, args, list } => cmd_task(&path_of("."), name.as_deref(), &args, list),
        Command::New { path, lib, template } => cmd_new(&path, lib, template.as_deref()),
        Command::Init { path, lib, template } => cmd_init(&path, lib, template.as_deref()),
        Command::Targets { json } => cmd_targets(json),
        Command::Get { path, update, install, commit } => match (install.as_deref(), commit.as_deref()) {
            (Some(alias), Some(commit)) => cmd_install_git_member(&path, alias, commit),
            (None, None) => cmd_get(&path, update),
            _ => Err("--install and --commit must be used together".into()),
        },
        Command::Add {
            name,
            git,
            tag,
            path,
            project,
        } => cmd_add(&project, &name, git, tag, path),
        Command::Clean { path } => cmd_clean(&path),
        Command::Docker { action } => match action {
            DockerAction::Init { path, runtime } => cmd_docker_init(&path, &runtime),
            DockerAction::Build { path, tag } => cmd_docker_build(&path, &tag),
            DockerAction::Run { path, tag, args } => cmd_docker_run(&path, &tag, &args),
        },
        Command::Version => {
            println!("wang {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
    };
    if let Err(message) = result {
        eprintln!("{}", message);
        exit(1);
    }
}

fn path_of(path: &str) -> PathBuf {
    PathBuf::from(path)
}

fn print_diagnostics(diags: &[wang_core::Diagnostic]) {
    eprint!("{}", render_diagnostics(diags));
}

fn emit_diagnostics(diags: &[wang_core::Diagnostic], error_format: &str) {
    if error_format == "json" {
        eprintln!("{}", render_diagnostics_json(diags));
    } else {
        print_diagnostics(diags);
    }
}

fn compile(path: &Path) -> Result<Build, ()> {
    compile_with(path, None)
}

fn compile_with(path: &Path, module_profile: Option<&str>) -> Result<Build, ()> {
    compile_with_cache(path, module_profile, None)
}

fn compile_with_cache(
    path: &Path,
    module_profile: Option<&str>,
    session: Option<&mut SourceWatchSession>,
) -> Result<Build, ()> {
    if let Some(session) = session {
        return session.build_path(path, module_profile).map_err(|error| match error {
            SourceWatchError::Setup(message) => eprintln!("{message}"),
            SourceWatchError::Checked(diags) => print_diagnostics(&diags),
        });
    }
    let project = Project::discover(path).map_err(|e| eprintln!("{e}"))?;
    validate_profile(&project, module_profile).map_err(|e| eprintln!("{e}"))?;
    build_project(&project, module_profile).map_err(|diags| print_diagnostics(&diags))
}

fn withdraw_unconsumed_source_offer(slot: &wang_core::interp::ReloadSlot) {
    // A VM that already took the offer owns its installation. Do not hold
    // the mailbox while dropping the program that no longer needs publishing.
    let pending = slot.lock().ok().and_then(|mut pending| pending.take());
    drop(pending);
}

fn refuse_superseded_source_offer(
    slot: &wang_core::interp::ReloadSlot,
    queued: &mut Option<SourceWatchSnapshot>,
    checked: &SourceWatchSnapshot,
    after_check: &SourceWatchSnapshot,
) -> bool {
    if !checked.confirmed_byte_change(after_check, None) {
        return false;
    }
    // Do not invalidate an earlier pending program that still matches the
    // bytes just observed (for example, an edit reverted while checking).
    if queued.as_ref().is_some_and(|offer| offer.confirmed_byte_change(after_check, None)) {
        withdraw_unconsumed_source_offer(slot);
        *queued = None;
    }
    true
}

#[cfg(test)]
#[test]
fn source_offer_changed_during_check_is_not_published_or_allowed_to_evict_the_current_offer() {
    let root = std::env::temp_dir().join(format!(
        "wang-checked-offer-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
    ));
    std::fs::create_dir(&root).unwrap();
    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0.join("tiny.wang"));
            let _ = std::fs::remove_dir(&self.0);
        }
    }
    let scope = Fixture(root);
    let file = scope.0.join("tiny.wang");
    let observe = |byte: &[u8]| {
        std::fs::write(&file, byte).unwrap();
        SourceWatchSnapshot::capture(std::slice::from_ref(&file))
    };
    let mut queued = Some(observe(b"b"));
    let checked = observe(b"c");
    let vm = Vm::new(StdHost::with_args(Vec::new()));
    let slot = vm.reload_slot();
    let valid = wang_core::driver::build_sources(
        "main.wang", &[("main.wang".into(), "fn main() {}".into())],
    ).unwrap();
    Vm::<StdHost>::publish_source_reload(&slot, valid, None);

    let reverted = observe(b"b");
    assert!(refuse_superseded_source_offer(&slot, &mut queued, &checked, &reverted));
    assert!(queued.is_some() && slot.lock().unwrap().is_some());
    std::fs::remove_file(&file).unwrap();
    assert!(!refuse_superseded_source_offer(&slot, &mut queued, &checked, &checked.recapture()));
    let later = observe(b"d");
    assert!(refuse_superseded_source_offer(&slot, &mut queued, &checked, &later));
    assert!(queued.is_none() && slot.lock().unwrap().is_none());
    let rechecked = observe(b"c");
    assert!(!refuse_superseded_source_offer(&slot, &mut queued, &checked, &rechecked));
}

fn validate_profile(project: &Project, profile: Option<&str>) -> Result<(), String> {
    project.validate_profile(profile)
}

fn check_cli_run_source(
    path: &Path, workspace_member: Option<&str>, profile: Option<&str>,
) -> Result<wang_core::driver::FreshCliRunSource, wang_core::driver::FreshCliRunBuildError> {
    match workspace_member {
        Some(member) => wang_core::driver::build_fresh_cli_run_workspace_member(path, member, profile),
        None => wang_core::driver::build_fresh_cli_run_source(path, profile),
    }
}

fn cmd_run(
    path: &Path,
    workspace_member: Option<&str>,
    watch: bool,
    args: Vec<String>,
    module_profile: Option<&str>,
    error_format: &str,
) -> Result<(), String> {
    if watch && workspace_member.is_some() {
        return Err("--workspace-member cannot be combined with --watch".into());
    }
    if workspace_member.is_none() && path.extension().and_then(|e| e.to_str()) == Some("wanglib") {
        if !watch && error_format == "json" {
            let host_policy = Project::discover(path)
                .ok()
                .filter(|project| !project.manifest.modules.is_default())
                .map(|project| project.manifest.modules);
            run_diagnostics::run_archive(path, args, module_profile, host_policy.as_ref());
            return Ok(());
        }
        return cmd_run_lib(path, watch, args, module_profile);
    }
    if !watch && error_format == "json" {
        run_diagnostics::run_source(path, workspace_member, args, module_profile);
        return Ok(());
    }
    if !watch {
        use wang_core::driver::FreshCliRunBuildError;
        let source = check_cli_run_source(path, workspace_member, module_profile)
            .map_err(|error| {
                match error {
                    FreshCliRunBuildError::Setup(message) => eprintln!("{message}"),
                    FreshCliRunBuildError::Checked(diagnostics) => print_diagnostics(&diagnostics),
                }
                "build failed".to_string()
            })?;
        return finish_fresh_vm_once(
            Vm::<StdHost>::run_fresh_cli_run_source(source, args, |diagnostics| {
                emit_diagnostics(diagnostics, error_format);
                exit(1)
            }),
            |diags| {
                emit_diagnostics(&diags, error_format);
                "runtime error".to_string()
            },
        );
    }
    let mut session = watch.then(|| match std::env::var("WANG_WATCH_BODY_REUSE").as_deref() {
        Ok("1") => SourceWatchSession::with_body_replay(true),
        Ok("0") => SourceWatchSession::with_body_replay(false),
        _ => SourceWatchSession::default(),
    });
    let first_build = compile_with_cache(path, module_profile, session.as_mut())
        .map_err(|_| "build failed".to_string())?;
    if watch && first_build.program.uses_channel_pair_select() {
        return Err("Channel.Select does not support hot reload (--watch)".into());
    }
    if watch && first_build.program.uses_deadline_tasks() {
        return Err("Task.AfterMs does not support hot reload (--watch)".into());
    }
    if watch && first_build.program.uses_resumable_tasks() {
        return Err("Task.LaunchResumable does not support hot reload (--watch)".into());
    }
    let mut vm = Vm::new(StdHost::with_args(args));
    let startup = run_start::load_source(&mut vm, first_build, session).map_err(|diags| {
        emit_diagnostics(&diags, error_format);
        "runtime error".to_string()
    })?;
    if let Some(run_start::Watch {
        mut session, mut checked_watch_paths, mut last_snapshot, file_count,
    }) = startup {
        let slot = vm.reload_slot();
        let watch_path = path.to_path_buf();
        let profile_owned = module_profile.map(|s| s.to_string());
        let feedback_json = error_format == "json";
        let trace_stats = std::env::var("WANG_WATCH_STATS").as_deref() == Ok("1");
        if trace_stats {
            trace_source_watch("initial", ParseStats::default(), session.parse_stats(), true);
            trace_source_watch_check("initial", WatchCheckStats::default(), session.check_stats(), true);
            if let Some(stats) = session.body_stats() {
                trace_source_watch_bodies("initial", WatchBodyStats::default(), stats);
            }
        }
        eprintln!(
            "[wang] watching {} file(s); press Ctrl+C to stop",
            file_count
        );
        std::thread::spawn(move || {
            // The last attempt can record unavailable/failed reads. Only a
            // checked offer's separate snapshot describes its queued bytes.
            let mut offered: Option<SourceWatchSnapshot> = None;
            let mut retry_discarded_check = false;
            let mut next_attempt = feedback_json.then(wang_core::interp::SourceWatchAttempt::first);
            loop {
                std::thread::sleep(Duration::from_millis(200));
                let latest = last_snapshot.recapture();
                // A rejected build must be checked again even if the source
                // reverts to that build's exact bytes before the next poll.
                if !std::mem::take(&mut retry_discarded_check) && latest == last_snapshot {
                    continue;
                }
                if offered.as_ref().is_some_and(|queued| {
                    queued.confirmed_byte_change(&latest, None)
                }) {
                    withdraw_unconsumed_source_offer(&slot);
                    offered = None;
                }
                let attempt = next_attempt;
                next_attempt = attempt.and_then(wang_core::interp::SourceWatchAttempt::next);
                let reload_start = Instant::now();
                let stats_before = session.parse_stats();
                let checks_before = session.check_stats();
                let bodies_before = session.body_stats();
                let candidate = session.build_path(&watch_path, profile_owned.as_deref());
                let failed = if let Err(error) = &candidate {
                    let failed = session.take_failed_watch();
                    // The actual read may have seen changed bytes after an
                    // unavailable poll. Resolve the offer before reporting.
                    if offered.as_ref().is_some_and(|queued| {
                        queued.confirmed_byte_change(&latest, failed.as_ref())
                    }) {
                        withdraw_unconsumed_source_offer(&slot);
                        offered = None;
                    }
                    if feedback_json {
                        if let Some(attempt) = attempt {
                            let row = match error {
                                SourceWatchError::Setup(_) => attempt.rejected_setup(),
                                SourceWatchError::Checked(diags) => attempt.rejected_check(diags),
                            };
                            eprint!("{row}");
                        }
                    } else {
                        match error {
                            SourceWatchError::Setup(message) => eprintln!("{message}"),
                            SourceWatchError::Checked(diags) => print_diagnostics(diags),
                        }
                    }
                    failed
                } else {
                    None
                };
                if trace_stats {
                    trace_source_watch("reload", stats_before, session.parse_stats(), candidate.is_ok());
                    trace_source_watch_check("reload", checks_before, session.check_stats(), candidate.is_ok());
                    if let (Some(before), Some(after)) = (bodies_before, session.body_stats()) {
                        trace_source_watch_bodies("reload", before, after);
                    }
                }
                match candidate {
                    Ok(new_build) => {
                        checked_watch_paths = new_build.watch_paths.clone();
                        let (snapshot, consumed_bytes) = session.snapshot_for_offer(&new_build, &latest);
                        // A valid check can finish after a newer edit. Do not
                        // let a positively contradicted candidate reach a VM
                        // safe point while waiting for the next watcher tick.
                        let after_check = consumed_bytes.recapture();
                        if refuse_superseded_source_offer(&slot, &mut offered, &consumed_bytes, &after_check) {
                            last_snapshot = snapshot;
                            retry_discarded_check = true;
                            if !feedback_json {
                                eprintln!("[wang] source-watch discarded a checked program superseded before publication");
                            }
                            continue;
                        }
                        let modules = new_build.program.modules.len();
                        Vm::<StdHost>::publish_source_reload_result(
                            &slot, new_build.program, new_build.allowed_modules, attempt,
                        );
                        offered = Some(consumed_bytes);
                        last_snapshot = snapshot;
                        if !feedback_json {
                            eprintln!(
                                "[wang] published new program ({} module(s)) in {} ms",
                                modules,
                                reload_start.elapsed().as_millis()
                            );
                        }
                    }
                    Err(_) => {
                        last_snapshot = latest.after_failed_attempt(&checked_watch_paths, failed);
                    }
                }
            }
        });
    }
    run_vm_once(&mut vm, true)
}

fn cmd_run_lib(
    path: &Path, watch: bool, args: Vec<String>, module_profile: Option<&str>,
) -> Result<(), String> {
    use wang_core::wanglib::{ArchiveWatch, open_fresh_cli_run_archive};
    // When a host project manifest is discoverable from the archive path, its
    // `[modules]` policy narrows archive admission as the host policy; a
    // standalone archive with no manifest stays under its own baked ceiling.
    let host_policy = Project::discover(path)
        .ok()
        .filter(|project| !project.manifest.modules.is_default())
        .map(|project| project.manifest.modules);
    let raw_archive = std::fs::read(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if wang_core::hybrid::peek_version(&raw_archive) == wang_core::hybrid::ArchiveVersion::V2 {
        let package = wang_core::wanglib::open_bytes_for_consumer(
            &raw_archive,
            wang_core::wanglib::ArchiveConsumer::Interpreter,
        )?;
        eprintln!(
            "[wanglib] installed {} v{} ({} module(s), entry {})",
            package.name,
            package.display_version(),
            package.program.modules.len(),
            package.entry
        );
        let mut vm = Vm::new(StdHost::with_args(args));
        vm.load_owned_archive_package_with_host(
            package,
            host_policy.as_ref(),
            module_profile,
        )
        .map_err(|error| format!("load rejected: {error:?}"))?;
        return run_vm_once(&mut vm, true);
    }

    if !watch {
        let packet = open_fresh_cli_run_archive(path, module_profile, host_policy.as_ref())?;
        eprintln!("{}", packet.banner());
        return finish_fresh_vm_once(
            Vm::<StdHost>::run_opened_cli_run_archive(packet, args, |diagnostics| {
                print_diagnostics(diagnostics);
                exit(1)
            }),
            |diags| render_diagnostics(&diags),
        );
    }
    let (archive, observer) = ArchiveWatch::open_observed(path)?;
    let first = archive.package();
    if first.program.uses_channel_pair_select() {
        return Err("Channel.Select does not support hot reload (--watch)".into());
    }
    if first.program.uses_deadline_tasks() {
        return Err("Task.AfterMs does not support hot reload (--watch)".into());
    }
    if first.program.uses_resumable_tasks() {
        return Err("Task.LaunchResumable does not support hot reload (--watch)".into());
    }
    eprintln!(
        "[wanglib] installed {} v{} ({} module(s), entry {})",
        first.name,
        first.display_version(),
        first.program.modules.len(),
        first.entry
    );
    let mut vm = Vm::new(StdHost::with_args(args));
    vm.load_cli_observed_archive_with_host(archive, host_policy.as_ref(), module_profile)
        .map_err(|diags| render_diagnostics(&diags))?;
    {
        let mut observer = observer;
        let slot = vm.reload_slot();
        let lib_path = path.to_path_buf();
        let trace_stats = std::env::var("WANG_WATCH_STATS").as_deref() == Ok("1");
        std::thread::spawn(move || {
            eprintln!(
                "[wanglib] watching {}; replace it to hot-swap",
                lib_path.display()
            );
            loop {
                std::thread::sleep(Duration::from_millis(200));
                let started = Instant::now();
                let offered = observer.poll_cli_reload(&lib_path, &slot, |package| {
                    format!(
                        "[wanglib] unload old + install new: {} v{} ({} module(s), checked in {} ms)",
                        package.name,
                        package.display_version(),
                        package.program.modules.len(),
                        started.elapsed().as_millis()
                    )
                });
                match offered {
                    Ok(true) if trace_stats => eprintln!("[wanglib] archive-watch queued=1"),
                    Ok(_) => {}
                    Err(message) => eprintln!("[wanglib] reload rejected: {}", message),
                }
            }
        });
    }
    run_vm_once(&mut vm, true)
}

fn run_embedded(payload: &[u8], args: Vec<String>) -> Result<(), String> {
    let package = wang_core::wanglib::open_bytes(payload)
        .map_err(|error| format!("embedded .wanglib: {}", error))?;
    let mut vm = Vm::new(StdHost::with_args(args));
    vm.load(package.program.clone(), false)
        .map_err(|diags| render_diagnostics(&diags))?;
    run_vm_once(&mut vm, true)
}

fn finish_fresh_vm_once(
    dispatched: Result<i32, wang_core::interp::FreshCliFailure>,
    on_load_error: impl FnOnce(Vec<wang_core::Diagnostic>) -> String,
) -> Result<(), String> {
    use wang_core::interp::FreshCliFailure;

    let result = match dispatched {
        Ok(code) => Ok(code),
        Err(FreshCliFailure::Run(diags)) => Err(diags),
        Err(FreshCliFailure::Load(diags)) => return Err(on_load_error(diags)),
    };
    finish_vm_result(result, true)
}

fn run_vm_once(vm: &mut Vm<StdHost>, exit_on_error: bool) -> Result<(), String> {
    finish_vm_result(vm.run(), exit_on_error)
}

fn finish_vm_result(
    result: Result<i32, Vec<wang_core::Diagnostic>>,
    exit_on_error: bool,
) -> Result<(), String> {
    match result {
        Ok(code) if code != 0 && exit_on_error => {
            exit(code);
        }
        Ok(_) => Ok(()),
        Err(diags) if exit_on_error => {
            print_diagnostics(&diags);
            Err("runtime error".to_string())
        }
        Err(diags) => {
            print_diagnostics(&diags);
            Ok(())
        }
    }
}

/// `.wanglib` 归档格式选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibArchiveFormat {
    /// 现有源码归档（`WANGLIB\x01`，装载时重新检查编译）。
    Source,
    /// wanglib/2 混合镜像（WBC 字节码 + 标量签名镜像）。
    Hybrid,
}

fn parse_lib_archive_format(value: &str) -> Result<LibArchiveFormat, String> {
    match value {
        "1" => {
            eprintln!(
                "warning: --format 1 (legacy WANGLIB\\x01 source archive) is deprecated; \
                 wanglib/2 (--format 2) is the default and final hot-update format"
            );
            Ok(LibArchiveFormat::Source)
        }
        "2" => Ok(LibArchiveFormat::Hybrid),
        other => Err(format!(
            "unknown archive format `{other}`; use 1 or 2 (2 = wanglib/2 default, 1 = deprecated legacy source archive)"
        )),
    }
}

fn cmd_build_lib(
    path: &Path,
    out: Option<&Path>,
    target: &str,
    provenance: bool,
    format: &str,
) -> Result<(), String> {
    let format = parse_lib_archive_format(format)?;
    let target = wang_core::wanglib::ArchiveTarget::parse_library_option(target)?;
    let project = Project::discover(path)?;
    if provenance {
        return match format {
            LibArchiveFormat::Source => {
                wang_core::wanglib::provenance::pack(&project, out, target.tag()).map(|_| ())
            }
            // The hybrid archive carries no source envelope, so provenance
            // claims are recorded in the pack.json sidecar instead of being
            // embedded in the image (see pack_lib2_manifest).
            LibArchiveFormat::Hybrid => cmd_build_lib_lib2(path, out, target, true, None, None),
        };
    }
    with_lifecycle(&project, None, || cmd_build_lib_op(path, out, target, format, None))
}

/// Shared library pack operation. Callers own the lifecycle hook wrap: the
/// direct `build-lib` command wraps it, and `build --mode lib` enters the
/// lifecycle through `cmd_build_one` before reaching this op.
fn cmd_build_lib_op(
    path: &Path,
    out: Option<&Path>,
    target: wang_core::wanglib::ArchiveTarget,
    format: LibArchiveFormat,
    module_profile: Option<&str>,
) -> Result<(), String> {
    match format {
        LibArchiveFormat::Source => {
            if target == wang_core::wanglib::ArchiveTarget::Server {
                // A pre-build hook may have changed the project manifest.
                let active = Project::discover(path)?;
                return wang_core::wanglib::pack_cli_server(&active, out, |name, version, count, entry| {
                    pack_metadata(name, version, count, entry, "lib", "wanglib-server", None)
                }).map(|_| ());
            }
            cmd_build_lib_inner(path, out, target, module_profile)
        }
        LibArchiveFormat::Hybrid => cmd_build_lib_lib2(path, out, target, false, module_profile, None),
    }
}

/// Resolve the output file the same way the source-archive packer does:
/// an explicit `.wanglib` path wins; otherwise the stem is derived from the
/// package name (default directory `build/`).
fn lib_output_path(out: Option<&Path>, build: &Build) -> PathBuf {
    match out {
        Some(path) if path.extension().and_then(|e| e.to_str()) == Some("wanglib") => path.to_path_buf(),
        Some(dir) => dir.join(format!("{}.wanglib", build.name)),
        None => PathBuf::from("build").join(format!("{}.wanglib", build.name)),
    }
}

fn cmd_build_lib_lib2(
    path: &Path,
    out: Option<&Path>,
    target: wang_core::wanglib::ArchiveTarget,
    record_provenance: bool,
    module_profile: Option<&str>,
    native_target: Option<&str>,
) -> Result<(), String> {
    // A pre-build hook may have changed the project manifest: rediscover the
    // active project and re-validate its profile before the checked build,
    // mirroring the typed cold pack server route.
    let active = Project::discover(path)?;
    validate_profile(&active, module_profile)?;
    let build = match build_project(&active, module_profile) {
        Ok(build) => build,
        Err(diagnostics) => {
            print_diagnostics(&diagnostics);
            return Err("build failed".into());
        }
    };
    let (mut image, mut bytes, report) = wang_core::hybrid::build_lib2(&build, target)
        .map_err(|e| format!("wanglib/2 build failed: {e}"))?;
    match wang_core::wanglib::encode_for(&build, target.tag()) {
        Ok(vm_archive) => {
            image.vm_archive = Some(vm_archive);
            bytes = image
                .encode()
                .map_err(|e| format!("wanglib/2 VM archive embedding failed: {e}"))?;
        }
        Err(error) if target.requires_mobile_checks() => {
            return Err(format!("wanglib/2 mobile VM archive build failed: {error}"));
        }
        Err(_) => {}
    }
    let out_path = lib_output_path(out, &build);
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {}", parent.display(), e))?;
    }
    publish_lib2_archive(&out_path, &bytes)?;

    let image_digest = sha256_hex(&bytes);
    let manifest = pack_lib2_manifest(&build, target, &report, &image_digest, bytes.len(), record_provenance, native_target)?;
    let sidecar = out_path.with_extension("pack.json");
    write_sidecar_atomic(&sidecar, &manifest)?;

    println!(
        "wanglib (Hybrid AOT/WangLib, container format v2 / WANGLIB\\x02; not a second-generation scheme): wrote {} ({} module(s), {} KB)",
        out_path.display(),
        build.program.modules.len(),
        bytes.len() / 1024
    );
    println!(
        "  lowered: {}; aot-only: {}; skipped: {}",
        report.lowered.len(),
        report.aot_only.len(),
        report.skipped_functions,
    );
    Ok(())
}

/// Stage the hybrid image in the same directory, sync, then rename over the
/// archive — the same commit discipline the cold pack archive writer uses.
fn publish_lib2_archive(out: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = out.parent().unwrap_or(Path::new("."));
    let mut staging: Option<(PathBuf, std::fs::File)> = None;
    for _ in 0..64 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| format!("clock error: {e}"))?
            .as_nanos();
        let candidate = parent.join(format!(
            ".wanglib2-{}-{}.tmp",
            std::process::id(),
            nanos
        ));
        match std::fs::File::create_new(&candidate) {
            Ok(file) => {
                staging = Some((candidate, file));
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("cannot stage {}: {error}", out.display())),
        }
    }
    let (staging_path, mut file) = staging
        .ok_or_else(|| "no free archive staging path".to_string())?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written
        .map_err(|e| format!("cannot write {}: {e}", staging_path.display()))
        .and_then(|()| {
            std::fs::rename(&staging_path, out)
                .map_err(|e| format!("cannot replace {}: {e}", out.display()))
        });
    if result.is_err() {
        let _ = std::fs::remove_file(&staging_path);
    }
    result
}

/// Write the pack.json sidecar through a same-directory temporary file and
/// rename, so a partial write never leaves a half-written report beside the
/// archive.
fn write_sidecar_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().unwrap_or(Path::new("."));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("clock error: {e}"))?
        .as_nanos();
    let tmp = parent.join(format!(
        ".wanglib2-{}-{}.pack.json.tmp",
        std::process::id(),
        nanos
    ));
    let mut file = std::fs::File::create_new(&tmp)
        .map_err(|e| format!("cannot prepare {}: {e}", path.display()))?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written
        .map_err(|e| format!("cannot write {}: {e}", tmp.display()))
        .and_then(|()| {
            std::fs::rename(&tmp, path)
                .map_err(|e| format!("cannot replace {}: {e}", path.display()))
        });
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Build the format-2 pack.json sidecar. The format-1 report fields are kept
/// verbatim so existing readers keep working; hybrid-only metadata is added
/// alongside: archive format, image digest/byte size, lowering statistics, and
/// an optional provenance claims block.
fn pack_lib2_manifest(
    build: &Build,
    target: wang_core::wanglib::ArchiveTarget,
    report: &wang_core::hybrid::BuildReport,
    image_digest: &str,
    image_bytes: usize,
    record_provenance: bool,
    native_target: Option<&str>,
) -> Result<Vec<u8>, String> {
    let mut doc = serde_json::json!({
        "format": "wang-pack/1",
        "package": build.name,
        "package_version": build.package_version,
        "compiler_version": env!("CARGO_PKG_VERSION"),
        "mode": "lib",
        "target": format!("wanglib-{}", target.tag()),
        "archive_format": 2,
        "archive": "wanglib/2",
        "source_files": build.program.modules.len(),
        "entry_module": build.program.entry,
        "image": {
            "sha256": image_digest,
            "bytes": image_bytes,
        },
        "stats": {
            "lowered": report.lowered.len(),
            "aot_only": report.aot_only.len(),
            "skipped": report.skipped_functions,
        },
    });
    if let Some(native_target) = native_target {
        doc["native_target"] = serde_json::Value::String(native_target.to_string());
        doc["target_layout"] =
            serde_json::Value::String("wanglib/2-little-endian-target-neutral".into());
    }
    if record_provenance {
        let claims: Vec<serde_json::Value> = build
            .program
            .modules
            .iter()
            .map(|module| {
                serde_json::json!({
                    "module": module.path,
                    "source_sha256": sha256_hex(module.source.text.as_bytes()),
                    "owner": { "kind": "local-source" },
                })
            })
            .collect();
        doc["provenance"] = serde_json::json!({
            "format": "wang-archive-provenance/2-sidecar",
            "target": target.tag(),
            "image_sha256": image_digest,
            "sources": claims,
        });
    }
    serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn cmd_build_lib_inner(
    path: &Path,
    out: Option<&Path>,
    target: wang_core::wanglib::ArchiveTarget,
    module_profile: Option<&str>,
) -> Result<(), String> {
    let build = compile_with(path, module_profile).map_err(|_| "build failed".to_string())?;
    let report = pack_manifest(&build, "lib", &format!("wanglib-{}", target.tag()), None)?;
    wang_core::wanglib::pack_for_target_with_manifest(&build, out, target, &report)?;
    Ok(())
}

fn profile_rows(state: &AnalysisState, top: usize) -> Vec<serde_json::Value> {
    let mut entries = state.profile.clone();
    if top > 0 && entries.len() > top {
        entries.truncate(top);
    }
    entries
        .iter()
        .map(|entry| {
            let total_ms = entry.total.as_secs_f64() * 1000.0;
            let avg_us = if entry.calls == 0 {
                0.0
            } else {
                entry.total.as_secs_f64() * 1_000_000.0 / entry.calls as f64
            };
            serde_json::json!({
                "name": entry.name,
                "calls": entry.calls,
                "total_ms": total_ms,
                "avg_us": avg_us,
                "module": entry.module,
                "start": entry.start,
                "end": entry.end,
            })
        })
        .collect()
}

fn analysis_json(
    state: &AnalysisState,
    top: usize,
    elapsed_ms: f64,
    stdout: Option<&str>,
) -> serde_json::Value {
    let elapsed = if elapsed_ms > 0.0 {
        elapsed_ms
    } else {
        state.elapsed_ms
    };
    let mut doc = serde_json::json!({
        "format": "wang-analysis/1",
        "status": state.status,
        "calls": state.calls,
        "live_slots": state.live_slots,
        "stack": state.stack,
        "exit_code": state.exit_code,
        "error": state.error,
        "error_detail": state.error_detail,
        "elapsed_ms": elapsed,
        "profile": profile_rows(state, top),
        "edges": state.edges,
        "allocations": state.allocations,
    });
    if let Some(stdout) = stdout {
        doc["stdout"] = serde_json::Value::String(stdout.to_string());
    }
    doc
}

fn analysis_command(
    line: &str,
    sink: &AnalysisSink,
) -> (serde_json::Value, bool) {
    let command = serde_json::from_str::<serde_json::Value>(line)
        .ok()
        .and_then(|value| value.get("cmd").and_then(|cmd| cmd.as_str()).map(str::to_string))
        .unwrap_or_default();
    if command == "quit" {
        return (serde_json::json!({"event": "bye"}), true);
    }
    let state = sink.snapshot();
    let response = match command.as_str() {
        "snapshot" | "all" => analysis_json(&state, 0, 0.0, None),
        "heap" => serde_json::json!({
            "event": "heap",
            "live_slots": state.live_slots,
            "calls": state.calls,
            "updated_ms": state.updated_ms,
        }),
        "stack" => serde_json::json!({
            "event": "stack",
            "stack": state.stack,
            "calls": state.calls,
        }),
        "profile" => serde_json::json!({
            "event": "profile",
            "profile": profile_rows(&state, 0),
        }),
        "status" => serde_json::json!({
            "event": "status",
            "status": state.status,
            "calls": state.calls,
            "exit_code": state.exit_code,
            "error": state.error,
            "updated_ms": state.updated_ms,
        }),
        "" => serde_json::json!({"event": "error", "message": "expected {\"cmd\":\"...\"}"}),
        other => serde_json::json!({
            "event": "error",
            "message": format!("unknown command `{other}`; use snapshot|heap|stack|profile|status|quit"),
        }),
    };
    (response, false)
}

fn serve_analysis_client(
    stream: TcpStream,
    sink: &AnalysisSink,
    quit: &AtomicBool,
) {
    use analysis_transport::{IO_TIMEOUT, READ_FRAGMENT_BYTES, read_request, write_response};

    // Use blocking I/O with a finite timeout on the accepted socket, even
    // on systems that inherit the listener's nonblocking mode.
    if stream.set_nonblocking(false).is_err()
        || stream.set_read_timeout(Some(IO_TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(IO_TIMEOUT)).is_err()
    {
        return;
    }
    let mut writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(_) => return,
    };
    let mut reader = BufReader::with_capacity(READ_FRAGMENT_BYTES, stream);
    let mut request = Vec::new();
    while let Ok(true) = read_request(&mut reader, quit, &mut request) {
        if quit.load(Ordering::Acquire) {
            break;
        }
        let Ok(line) = std::str::from_utf8(&request) else {
            break;
        };
        let (response, should_quit) = analysis_command(line.trim(), sink);
        if quit.load(Ordering::Acquire) {
            break;
        }
        let mut reply = serde_json::to_vec(&response).unwrap_or_else(|_| b"{}".to_vec());
        reply.push(b'\n');
        let delivered = write_response(&mut writer, quit, &reply);
        if should_quit {
            quit.store(true, Ordering::Release);
            break;
        }
        if !matches!(delivered, Ok(true)) {
            break;
        }
    }
}

fn serve_analysis(
    listener: TcpListener,
    sink: AnalysisSink,
    quit: Arc<AtomicBool>,
) {
    loop {
        if quit.load(Ordering::Acquire) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => serve_analysis_client(stream, &sink, &quit),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
}

fn cmd_analysis(
    path: &Path,
    serve: bool,
    addr: &str,
    idle_timeout: u64,
    top: usize,
    json: bool,
) -> Result<(), String> {
    let build = compile(path).map_err(|_| "build failed".to_string())?;
    let sink = AnalysisSink::new();

    if serve {
        let mut vm = Vm::new(StdHost::with_args(Vec::new()));
        vm.attach_analysis(sink.clone());
        vm.load(build.program, false)
            .map_err(|diags| render_diagnostics(&diags))?;
        let listener = TcpListener::bind(addr)
            .map_err(|e| format!("cannot listen on {}: {}", addr, e))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("cannot set nonblocking listener: {}", e))?;
        eprintln!("[analysis] listening on {}", addr);
        let quit = Arc::new(AtomicBool::new(false));
        let server_sink = sink.clone();
        let server_quit = quit.clone();
        let handle = std::thread::spawn(move || serve_analysis(listener, server_sink, server_quit));
        let result = vm.run();
        if let Err(diags) = &result {
            print_diagnostics(diags);
        }
        let wait_start = Instant::now();
        while idle_timeout > 0
            && !quit.load(Ordering::Acquire)
            && wait_start.elapsed() < Duration::from_secs(idle_timeout)
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        quit.store(true, Ordering::Release);
        let _ = handle.join();
        return match result {
            Ok(_) => Ok(()),
            Err(_) => Err("runtime error".to_string()),
        };
    }

    let mut vm = Vm::new(BufferHost::new());
    vm.attach_analysis(sink.clone());
    let result = if json {
        match vm.load_for_analysis(build.program) {
            Ok(()) => vm.run(),
            Err(LoadFailure::Preflight(diags)) => return Err(render_diagnostics(&diags)),
            Err(LoadFailure::Initialization(diags)) => Err(diags),
        }
    } else {
        vm.load(build.program, false)
            .map_err(|diags| render_diagnostics(&diags))?;
        vm.run()
    };
    let stdout = vm.host().take_out();
    let elapsed_ms = vm
        .profiler()
        .map(|profiler| profiler.elapsed().as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    let state = sink.snapshot();

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&analysis_json(&state, top, elapsed_ms, Some(&stdout)))
                .map_err(|e| e.to_string())?
        );
    } else {
        print!("{}", stdout);
        if !stdout.ends_with('\n') {
            println!();
        }
        println!(
            "analysis: status={} calls={} live_slots={} exit={:?} elapsed={:.2} ms",
            state.status, state.calls, state.live_slots, state.exit_code, elapsed_ms
        );
        let rows = profile_rows(&state, top);
        if !rows.is_empty() {
            println!(
                "{:<44} {:>10} {:>12} {:>12}",
                "function", "calls", "total ms", "avg us"
            );
            for row in rows {
                println!(
                    "{:<44} {:>10} {:>12.3} {:>12.3}",
                    row["name"].as_str().unwrap_or(""),
                    row["calls"].as_u64().unwrap_or(0),
                    row["total_ms"].as_f64().unwrap_or(0.0),
                    row["avg_us"].as_f64().unwrap_or(0.0)
                );
            }
        }
        if let Some(error) = &state.error {
            eprintln!("analysis error: {}", error);
            if let Some(detail) = &state.error_detail {
                eprint!("{}", detail);
            }
        }
    }

    match result {
        Ok(_) => Ok(()),
        Err(diags) => {
            if !json {
                print_diagnostics(&diags);
            }
            Err("runtime error".to_string())
        }
    }
}

fn cmd_pprof(path: &Path, top: usize, json: bool, sample_rate: f64) -> Result<(), String> {
    let build = compile(path).map_err(|_| "build failed".to_string())?;
    let mut vm = Vm::new(StdHost::with_args(Vec::new()));
    vm.enable_profiler();
    if let Some(profiler) = vm.profiler() {
        profiler.set_sample_rate(sample_rate);
    }
    vm.load(build.program, false)
        .map_err(|diags| render_diagnostics(&diags))?;
    let run_result = vm.run();
    let profiler = vm
        .profiler()
        .ok_or_else(|| "profiler was not enabled".to_string())?;
    let elapsed_ms = profiler.elapsed().as_secs_f64() * 1000.0;
    let mut entries = profiler.report();
    if top > 0 && entries.len() > top {
        entries.truncate(top);
    }

    if json {
        let functions: Vec<_> = entries
            .iter()
            .map(|entry| {
                let total_ms = entry.total.as_secs_f64() * 1000.0;
                let avg_us = if entry.calls == 0 {
                    0.0
                } else {
                    entry.total.as_secs_f64() * 1_000_000.0 / entry.calls as f64
                };
                serde_json::json!({
                    "name": entry.name,
                    "calls": entry.calls,
                    "total_ms": total_ms,
                    "avg_us": avg_us,
                })
            })
            .collect();
        let doc = serde_json::json!({
            "format": "wang-pprof/1",
            "elapsed_ms": elapsed_ms,
            "samples": profiler.samples(),
            "skipped": profiler.skipped(),
            "workers": profiler.workers(),
            "worker_samples": profiler.worker_samples(),
            "functions": functions,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "profile: {:.2} ms wall, {} call sample(s), {} function(s)",
            elapsed_ms,
            profiler.samples(),
            entries.len()
        );
        println!(
            "{:<44} {:>10} {:>12} {:>12}",
            "function", "calls", "total ms", "avg us"
        );
        for entry in &entries {
            let total_ms = entry.total.as_secs_f64() * 1000.0;
            let avg_us = if entry.calls == 0 {
                0.0
            } else {
                entry.total.as_secs_f64() * 1_000_000.0 / entry.calls as f64
            };
            println!(
                "{:<44} {:>10} {:>12.3} {:>12.3}",
                entry.name, entry.calls, total_ms, avg_us
            );
        }
    }

    match run_result {
        Ok(0) => Ok(()),
        Ok(code) => Err(format!("program exited with {code}")),
        Err(diags) => {
            print_diagnostics(&diags);
            Err("runtime error".to_string())
        }
    }
}

fn trace_source_watch(phase: &str, before: ParseStats, after: ParseStats, checked: bool) {
    eprintln!(
        "[wang] source-watch syntax phase={phase} hits={} misses={} checked={checked}",
        after.hits.saturating_sub(before.hits),
        after.misses.saturating_sub(before.misses),
    );
}

fn trace_source_watch_check(phase: &str, before: WatchCheckStats, after: WatchCheckStats, checked: bool) {
    eprintln!(
        "[wang] source-watch semantic phase={phase} hits={} checks={} checked={checked}",
        after.hits.saturating_sub(before.hits),
        after.checks.saturating_sub(before.checks),
    );
}

fn trace_source_watch_bodies(phase: &str, before: WatchBodyStats, after: WatchBodyStats) {
    eprintln!(
        "[wang] source-watch bodies phase={phase} checked={} replayed={} elapsed_us={}",
        after.checked.saturating_sub(before.checked),
        after.replayed.saturating_sub(before.replayed),
        after.elapsed_us.saturating_sub(before.elapsed_us),
    );
}

enum CheckFailure {
    Setup(String),
    Checked { diagnostics: Vec<wang_core::Diagnostic>, summary: String },
}

impl CheckFailure {
    fn emit_with_summary(self, error_format: &str) -> String {
        match self {
            Self::Setup(message) => message,
            Self::Checked { diagnostics, summary } => {
                emit_diagnostics(&diagnostics, error_format);
                summary
            }
        }
    }

    fn emit_jsonl(self, member_context: Option<&str>) {
        let mut diagnostics = match self {
            Self::Setup(message) => vec![wang_core::Diagnostic::error_plain(message)],
            Self::Checked { diagnostics, summary } if diagnostics.is_empty() => {
                vec![wang_core::Diagnostic::error_plain(summary)]
            }
            Self::Checked { diagnostics, .. } => diagnostics,
        };
        if let Some(context) = member_context {
            for diagnostic in &mut diagnostics {
                diagnostic.notes.push(context.to_owned());
            }
        }
        emit_diagnostics(&diagnostics, "json");
    }
}

fn cmd_check(
    path: &Path,
    all: bool,
    module_profile: Option<&str>,
    error_format: &str,
    ownership: inspect::OwnershipMode,
) -> Result<(), String> {
    let workspace = match requested_workspace(path, all) {
        Ok(workspace) => workspace,
        Err(message) if error_format == "json" => {
            CheckFailure::Setup(message).emit_jsonl(None);
            exit(1);
        }
        Err(message) => return Err(message),
    };
    if error_format == "json" {
        // Keep the legacy stderr stream entirely JSONL; the workspace
        // runner still reports ordinary member progress and totals on stdout.
        match workspace {
            Some(workspace) => {
                let failed = visit_workspace_members(
                    &workspace,
                    |member, _| check_one(&member.root, module_profile, ownership),
                    |member, rel, failure| {
                        let context = format!(
                            "workspace member {} ({})",
                            member.name(),
                            rel.display()
                        );
                        failure.emit_jsonl(Some(&context));
                    },
                );
                if failed != 0 {
                    exit(1);
                }
            }
            None => {
                if let Err(failure) = check_one(path, module_profile, ownership) {
                    failure.emit_jsonl(None);
                    exit(1);
                }
            }
        }
        return Ok(());
    }
    let check = |path: &Path| {
        check_one(path, module_profile, ownership)
            .map_err(|failure| failure.emit_with_summary(error_format))
    };
    match workspace {
        Some(workspace) => run_workspace_members(&workspace, |member, _| check(&member.root)),
        None => check(path),
    }
}

fn cmd_check_member(
    root: &Path, member: &str, profile: Option<&str>, error_format: &str, ownership: inspect::OwnershipMode, json: bool,
) -> Result<(), String> {
    let build = wang_core::driver::check_workspace_member(root, member, profile);
    if json {
        inspect::query_member_check(build, ownership);
        return Ok(());
    }
    let result = build.map_err(|diagnostics| CheckFailure::Checked {
        diagnostics, summary: "check failed".to_owned(),
    }).and_then(|build| report_check(&build, ownership));
    if error_format == "json" {
        if let Err(failure) = result {
            failure.emit_jsonl(None);
            exit(1);
        }
        return Ok(());
    }
    result.map_err(|failure| failure.emit_with_summary(error_format))
}

fn check_one(
    path: &Path,
    module_profile: Option<&str>,
    ownership: inspect::OwnershipMode,
) -> Result<(), CheckFailure> {
    let project = Project::discover(path).map_err(CheckFailure::Setup)?;
    validate_profile(&project, module_profile).map_err(CheckFailure::Setup)?;
    let build = wang_core::driver::check_local_source_with_builtin_derives(&project, module_profile)
        .map_err(|diagnostics| CheckFailure::Checked {
        diagnostics,
        summary: "check failed".to_string(),
    })?;
    report_check(&build, ownership)
}

fn report_check(build: &Build, ownership: inspect::OwnershipMode) -> Result<(), CheckFailure> {
    println!(
        "ok: {} module(s), {} function(s), {} struct(s)",
        build.program.modules.len(),
        build.program.functions.len(),
        build.program.structs.len()
    );
    let diagnostics = match ownership {
        inspect::OwnershipMode::Off => Vec::new(),
        inspect::OwnershipMode::Relaxed => wang_core::ownership::check_relaxed(&build.program),
        inspect::OwnershipMode::Strict => wang_core::ownership::check(&build.program),
    };
    if !diagnostics.is_empty() {
        return Err(CheckFailure::Checked {
            summary: format!("ownership check failed: {} violation(s)", diagnostics.len()),
            diagnostics,
        });
    }
    if ownership == inspect::OwnershipMode::Strict {
        println!("ownership: ok (single-owner model)");
    }
    Ok(())
}

fn ownership_mode(_strict: bool, off: bool) -> inspect::OwnershipMode {
    // Default keeps the borrow/escape/move checks on. `--ownership` is an
    // explicit strict marker kept for compatibility; `--no-ownership` opts out.
    if off {
        inspect::OwnershipMode::Off
    } else {
        inspect::OwnershipMode::Strict
    }
}

fn cmd_format(path: &Path, check: bool) -> Result<(), String> {
    let mut files = Vec::new();
    collect_wang_files(path, &mut files)?;
    files.sort();
    if files.is_empty() {
        println!("no .wang files under {}", path.display());
        return Ok(());
    }

    let mut changed = Vec::new();
    for file in &files {
        let source = std::fs::read_to_string(file)
            .map_err(|e| format!("cannot read {}: {}", file.display(), e))?;
        validate_syntax(file, &source)
            .map_err(|e| format!("refusing to format unparsable source: {}", e))?;
        let result = format_source(&source);
        if result.changed {
            validate_syntax(file, &result.text).map_err(|e| {
                format!(
                    "refusing to write {}: formatted output does not parse: {}",
                    file.display(),
                    e
                )
            })?;
        }
        if !result.changed {
            continue;
        }
        changed.push(file.clone());
        if check {
            println!("would format {}", file.display());
        } else {
            std::fs::write(file, result.text)
                .map_err(|e| format!("cannot write {}: {}", file.display(), e))?;
            println!("formatted {}", file.display());
        }
    }

    if check && !changed.is_empty() {
        return Err(format!(
            "{} file(s) need `wang format`",
            changed.len()
        ));
    }
    println!(
        "{} file(s) checked, {} formatted",
        files.len(),
        changed.len()
    );
    Ok(())
}

fn collect_wang_files(path: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if path.is_file() {
        out.push(path.to_path_buf());
        return Ok(());
    }
    let mut pending = vec![path.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let mut entries = Vec::new();
        let mut ignored = std::collections::HashSet::new();
        for entry in std::fs::read_dir(&dir)
            .map_err(|e| format!("cannot read {}: {}", dir.display(), e))?
        {
            let entry = entry.map_err(|e| e.to_string())?;
            let Some(kind) = wang_core::testing::regular_entry(&entry)? else { continue };
            if kind.is_file() && entry.file_name() == ".wangformatignore" {
                let rules = std::fs::read_to_string(entry.path()).map_err(|e| e.to_string())?;
                ignored.extend(rules.lines().map(str::trim)
                    .filter(|s| !s.is_empty() && !s.starts_with('#')).map(str::to_owned));
            } else {
                entries.push((entry.path(), kind));
            }
        }
        for (child, kind) in entries {
            let name = child.file_name().unwrap_or_default().to_string_lossy();
            if ignored.contains(name.as_ref()) { continue; }
            if kind.is_dir() {
                if !matches!(name.as_ref(), "build" | "dist" | "target" | ".git" | ".deploy"
                    | ".wang-tmp" | ".worktrees" | "node_modules") && !name.starts_with("build-")
                {
                    pending.push(child);
                }
            } else if kind.is_file() && child.extension().is_some_and(|ext| ext == "wang") {
                out.push(child);
            }
        }
    }
    Ok(())
}

fn cmd_build_bin(
    path: &Path,
    out: Option<&Path>,
    mode: &str,
    runtime: Option<&Path>,
    vm: bool,
    plugins: bool,
    target: Option<&str>,
    backend: Option<&str>,
    fast_compile: bool,
    incremental: bool,
    prune: &[String],
    module_profile: Option<&str>,
    derive_selector: Option<(&Path, &str)>,
) -> Result<(), String> {
    let backend = backend.unwrap_or(if vm { "vm" } else { "native" });
    let use_bundle = if backend.eq_ignore_ascii_case("vm") {
        true
    } else if backend.eq_ignore_ascii_case("native") {
        false
    } else {
        return Err(format!("unknown build-bin backend `{backend}`; use native or vm"));
    };
    if !prune.is_empty() && (use_bundle || runtime.is_some()) {
        return Err("`--prune` requires the native backend; VM bundles cannot be trimmed".into());
    }
    if prune.iter().any(|name| name.trim().is_empty()) {
        return Err("`--prune` requires non-empty module names".into());
    }
    let mode = mode.to_ascii_lowercase();
    if mode == "lib" {
        return Err(
            "`build-bin` only supports --mode server or app; use `build-lib` for .wanglib"
                .to_string(),
        );
    }
    validate_binary_mode(&mode)?;
    if runtime.is_some() && !use_bundle {
        return Err("`--runtime` requires an explicit VM bundle (`--backend vm` or `--vm`)".into());
    }
    if use_bundle && target.is_some() {
        return Err("`--target` requires the native backend; VM bundles are host-only".into());
    }
    if incremental && (use_bundle || !wang_aot::native_object_cache_supported(plugins, target)) {
        return Err("`--incremental` requires the Win64 MSVC native self-linker with `--no-plugins` and no `WANG_AOT_CC` override".into());
    }
    if derive_selector.is_some() {
        if use_bundle || runtime.is_some() || plugins || target.is_some() || mode != "server"
            || fast_compile || incremental || !prune.is_empty()
            || !wang_aot::native_object_cache_supported(false, None)
        {
            return Err("E_DERIVE_SELECTOR: requires cold local Win64 native server with --no-plugins".into());
        }
        // Deliberately bypass lifecycle hooks; the core route rejects any configured build hooks.
        return cmd_build_bin_inner(
            path, out, &mode, None, false, false, None, false, &[], module_profile, false,
            None, derive_selector,
        );
    }
    let project = Project::discover(path)?;
    // A requested profile is an admission boundary. An unknown one must
    // not open the incremental cache or run this package's lifecycle hooks.
    validate_profile(&project, module_profile)?;
    let build = || {
        let cache = if incremental { wang_aot::NativeObjectCache::open_current() } else { None };
        with_lifecycle(&project, module_profile, || {
            cmd_build_bin_inner(
                path,
                out,
                &mode,
                runtime,
                use_bundle,
                plugins,
                target,
                fast_compile,
                prune,
                module_profile,
                incremental,
                cache.as_ref(),
                None,
            )
        })
    };
    if incremental {
        native_build_session::with_incremental_report_slot(&project.root, out, build)
    } else {
        build()
    }
}

fn cmd_build_bin_inner(
    path: &Path,
    out: Option<&Path>,
    mode: &str,
    runtime: Option<&Path>,
    use_bundle: bool,
    plugins: bool,
    target: Option<&str>,
    fast_compile: bool,
    prune: &[String],
    module_profile: Option<&str>,
    incremental_requested: bool,
    cache: Option<&wang_aot::NativeObjectCache>,
    derive_selector: Option<(&Path, &str)>,
) -> Result<(), String> {
    let timing = std::env::var("WANG_AOT_TIMING").is_ok();
    let t0 = std::time::Instant::now();
    let mut packages = BTreeSet::new();
    let mut pruning = std::collections::HashSet::new();
    for selector in prune.iter().map(|name| name.trim()) {
        if let Some(key) = selector.strip_prefix("pkg:") {
            packages.insert(key.to_owned());
        } else if selector.split_once(':').is_some_and(|(tag, _)| tag.eq_ignore_ascii_case("pkg")) {
            return Err("use `--prune=pkg:KEY` with the exact direct dependency key".into());
        } else {
            pruning.insert(selector.to_owned());
        }
    }
    let checked = if cache.is_some() {
        let mut origin = wang_core::driver::build_native_source(path, module_profile)
            .map_err(|diags| {
                print_diagnostics(&diags);
                "build failed".to_string()
            })?;
        origin.prune_modules(&pruning);
        Some(origin)
    } else {
        None
    };
    // This branch is strictly local, uncached and freestanding. Preserve
    // refusal on --incremental even if opening its cache returned None.
    let freestanding = if let Some((selector_path, selector_sha256)) = derive_selector {
        Some(wang_core::driver::build_win64_backend_with_derive_selector(
            path, module_profile, selector_path, selector_sha256,
        ).map_err(|diags| {
            print_diagnostics(&diags);
            "build failed".to_string()
        })?)
    } else if !use_bundle && runtime.is_none() && !plugins
        && target.is_none() && mode == "server" && !fast_compile
        && !incremental_requested && cache.is_none() && prune.is_empty()
        && wang_aot::native_object_cache_supported(false, None)
    {
        Some(wang_core::driver::build_win64_backend_source(path, module_profile)
            .map_err(|diags| {
                print_diagnostics(&diags);
                "build failed".to_string()
            })?)
    } else {
        None
    };
    let mut ordinary;
    let build = if let Some(origin) = &checked {
        origin.build()
    } else if let Some(origin) = &freestanding {
        origin.build()
    } else {
        ordinary = compile_with(path, module_profile).map_err(|_| "build failed".to_string())?;
        ordinary.prune_modules(&pruning);
        &ordinary
    };
    if timing { eprintln!("[timing] front-end={:?}", t0.elapsed()); }
    let t1 = std::time::Instant::now();
    if !use_bundle {
        let subsystem = if mode == "app" {
            wang_aot::WindowsSubsystem::Gui
        } else {
            wang_aot::WindowsSubsystem::Console
        };
        let input = if let Some(wang_core::driver::Win64BackendSource::Derived(origin)) = freestanding.as_ref() {
            wang_aot::NativeInput::DerivedWin64(origin)
        } else if build.program.uses_typed_tasks() {
            let Some(wang_core::driver::Win64BackendSource::Stock(origin)) = freestanding.as_ref() else {
                return Err("E_TYPED_TASK_EXECUTOR: typed source requires the freestanding Win64 token".to_string());
            };
            wang_aot::NativeInput::FreestandingWin64(origin)
        } else {
            match (checked.as_ref(), cache) {
                (Some(origin), Some(cache)) => wang_aot::NativeInput::Incremental(origin, cache),
                _ => wang_aot::NativeInput::Ordinary { build, plugins },
            }
        };
        let dir = out.map(Path::to_path_buf).unwrap_or_else(|| build.root.join("build"));
        let pack = dir.join("wang.pack.json");
        if incremental_requested || (freestanding.is_some() && !build.program.uses_typed_tasks()) {
            // Check the actual linker output even if cache opening missed or
            // the output changed after the early incremental preflight.
            // This is not an output commit protocol.
            native_build_session::require_pack_report_slot(&pack)?;
        }
        let product = wang_aot::build_bin_selected(
            input, out, target, fast_compile, subsystem, &packages,
        );
        match product {
            Ok(product) => {
                if timing { eprintln!("[timing] aot+link={:?}", t1.elapsed()); }
                let evidence = retention::describe(build, &product, plugins)?;
                write_pack_manifest(build, &pack, mode, "bin-aot", Some(evidence))?;
                println!(
                    "wang-aot: wrote {} ({} module(s), plugins {})",
                    product.executable.display(),
                    build.program.modules.len(),
                    if plugins { "on" } else { "off" }
                );
                return Ok(());
            }
            Err(error) => {
                if !prune.is_empty() {
                    return Err(format!("native AOT backend failed with `--prune`: {error}"));
                }
                if target.is_some() {
                    return Err(format!(
                        "AOT cannot build this program for the requested target: {error}"
                    ));
                }
                if build.program.uses_source_derives() {
                    return Err(format!("E_DERIVE_NATIVE: native AOT backend failed: {error}"));
                }
                return Err(format!(
                    "native AOT backend failed: {error}\n  hint: use `--backend vm` only if you want an interpreter bundle"
                ));
            }
        }
    }
    debug_assert!(use_bundle);
    let payload = wang_core::wanglib::encode_for(build, mode)?;
    let dir = out
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| build.root.join("build"));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("cannot create {}: {}", dir.display(), e))?;
    let stem = package_name(&build.name);
    let file_name = format!("{}{}", stem, std::env::consts::EXE_SUFFIX);
    let exe_path = dir.join(file_name);
    let runtime_path = match runtime {
        Some(path) => path.to_path_buf(),
        None => std::env::current_exe()
            .map_err(|e| format!("cannot locate the running wang runtime: {}", e))?,
    };
    let size = bundle::write_bundle(&runtime_path, &payload, &exe_path)?;
    write_pack_manifest(build, &dir.join("wang.pack.json"), mode, "bin", None)?;
    println!(
        "wang-bin: wrote {} ({} module(s), {} KB, runtime {})",
        exe_path.display(),
        build.program.modules.len(),
        size / 1024,
        runtime_path.display()
    );
    Ok(())
}

fn cmd_build(
    path: &Path,
    target: &str,
    out: Option<&Path>,
    mode: &str,
    plugins: bool,
    all: bool,
    module_profile: Option<&str>,
    _error_format: &str,
    format: Option<&str>,
) -> Result<(), String> {
    let Some(workspace) = requested_workspace(path, all)? else {
        return cmd_build_one(path, target, out, mode, plugins, module_profile, format);
    };
    let outputs = workspace_output::plan(&workspace, out, target, mode)?;
    for member in &workspace.members {
        if let Some(dir) = outputs.get(&member.root) {
            let rel = member.root.strip_prefix(&workspace.root).unwrap_or(&member.root);
            let rel = if rel.as_os_str().is_empty() { Path::new(".") } else { rel };
            println!("member output ({}): {}", rel.display(), dir.display());
        }
    }
    run_workspace_members_parallel(&workspace, |member, _| {
        let member_out = outputs.get(&member.root).map(PathBuf::as_path);
        cmd_build_one(&member.root, target, member_out.or(out), mode, plugins, module_profile, format)
    })
}

fn cmd_build_one(
    path: &Path,
    target: &str,
    out: Option<&Path>,
    mode: &str,
    plugins: bool,
    module_profile: Option<&str>,
    format: Option<&str>,
) -> Result<(), String> {
    let project = Project::discover(path)?;
    validate_profile(&project, module_profile)?;
    with_lifecycle(&project, module_profile, || {
        cmd_build_inner(path, target, out, mode, plugins, module_profile, format)
    })
}

fn cmd_build_inner(
    path: &Path,
    target: &str,
    out: Option<&Path>,
    mode: &str,
    plugins: bool,
    module_profile: Option<&str>,
    format: Option<&str>,
) -> Result<(), String> {
    let mode = mode.to_ascii_lowercase();
    let archive_format = match format {
        Some(value) => parse_lib_archive_format(value)?,
        None if mode == "lib" => LibArchiveFormat::Hybrid,
        None => LibArchiveFormat::Source,
    };
    if mode != "lib" && archive_format != LibArchiveFormat::Source {
        return Err(
            "--format 2 requires --mode lib; bin/server/app builds only support the default source archive"
                .into(),
        );
    }
    if mode == "lib" {
        // `server` is the desktop deployment tag and the wanglib/2 byte layout
        // is explicitly little-endian/target-neutral. Cross hosts may still
        // request a concrete compiler target so the sidecar records which
        // Windows/Linux/etc. consumer the archive is intended for.
        let native_target = if target == "native" {
            None
        } else {
            let triple = wang_aot::targets::parse_target(target)
                .map_err(|_| format!("unknown lib target `{target}` (use native, or a native target such as windows / x86_64-pc-windows-msvc)"))?;
            Some(triple.to_string())
        };
        // `build --mode lib` keeps the profile-aware pack route; the direct
        // `build-lib` command owns the typed cold pack server arm in the op.
        let archive_target = wang_core::wanglib::ArchiveTarget::Server;
        return match archive_format {
            LibArchiveFormat::Source => {
                if native_target.is_some() {
                    return Err("--format 1 is host-only; use --format 2 for cross-target wanglib/2".into());
                }
                cmd_build_lib_inner(path, out, archive_target, module_profile)
            }
            LibArchiveFormat::Hybrid => cmd_build_lib_lib2(
                path, out, archive_target, false, module_profile, native_target.as_deref(),
            ),
        };
    }
    validate_binary_mode(&mode)?;
    match target {
        "native" => cmd_build_bin_inner(
            path, out, &mode, None, false, plugins, None, false, &[], module_profile, false, None, None,
        ),
        "wasm" | "web" => {
            let build = compile_with(path, module_profile).map_err(|_| "build failed".to_string())?;
            wang_core::wasm_bundle::build_wasm(&build, out)?;
            let dir = out
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| build.root.join("build"));
            write_pack_manifest(&build, &dir.join("wang.pack.json"), &mode, "wasm", None)?;
            Ok(())
        }
        other if wang_aot::targets::parse_target(other).is_ok() => cmd_build_bin_inner(
            path, out, &mode, None, false, plugins, Some(other), false, &[], module_profile, false, None, None,
        ),
        other => Err(format!(
            "unknown build target `{other}` (use native, wasm, or a native target such as windows / x86_64-pc-windows-msvc)"
        )),
    }
}

fn validate_binary_mode(mode: &str) -> Result<(), String> {
    match mode {
        "server" | "app" => Ok(()),
        _ => Err(format!("unknown build mode `{mode}` (use server, app or use `build-lib` for lib)")),
    }
}

fn pack_manifest(
    build: &Build,
    mode: &str,
    target: &str,
    retention: Option<serde_json::Value>,
) -> Result<Vec<u8>, String> {
    pack_metadata(&build.name, &build.package_version, build.program.modules.len(),
        build.program.entry, mode, target, retention)
}

fn pack_metadata(
    name: &str, version: &str, count: usize, entry: usize,
    mode: &str, target: &str, retention: Option<serde_json::Value>,
) -> Result<Vec<u8>, String> {
    let mut doc = serde_json::json!({
        "format": "wang-pack/1",
        "package": name,
        "package_version": version,
        "compiler_version": env!("CARGO_PKG_VERSION"),
        "mode": mode,
        "target": target,
        // The checked graph includes embedded sources; watched files also include configuration.
        "source_files": count,
        "entry_module": entry,
    });
    if let Some(report) = retention {
        doc["retention"] = report;
    }
    serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())
}

fn write_pack_manifest(
    build: &Build,
    path: &Path,
    mode: &str,
    target: &str,
    retention: Option<serde_json::Value>,
) -> Result<(), String> {
    let bytes = pack_manifest(build, mode, target, retention)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {}", parent.display(), e))?;
    }
    std::fs::write(path, bytes)
        .map_err(|e| format!("cannot write {}: {}", path.display(), e))
}

fn cmd_test(
    path: &Path,
    filter: Option<&str>,
    jobs: usize,
    verbose: bool,
    all: bool,
    native: bool,
    list_groups: bool,
    native_timeout: Option<Duration>,
    native_cache_dir: Option<&Path>,
    options: wang_core::testing::TestOptions<'_>,
) -> Result<(), String> {
    use wang_core::testing;
    if native_timeout.is_some() && !cfg!(all(windows, target_arch = "x86_64")) {
        return Err("--native-timeout-ms requires Windows x64 native execution".into());
    }
    let run = |root: &Path, selected: &[testing::SelectedTestFile]| {
        if list_groups {
            for file in selected {
                println!("{}", file.group);
            }
            return Ok(());
        }
        let files: Vec<_> = selected.iter().map(|entry| entry.path.clone()).collect();
        let runner = || {
            if native {
                native_test::run(&files, filter, jobs, verbose, options, native_timeout, native_cache_dir)
            } else {
                testing::run_selected_files(root, &files, filter, jobs, verbose, options)
            }
        };
        match Project::discover(root) {
            Ok(project) => with_lifecycle(&project, None, runner),
            Err(_) => runner(),
        }
    };
    match requested_workspace(path, all)? {
        Some(workspace) => {
            let roots: BTreeSet<_> = workspace.members.iter().map(|member| member.root.clone()).collect();
            let mut selections = std::collections::BTreeMap::new();
            // Path identity failure is workspace-wide: do not run any member
            // or hook. Other selection failures keep the per-member report.
            for member in &workspace.members {
                let relative = member.root.strip_prefix(&workspace.root).map_err(|_| {
                    "workspace test discovery requires member roots below the workspace".to_string()
                })?;
                testing::portable_test_label(relative)?;
                let selected = match testing::preflight_test_files(&member.root, Some(&roots)) {
                    Ok(files) => testing::filter_test_group(files, options.group),
                    Err(testing::TestDiscoveryError::Walk(message)) => Err(message),
                    Err(testing::TestDiscoveryError::Label(message)) => return Err(message),
                };
                selections.insert(member.root.clone(), selected);
            }
            run_workspace_members(&workspace, |member, _| {
                match selections.get(&member.root).expect("preflight for each discovered member") {
                    Ok(selected) => run(&member.root, selected),
                    Err(message) => Err(message.clone()),
                }
            })
        }
        None => {
            let files = testing::preflight_test_files(path, None)
                .map_err(testing::TestDiscoveryError::into_message)?;
            let selected = testing::filter_test_group(files, options.group)?;
            run(path, &selected)
        }
    }
}

/// Only an actual workspace replaces the caller's file or directory with
/// member roots. A test subtree need not even be a standalone package.
fn requested_workspace(path: &Path, all: bool) -> Result<Option<wang_core::project::Workspace>, String> {
    if all {
        wang_core::project::discover(path)
    } else {
        Ok(None)
    }
}

fn run_workspace_members(
    workspace: &wang_core::project::Workspace,
    op: impl Fn(&Project, &BTreeSet<PathBuf>) -> Result<(), String>,
) -> Result<(), String> {
    let failed = visit_workspace_members(workspace, op, |member, rel, error| {
        eprintln!(
            "member {} ({}) ... failed: {}",
            member.name(),
            rel.display(),
            error
        );
    });
    if failed > 0 {
        return Err(format!("workspace: {failed} member(s) failed"));
    }
    Ok(())
}

fn run_workspace_members_parallel(
    workspace: &wang_core::project::Workspace,
    op: impl Fn(&Project, &BTreeSet<PathBuf>) -> Result<(), String> + Sync,
) -> Result<(), String> {
    if workspace.members.is_empty() {
        println!("workspace: no members found in {}", workspace.root.display());
        return Ok(());
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let jobs = std::env::var("WANG_BUILD_JOBS").ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .unwrap_or_else(|| cores.saturating_mul(2))
        .clamp(1, 192)
        .min(workspace.members.len());
    if jobs == 1 || workspace.members.len() == 1 {
        return run_workspace_members(workspace, op);
    }
    let roots: BTreeSet<PathBuf> = workspace.members.iter().map(|member| member.root.clone()).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<Result<(), String>>>> =
        (0..workspace.members.len()).map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            let op = &op;
            let roots = &roots;
            let next = &next;
            let results = &results;
            let members = &workspace.members;
            scope.spawn(move || loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if index >= members.len() {
                    break;
                }
                let value = op(&members[index], roots);
                if let Ok(mut slot) = results[index].lock() {
                    *slot = Some(value);
                }
            });
        }
    });
    let mut failed = 0usize;
    for (index, member) in workspace.members.iter().enumerate() {
        let rel = member.root.strip_prefix(&workspace.root).unwrap_or(member.root.as_path());
        let outcome = results[index].lock().ok().and_then(|mut slot| slot.take())
            .unwrap_or_else(|| Err("workspace member worker did not run".into()));
        match outcome {
            Ok(()) => println!("member {} ({}) ... ok", member.name(), rel.display()),
            Err(error) => {
                failed += 1;
                eprintln!("member {} ({}) ... failed: {}", member.name(), rel.display(), error);
            }
        }
    }
    println!(
        "workspace: {} member(s), {} ok, {} failed",
        workspace.members.len(),
        workspace.members.len() - failed,
        failed
    );
    if failed > 0 { Err(format!("workspace: {failed} member(s) failed")) } else { Ok(()) }
}

fn visit_workspace_members<E>(
    workspace: &wang_core::project::Workspace,
    op: impl Fn(&Project, &BTreeSet<PathBuf>) -> Result<(), E>,
    report_failure: impl Fn(&Project, &Path, E),
) -> usize {
    if workspace.members.is_empty() {
        println!("workspace: no members found in {}", workspace.root.display());
        return 0;
    }
    let roots = workspace.members.iter().map(|member| member.root.clone()).collect();
    let mut ok = 0usize;
    let mut failed = 0usize;
    for member in &workspace.members {
        let rel = member
            .root
            .strip_prefix(&workspace.root)
            .unwrap_or(member.root.as_path());
        match op(member, &roots) {
            Ok(()) => {
                ok += 1;
                println!("member {} ({}) ... ok", member.name(), rel.display());
            }
            Err(error) => {
                failed += 1;
                report_failure(member, rel, error);
            }
        }
    }
    println!(
        "workspace: {} member(s), {} ok, {} failed",
        workspace.members.len(),
        ok,
        failed
    );
    failed
}

fn hook_project(project: &Project, rel: &str) -> Result<Project, String> {
    use std::path::Component;

    let path = Path::new(rel);
    if !path.components().any(|part| matches!(part, Component::Normal(_)))
        || path.components().any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err("script must be a package-relative file".into());
    }
    let root = project.root.canonicalize().map_err(|error| format!("cannot resolve package root: {error}"))?;
    let candidate = root.join(path);
    let entry = candidate.canonicalize()
        .map_err(|error| format!("cannot resolve script {}: {error}", candidate.display()))?;
    if !entry.starts_with(&root) || !entry.is_file() {
        return Err("script must be a file inside the invoking package".into());
    }
    // Both lexical and resolved locations must belong to this package. In
    // particular, never rediscover a nested package's different module policy.
    for location in [&candidate, &entry] {
        let parent = location.parent().ok_or("script has no package directory")?;
        for dir in parent.ancestors().take_while(|dir| *dir != root.as_path()) {
            match std::fs::symlink_metadata(dir.join("wang.toml")) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Ok(_) => return Err("script belongs to a nested package".into()),
                Err(error) => return Err(format!("cannot verify script package: {error}")),
            }
        }
    }
    let mut hook = project.clone();
    hook.root = root;
    hook.entry = entry;
    hook.single_file = true;
    Ok(hook)
}

/// Execute the hook as an entry of the invoking package, under the same
/// selected module policy as its operation and with the policy installed in
/// the VM before any initialization or main can run.
fn run_hook(project: &Project, profile: Option<&str>, phase: &str, rel: &str) -> Result<(), String> {
    let hook = hook_project(project, rel).map_err(|error| format!("build hook `{phase}`: {error}"))?;
    let build = build_project(&hook, profile).map_err(|diags| {
        print_diagnostics(&diags);
        format!("build hook `{phase}` failed to compile: {rel}")
    })?;
    let mut vm = Vm::new(StdHost::with_args(Vec::new()));
    vm.set_allowed_modules(build.allowed_modules.as_ref());
    vm.load(build.program, false)
        .map_err(|diags| render_diagnostics(&diags))?;
    match vm.run() {
        Ok(0) => Ok(()),
        Ok(code) => Err(format!(
            "build hook `{phase}` exited with code {code}: {rel}"
        )),
        Err(diags) => {
            print_diagnostics(&diags);
            Err(format!("build hook `{phase}` runtime error: {rel}"))
        }
    }
}

/// Wrap a build/test/pack operation with the package's `[build]` lifecycle
/// hooks: `before` runs first, `after` on success, `on_fail` when the main
/// operation fails. Hook failures abort the operation; an `on_fail` failure
/// does not mask the original error.
fn with_lifecycle<F>(project: &Project, profile: Option<&str>, op: F) -> Result<(), String>
where
    F: FnOnce() -> Result<(), String>,
{
    let hooks = project.manifest.build.as_ref();
    if let Some(before) = hooks.and_then(|h| h.before.as_deref()) {
        if let Err(error) = run_hook(project, profile, "before", before) {
            if let Some(on_fail) = hooks.and_then(|h| h.on_fail.as_deref()) {
                let _ = run_hook(project, profile, "on_fail", on_fail);
            }
            return Err(error);
        }
    }
    match op() {
        Ok(()) => {
            if let Some(after) = hooks.and_then(|h| h.after.as_deref()) {
                run_hook(project, profile, "after", after)?;
            }
            Ok(())
        }
        Err(original) => {
            if let Some(on_fail) = hooks.and_then(|h| h.on_fail.as_deref()) {
                let _ = run_hook(project, profile, "on_fail", on_fail);
            }
            Err(original)
        }
    }
}

fn cmd_task(
    path: &Path,
    name: Option<&str>,
    args: &[String],
    list: bool,
) -> Result<(), String> {
    wang_core::tasks::run(path, name, args, list)
}

fn package_name(raw: &str) -> String {
    let mut name: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if name.is_empty() {
        name.push_str("app");
    }
    if name.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        name.insert(0, '_');
    }
    name
}

fn cmd_new(path: &Path, lib: bool, template: Option<&str>) -> Result<(), String> {
    match template.unwrap_or("default") {
        "default" | "app" => scaffold_default(path, lib, false),
        "plugin" => scaffold_plugin(path, false),
        "extension" => scaffold_extension(path, false),
        other => Err(format!("unknown template `{other}`; use default, plugin or extension")),
    }
}

/// `wang init`: same scaffold as `wang new`, but allowed in a directory that
/// already holds files (a fresh `git init` leaves `.git` behind, which `new`
/// treats as non-empty). Refuses only when a `wang.toml` is already present.
fn cmd_init(path: &Path, lib: bool, template: Option<&str>) -> Result<(), String> {
    if path.join("wang.toml").exists() {
        return Err(format!("{} already contains a wang.toml", path.display()));
    }
    std::fs::create_dir_all(path).map_err(|e| format!("cannot create {}: {}", path.display(), e))?;
    match template.unwrap_or("default") {
        "default" | "app" => scaffold_default(path, lib, true),
        "plugin" => scaffold_plugin(path, true),
        "extension" => scaffold_extension(path, true),
        other => Err(format!("unknown template `{other}`; use default, plugin or extension")),
    }
}

fn cmd_targets(json: bool) -> Result<(), String> {
    use wang_aot::targets::{target_tooling, TargetTooling, NATIVE_TARGETS};
    let host = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
    let mut rows = Vec::new();
    if !json {
        println!("wang native targets (host {host}; configuration only, not validated)");
        println!("{:<16} {:<30} toolchain", "name", "triple");
    }
    for target in NATIVE_TARGETS {
        let (selection, setting) = match target_tooling(target.triple)? {
            TargetTooling::InTreePe => ("in-tree-pe", None),
            TargetTooling::HostToolchain => ("host-toolchain", None),
            TargetTooling::ConfiguredCrossCompiler(name) => ("configured-cross-compiler", Some(name)),
            TargetTooling::DefaultCrossCompiler => ("default-cross-compiler", None),
        };
        if json {
            rows.push(serde_json::json!({
                "name": target.name, "aliases": target.aliases, "triple": target.triple,
                "platform": target.platform, "sdk": target.sdk,
                "toolchain": selection, "compiler_setting": setting,
            }));
        } else {
            let suffix = setting.map(|name| format!(" ({name})")).unwrap_or_default();
            println!("{:<16} {:<30} {selection}{suffix}", target.name, target.triple);
        }
    }
    if json {
        println!("{}", serde_json::json!({
            "format": "wang-targets/1", "host": host, "inspection": "configuration-only",
            "native": rows, "reserved": ["console"], "outside_current_native_scope": ["wasm"],
        }));
    } else {
        println!("cross compiler: TARGET_CC, then CC_<canonical_triple>, otherwise cc");
        println!("console: reserved; wasm: separate experimental backend, outside native scope");
    }
    Ok(())
}

fn ensure_empty_target(path: &Path, allow_existing: bool) -> Result<(), String> {
    if !allow_existing
        && path.exists()
        && path.read_dir().map(|mut d| d.next().is_some()).unwrap_or(false)
    {
        return Err(format!("{} already exists and is not empty", path.display()));
    }
    Ok(())
}

fn scaffold_default(path: &Path, lib: bool, allow_existing: bool) -> Result<(), String> {
    ensure_empty_target(path, allow_existing)?;
    std::fs::create_dir_all(path.join("src"))
        .map_err(|e| format!("cannot create {}: {}", path.display(), e))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("app")
        .to_string();
    let name = package_name(&name);
    let entry = if lib { "src/lib.wang" } else { "src/main.wang" };
    let manifest = format!(
        "[package]\nname = \"{}\"\nversion = \"0.1.0\"\nentry = \"{}\"\n\n[dependencies]\n",
        name, entry
    );
    std::fs::write(path.join("wang.toml"), manifest)
        .map_err(|e| format!("cannot write wang.toml: {}", e))?;
    let source = if lib {
        "// Wang library package. Export items with `pub`.\npub fn answer() -> int32 {\n    return 42;\n}\n".to_string()
    } else {
        format!(
            "fn main() {{\n    Io.Println(\"hello from {}\");\n}}\n",
            name
        )
    };
    std::fs::write(path.join(entry), source)
        .map_err(|e| format!("cannot write {}: {}", entry, e))?;
    std::fs::write(path.join(".gitignore"), "/build/\n/dist/\n")
        .map_err(|e| format!("cannot write .gitignore: {}", e))?;
    println!("created {} at {}", if lib { "library" } else { "package" }, path.display());
    Ok(())
}

/// A source extension is a regular library, not a runtime plugin host.
fn scaffold_extension(path: &Path, allow_existing: bool) -> Result<(), String> {
    use std::io::Write as _;
    ensure_empty_target(path, allow_existing)?;
    let name = package_name(path.file_name().and_then(|s| s.to_str()).unwrap_or("extension"));
    let manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/lib.wang\"\n\n[dependencies]\n"
    );
    let files = [
        ("src/lib.wang", include_str!("../templates/extension/lib.wang.in")),
        ("tests/lib.test.wang", include_str!("../templates/extension/lib.test.wang.in")),
        ("wang.toml", manifest.as_str()),
    ];
    for (rel, _) in files {
        let dest = path.join(rel);
        if dest.try_exists().map_err(|e| e.to_string())? {
            return Err(format!("refusing to overwrite {}", dest.display()));
        }
    }
    std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
    let root = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    for dir in ["src", "tests"] {
        let dest = path.join(dir);
        std::fs::create_dir_all(&dest)
            .map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
        if std::fs::canonicalize(&dest).map_err(|e| e.to_string())? != root.join(dir) {
            return Err(format!("extension directory redirected: {}", dest.display()));
        }
    }
    for (rel, contents) in files {
        let dest = path.join(rel);
        std::fs::File::create_new(&dest).and_then(|mut file| file.write_all(contents.as_bytes()))
            .map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
    }
    println!("created language extension {name} at {}", path.display());
    Ok(())
}

/// Scaffold a runnable hot-reload plugin: workspace descriptor, package
/// manifest with build hooks, entry, hot-swappable module, `*.test.wang`
/// suite and lifecycle hook scripts.
fn scaffold_plugin(path: &Path, allow_existing: bool) -> Result<(), String> {
    ensure_empty_target(path, allow_existing)?;
    for dir in ["src", "tests", "scripts"] {
        std::fs::create_dir_all(path.join(dir))
            .map_err(|_e| format!("cannot create {dir}: {}", path.display()))?;
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("plugin")
        .to_string();
    let name = package_name(&name);

    std::fs::write(
        path.join("wang.project.toml"),
        "# Workspace descriptor: lists member packages inside this repository.\n[workspace]\nmembers = [\".\"]\n",
    )
    .map_err(|e| format!("cannot write wang.project.toml: {}", e))?;

    std::fs::write(
        path.join("wang.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/main.wang\"\ndescription = \"Wang plugin scaffold\"\n\n[build]\nbefore = \"scripts/before.wang\"\nafter = \"scripts/after.wang\"\n"
        ),
    )
    .map_err(|e| format!("cannot write wang.toml: {}", e))?;

    std::fs::write(
        path.join("src").join("main.wang"),
        format!(
            "import \"plugin.wang\" as plugin;\n\nfn main() {{\n    Io.Println(\"plugin {name} ready: {{plugin.greeting()}}\");\n}}\n"
        ),
    )
    .map_err(|e| format!("cannot write src/main.wang: {}", e))?;

    std::fs::write(
        path.join("src").join("plugin.wang"),
        "// Hot-reloadable module: edit this file and reload the plugin to swap it in.\nhot var revision: int32 = 1;\n\npub fn greeting() -> string {\n    return \"hot-reloadable plugin (revision={revision})\";\n}\n",
    )
    .map_err(|e| format!("cannot write src/plugin.wang: {}", e))?;

    std::fs::write(
        path.join("tests").join("main.test.wang"),
        "import \"../src/plugin.wang\" as plugin;\n\n@Test\nfn greeting_is_non_empty() {\n    assert(plugin.greeting() != \"\");\n}\n",
    )
    .map_err(|e| format!("cannot write tests/main.test.wang: {}", e))?;

    std::fs::write(
        path.join("scripts").join("before.wang"),
        "fn main() {\n    Io.Println(\"[hook] before build\");\n}\n",
    )
    .map_err(|e| format!("cannot write scripts/before.wang: {}", e))?;

    std::fs::write(
        path.join("scripts").join("after.wang"),
        "fn main() {\n    Io.Println(\"[hook] after build\");\n}\n",
    )
    .map_err(|e| format!("cannot write scripts/after.wang: {}", e))?;

    std::fs::write(path.join(".gitignore"), "/build/\n/dist/\n")
        .map_err(|e| format!("cannot write .gitignore: {}", e))?;
    println!("created plugin at {}", path.display());
    Ok(())
}

fn cmd_get(path: &Path, update: bool) -> Result<(), String> {
    let project = Project::discover(path)?;
    print_git_resolution(manifest::resolve_all(&project, update)?);
    Ok(())
}

fn cmd_install_git_member(path: &Path, alias: &str, commit: &str) -> Result<(), String> {
    let project = Project::discover(path)?;
    print_git_resolution(manifest::install_git_member_source(&project, alias, commit)?);
    Ok(())
}

fn print_git_resolution(packages: Vec<PathBuf>) {
    println!("resolved {} package(s)", packages.len());
    for package in packages {
        println!("  {}", package.display());
    }
}

fn cmd_add(
    project_path: &Path,
    name: &str,
    git: Option<String>,
    tag: Option<String>,
    path: Option<String>,
) -> Result<(), String> {
    let project = Project::discover(project_path)?;
    let manifest_path = project.root.join("wang.toml");
    let mut text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("cannot read wang.toml: {}", e))?;
    let line = if let Some(path) = path {
        format!("{} = {{ path = \"{}\" }}\n", name, path)
    } else {
        let git = git.ok_or_else(|| "pass --git or --path".to_string())?;
        match tag {
            Some(tag) => format!("{} = {{ git = \"{}\", tag = \"{}\" }}\n", name, git, tag),
            None => format!("{} = {{ git = \"{}\" }}\n", name, git),
        }
    };
    if let Some(pos) = text.find("[dependencies]") {
        let insert = text[pos..]
            .find('\n')
            .map(|offset| pos + offset + 1)
            .unwrap_or(text.len());
        text.insert_str(insert, &line);
    } else {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("\n[dependencies]\n");
        text.push_str(&line);
    }
    std::fs::write(&manifest_path, text)
        .map_err(|e| format!("cannot write wang.toml: {}", e))?;
    println!("added dependency `{}`", name);
    Ok(())
}

fn cmd_clean(path: &Path) -> Result<(), String> {
    let project = Project::discover(path)?;
    for dir in ["build", "dist"] {
        let target = project.root.join(dir);
        if target.exists() {
            std::fs::remove_dir_all(&target)
                .map_err(|e| format!("cannot remove {}: {}", target.display(), e))?;
            println!("removed {}", target.display());
        }
    }
    Ok(())
}

fn cmd_docker_init(path: &Path, runtime: &str) -> Result<(), String> {
    let project = Project::discover(path)?;
    let dockerfile = project.root.join("Dockerfile");
    if dockerfile.exists() {
        return Err(format!(
            "{} already exists; refusing to overwrite",
            dockerfile.display()
        ));
    }
    let version = env!("CARGO_PKG_VERSION");
    let text = format!(
        r#"# Generated by `wang docker init`.
# Build:  wang docker build --tag wang-app:latest
# Run:    wang docker run   --tag wang-app:latest
FROM {runtime} AS fetch
ARG WANG_VERSION={version}
ARG TARGETARCH
RUN apk add --no-cache curl tar \
    && case "$TARGETARCH" in arm64) ARCH=aarch64 ;; *) ARCH=x86_64 ;; esac \
    && curl -fsSL "https://github.com/neko233-com/wang/releases/download/v${{WANG_VERSION}}/wang-${{WANG_VERSION}}-${{ARCH}}-unknown-linux-musl.tar.gz" -o /tmp/wang.tar.gz \
    && mkdir -p /out \
    && tar -xzf /tmp/wang.tar.gz -C /out \
    && find /out -name wang -type f -perm -111 -exec cp {{}} /out/wang \;

FROM {runtime}
RUN apk add --no-cache ca-certificates
COPY --from=fetch /out/wang /usr/local/bin/wang
WORKDIR /app
COPY . /app
ENTRYPOINT ["wang", "run", "."]
"#
    );
    std::fs::write(&dockerfile, text)
        .map_err(|e| format!("cannot write {}: {}", dockerfile.display(), e))?;
    let ignore = project.root.join(".dockerignore");
    if !ignore.exists() {
        std::fs::write(
            &ignore,
            "build/\ndist/\ntarget/\n.git/\n.deploy/\n*.wanglib\n",
        )
        .map_err(|e| format!("cannot write {}: {}", ignore.display(), e))?;
    }
    println!("wrote {}", dockerfile.display());
    println!("wrote {}", ignore.display());
    Ok(())
}

fn docker_root(path: &Path) -> Result<PathBuf, String> {
    let project = Project::discover(path)?;
    if !project.root.join("Dockerfile").exists() {
        return Err(format!(
            "{} has no Dockerfile; run `wang docker init` first",
            project.root.display()
        ));
    }
    Ok(project.root)
}

fn cmd_docker_build(path: &Path, tag: &str) -> Result<(), String> {
    let root = docker_root(path)?;
    let status = std::process::Command::new("docker")
        .current_dir(&root)
        .arg("build")
        .arg("-t")
        .arg(tag)
        .arg(".")
        .status()
        .map_err(|e| format!("cannot run docker: {}", e))?;
    if !status.success() {
        return Err(format!("docker build failed with {}", status));
    }
    println!("built image {}", tag);
    Ok(())
}

fn cmd_docker_run(path: &Path, tag: &str, args: &[String]) -> Result<(), String> {
    docker_root(path)?;
    let status = std::process::Command::new("docker")
        .arg("run")
        .arg("--rm")
        .arg(tag)
        .args(args)
        .status()
        .map_err(|e| format!("cannot run docker: {}", e))?;
    if !status.success() {
        return Err(format!("docker run failed with {}", status));
    }
    Ok(())
}
