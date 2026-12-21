pub mod ast;
pub mod analysis;
pub mod builtin_packages;
pub mod builtins;
pub mod ffi;
pub mod ffi_abi;
pub mod ffi_loader;
pub mod ffi_ptr;
pub mod checker;
pub mod driver;
pub mod effects;
pub mod layout;
pub mod flow;
pub mod foundation;
pub mod editor;
pub mod edit_plan;
pub mod formatter;
pub mod hybrid;
pub mod host;
mod hot_schema;
pub mod interp;
pub mod trap;
pub mod stable_symbols;
pub mod ir;
pub mod json_order;
pub mod lexer;
pub mod loader;
pub mod logging;
pub mod package_graph;
pub mod manifest;
pub mod parser;
pub mod profiler;
pub mod project;
pub mod project_shards;
pub mod record;
pub mod reflection;
pub mod scheduler;
// Private Windows owned-handle completion experiment; no Wang API.
#[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod local_io;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod timer_queue;
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
mod arc_task_handoff;
mod checked_task_leaf;
mod scoped_failure;
pub mod source;
pub mod tasks;
pub mod testing;
pub mod types;
#[doc(hidden)]
pub mod unicode_case;
mod simd_bytes;
mod runtime_info;
pub mod value;
pub mod wasm_bundle;
pub mod wanglib;

#[cfg(not(target_arch = "wasm32"))]
pub mod net;
#[cfg(not(target_arch = "wasm32"))]
pub mod httpc;
#[cfg(not(target_arch = "wasm32"))]
pub mod server;
pub mod ownership;

pub use checker::{check, CheckedProject, ModuleUnit};
pub use analysis::{AnalysisSink, AnalysisState};
pub use driver::{build, Build};
pub use host::{BufferHost, Host, StdHost};
pub use interp::{RuntimeError, Vm};
pub use profiler::{ProfileEntry, Profiler};
pub use source::{render_diagnostics, Diagnostic, SourceFile, Span};
pub use types::Type;
pub use value::Value;
