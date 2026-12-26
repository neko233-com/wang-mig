use std::io::{self, Write};

use crate::value::Value;

/// The host interface. The interpreter talks to the outside world only
/// through this trait, which makes it embeddable in a game engine and in
/// WebAssembly.
pub trait Host {
    fn print(&mut self, text: &str);
    fn eprint(&mut self, text: &str);
    fn now_ms(&mut self) -> i64;

    /// Elapsed monotonic time for ordinary native-hosted VM queries.
    /// The default retains the process-wide origin, established by the
    /// first default query. A game host can supply its own elapsed clock.
    /// This does not control sleeping, task deadlines, or standalone AOT.
    #[cfg(not(target_arch = "wasm32"))]
    fn monotonic_elapsed(&mut self) -> std::time::Duration {
        use std::sync::OnceLock;
        use std::time::Instant;
        static BASE: OnceLock<Instant> = OnceLock::new();
        BASE.get_or_init(Instant::now).elapsed()
    }
    fn sleep_ms(&mut self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    fn read_line(&mut self) -> Option<String> {
        let mut line = String::new();
        match io::stdin().read_line(&mut line) {
            Ok(0) => None,
            Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_string()),
            Err(_) => None,
        }
    }
    /// Read all remaining stdin bytes to EOF, preserving newlines and blank
    /// lines (unlike `read_line`, which maps blank lines and EOF both to "").
    fn read_all_stdin(&mut self) -> Option<String> {
        use std::io::Read;
        let mut buf = Vec::new();
        let mut sin = io::stdin();
        match sin.read_to_end(&mut buf) {
            Ok(_) => Some(String::from_utf8_lossy(&buf).into_owned()),
            Err(_) => None,
        }
    }

    /// Read one available chunk (up to `max` bytes) from raw stdin without
    /// waiting for EOF or filling the whole buffer (pipe-friendly).
    fn read_stdin_chunk(&mut self, max: usize) -> Option<Vec<u8>> {
        use std::io::Read;
        let mut buf = vec![0u8; max.max(1)];
        match io::stdin().read(&mut buf) {
            Ok(n) => { buf.truncate(n); Some(buf) },
            Err(_) => None,
        }
    }
    fn args(&self) -> Vec<String> {
        std::env::args().skip(1).collect()
    }
    fn env(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
    /// The VM passes the selected declaration, not a cached signature by
    /// name. Existing hosts can keep their untyped binding unchanged.
    fn call_extern_checked(
        &mut self,
        name: &str,
        args: &[Value],
        _result: &crate::types::Type,
    ) -> Result<Value, String> {
        self.call_extern(name, args)
    }

    /// Called for `extern fn` declarations. The default rejects unknown hosts.
    fn call_extern(&mut self, name: &str, _args: &[Value]) -> Result<Value, String> {
        Err(format!("extern function `{}` is not bound by the host", name))
    }

    /// Whether raw native pointer / dynamic-library builtins (`Ptr.*`,
    /// `Lib.*`) are admitted. Default open; embed hosts override with the
    /// configured NativePointer policy.
    fn allow_native_pointer(&self) -> bool {
        true
    }

    /// Resolve a filesystem path for a builtin open, write or list, applying
    /// the host sandbox root and path allowlist. Returns the path `std::fs`
    /// should use. Default returns the caller path unchanged; embed hosts
    /// enforce containment and the allowlist.
    fn resolve_fs_path(&self, path: &str) -> Result<String, String> {
        Ok(path.to_string())
    }

    /// Optional host virtual-filesystem bridge for `Sys.Fs*` operations.
    /// Game engines/Web hosts implement this to redirect sandboxed `fs`/`io`
    /// calls to an engine VFS without touching the host OS. Return `Some` with
    /// the complete `{ok,kind,message,path,value}` JSON envelope to intercept;
    /// `None` keeps the default native filesystem path.
    fn sys_fs_bridge(&mut self, _op: &str, _args: &[Value]) -> Option<Result<Value, String>> {
        None
    }
}

pub struct StdHost {
    out: Box<dyn Write + Send>,
    err: Box<dyn Write + Send>,
    args: Vec<String>,
}

impl StdHost {
    pub fn new() -> Self {
        Self {
            out: Box::new(io::stdout()),
            err: Box::new(io::stderr()),
            args: std::env::args().skip(2).collect(),
        }
    }

    #[cfg(all(test, target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn with_fixture_stdout(output: impl Write + Send + 'static) -> Self {
        Self { out: Box::new(output), ..Self::with_args(vec![]) }
    }

    pub fn with_args(args: Vec<String>) -> Self {
        Self {
            out: Box::new(io::stdout()),
            err: Box::new(io::stderr()),
            args,
        }
    }
}

impl Default for StdHost {
    fn default() -> Self {
        Self::new()
    }
}

impl Host for StdHost {
    fn print(&mut self, text: &str) {
        let _ = self.out.write_all(text.as_bytes());
        let _ = self.out.flush();
    }

    fn eprint(&mut self, text: &str) {
        let _ = self.err.write_all(text.as_bytes());
        let _ = self.err.flush();
    }

    fn now_ms(&mut self) -> i64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn read_line(&mut self) -> Option<String> {
        let mut line = String::new();
        match io::stdin().read_line(&mut line) {
            Ok(0) => None,
            Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_string()),
            Err(_) => None,
        }
    }
    /// Read all remaining stdin bytes to EOF, preserving newlines and blank
    /// lines (unlike `read_line`, which maps blank lines and EOF both to "").
    fn read_all_stdin(&mut self) -> Option<String> {
        use std::io::Read;
        let mut buf = Vec::new();
        let mut sin = io::stdin();
        match sin.read_to_end(&mut buf) {
            Ok(_) => Some(String::from_utf8_lossy(&buf).into_owned()),
            Err(_) => None,
        }
    }

    fn args(&self) -> Vec<String> {
        self.args.clone()
    }
}

/// Host that captures output. Used by tests, the parallel test runner and
/// the Wasm runtime.
#[derive(Default)]
pub struct BufferHost {
    pub out: String,
    pub err: String,
    pub args: Vec<String>,
    pub env_vars: Vec<(String, String)>,
    pub now_ms: i64,
}

impl BufferHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn take_out(&mut self) -> String {
        std::mem::take(&mut self.out)
    }

    pub fn take_err(&mut self) -> String {
        std::mem::take(&mut self.err)
    }
}

impl Host for BufferHost {
    fn print(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn eprint(&mut self, text: &str) {
        self.err.push_str(text);
    }

    fn now_ms(&mut self) -> i64 {
        self.now_ms
    }

    fn sleep_ms(&mut self, _ms: u64) {}

    fn read_line(&mut self) -> Option<String> {
        None
    }

    fn args(&self) -> Vec<String> {
        self.args.clone()
    }

    fn env(&self, key: &str) -> Option<String> {
        self.env_vars
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }
}
