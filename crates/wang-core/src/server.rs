//! Threaded TCP server for the `server.*` builtins.
//!
//! Concurrency model: one acceptor OS thread + one worker OS thread per live
//! connection. Readiness multiplexing (epoll / IOCP / kqueue) is a performance
//! optimization outside the package contract; host bridges/profile masks cover
//! targets that cannot host acceptor workers (for example WebAssembly).
//!
//! Wire protocol (binary, length-prefixed, no JSON):
//!
//! ```text
//! frame  = u32 LE payload_len | payload
//! rpc payload = params bytes (mode selected when starting the server)
//! ```
//!
//! Built-in methods:
//! - `echo`  : reply payload is the request payload unchanged.
//! - `add`   : params = two i64 LE (16 bytes); reply = one i64 LE sum (8 bytes).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(windows)]
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

struct ServerInner {
    listener: Option<TcpListener>,
    acceptor: Option<thread::JoinHandle<()>>,
    addr: String,
    conns: HashMap<usize, Arc<std::net::TcpStream>>,
    drained: Arc<Condvar>,
    #[cfg(windows)]
    forced: Arc<AtomicBool>,
    stopping: bool,
    active: Arc<AtomicUsize>,
    failed: Arc<AtomicUsize>,
    mode: String,
}

impl ServerInner {
    fn new(listener: TcpListener) -> Self {
        let addr = listener
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| "unknown".to_string());
        Self {
            listener: Some(listener),
            acceptor: None,
            addr,
            conns: HashMap::new(),
            drained: Arc::new(Condvar::new()),
            #[cfg(windows)]
            forced: Arc::new(AtomicBool::new(false)),
            stopping: false,
            active: Arc::new(AtomicUsize::new(0)),
            failed: Arc::new(AtomicUsize::new(0)),
            mode: "echo".to_string(),
        }
    }
}

pub struct ServerRegistry {
    servers: HashMap<i64, Arc<Mutex<ServerInner>>>,
    next: i64,
}

impl Default for ServerRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerRegistry {
    pub fn new() -> Self {
        Self {
            servers: HashMap::new(),
            next: 1,
        }
    }

    pub fn bind(&mut self, addr: &str) -> Result<i64, String> {
        let listener = TcpListener::bind(addr).map_err(|e| format!("bind {}: {}", addr, e))?;
        let id = self.next;
        self.next += 1;
        self.servers
            .insert(id, Arc::new(Mutex::new(ServerInner::new(listener))));
        Ok(id)
    }

    pub fn start(&mut self, id: i64, mode: &str) -> Result<(), String> {
        let inner = self
            .servers
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("unknown server handle {}", id))?;
        let listener = {
            let mut g = inner.lock().unwrap();
            let listener = g
                .listener
                .take()
                .ok_or_else(|| format!("server {id} already started"))?;
            listener.set_nonblocking(true).map_err(|e| e.to_string())?;
            g.mode = mode.to_owned();
            listener
        };
        let owner = inner.clone();
        let acceptor = thread::Builder::new()
            .spawn(move || {
                let mut next = 0usize;
                while !inner.lock().unwrap().stopping {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if stream.set_nonblocking(cfg!(windows)).is_err() {
                                continue;
                            }
                            let _ = stream.set_nodelay(true);
                            let conn = Arc::new(stream);
                            let index = next;
                            next += 1;
                            let mut g = inner.lock().unwrap();
                            if g.stopping {
                                break;
                            }
                            g.conns.insert(index, conn.clone());
                            g.active.fetch_add(1, Ordering::SeqCst);
                            let worker = inner.clone();
                            if thread::Builder::new()
                                .spawn(move || {
                                    serve_conn(&conn, &worker);
                                    let mut g = worker.lock().unwrap();
                                    g.conns.remove(&index);
                                    g.active.fetch_sub(1, Ordering::SeqCst);
                                    if g.conns.is_empty() {
                                        g.drained.notify_all();
                                    }
                                })
                                .is_err()
                            {
                                g.active.fetch_sub(1, Ordering::SeqCst);
                                g.failed.fetch_add(1, Ordering::SeqCst);
                                g.conns.remove(&index);
                            }
                        }
                        Err(_) => thread::sleep(Duration::from_millis(1)),
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        owner.lock().unwrap().acceptor = Some(acceptor);
        Ok(())
    }

    /// Stop accepting, drain in-flight connections up to `drain_ms`, then
    /// force-close the rest. Returns elapsed wall time in microseconds.
    pub fn shutdown(&mut self, id: i64, drain_ms: i64) -> Result<i64, String> {
        let inner = self
            .servers
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("unknown server handle {}", id))?;
        {
            let mut g = inner.lock().unwrap();
            g.stopping = true;
            g.listener.take();
        }
        let start = Instant::now();
        let acceptor = inner.lock().unwrap().acceptor.take();
        if let Some(handle) = acceptor {
            let _ = handle.join();
        }
        let timeout = Duration::from_millis(drain_ms.max(0) as u64);
        let g = inner.lock().unwrap();
        let drained = g.drained.clone();
        let (g, _) = drained.wait_timeout_while(
            g, timeout.saturating_sub(start.elapsed()), |s| !s.conns.is_empty()
        ).unwrap();
        #[cfg(windows)]
        g.forced.store(true, Ordering::Release);
        for stream in g.conns.values() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        // The worker owns removal. Do not return a stale active count or
        // release the registry while its workers are still unregistering.
        drop(drained.wait_while(g, |s| !s.conns.is_empty()).unwrap());
        Ok(start.elapsed().as_micros() as i64)
    }

    pub fn count(&self, id: i64) -> Result<i64, String> {
        let inner = self
            .servers
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("unknown server handle {}", id))?;
        let n = inner.lock().unwrap().active.load(Ordering::SeqCst) as i64;
        Ok(n)
    }

    pub fn addr(&self, id: i64) -> Result<String, String> {
        let inner = self
            .servers
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("unknown server handle {}", id))?;
        let a = inner.lock().unwrap().addr.clone();
        Ok(a)
    }

    pub fn failures(&self, id: i64) -> Result<i64, String> {
        let inner = self
            .servers
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("unknown server handle {}", id))?;
        let n = inner.lock().unwrap().failed.load(Ordering::SeqCst) as i64;
        Ok(n)
    }
}

/// Length-prefixed frame: `u32 LE payload_len | payload`. Used by the Wang
/// RPC client; no intermediate string is produced.
pub fn frame_encode(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Read a `u32 LE` frame length from the first 4 bytes. Returns -1 on a short
/// header.
pub fn frame_len(buf: &[u8]) -> i64 {
    if buf.len() < 4 {
        return -1;
    }
    u32::from_le_bytes(buf[0..4].try_into().unwrap()) as i64
}

/// Pack two i64 as 16 bytes of little-endian pair (RPC params for `add`).
pub fn pack_i64_pair(a: i64, b: i64) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&a.to_le_bytes());
    out.extend_from_slice(&b.to_le_bytes());
    out
}

/// Read the first i64 little-endian from a reply buffer; 0 on a short buffer.
pub fn unpack_i64(buf: &[u8]) -> i64 {
    if buf.len() < 8 {
        return 0;
    }
    i64::from_le_bytes(buf[0..8].try_into().unwrap())
}

// On Winsock, shutdown alone does not cancel an already blocking recv.
// Keep frame progress in read_exact/write_all and poll only on WouldBlock.
struct RpcIo<'a> {
    stream: &'a std::net::TcpStream,
    #[cfg(windows)]
    forced: &'a AtomicBool,
}

impl RpcIo<'_> {
    #[cfg(windows)]
    fn retry<F>(&self, writing: bool, mut io: F) -> std::io::Result<usize>
    where
        F: FnMut(&mut &std::net::TcpStream) -> std::io::Result<usize>,
    {
        use std::os::windows::io::AsRawSocket;
        #[repr(C)]
        struct PollFd { socket: usize, events: i16, revents: i16 }
        #[link(name = "ws2_32")]
        unsafe extern "system" {
            fn WSAPoll(fds: *mut PollFd, count: u32, timeout_ms: i32) -> i32;
        }
        let mut fd = PollFd {
            socket: self.stream.as_raw_socket() as usize,
            events: if writing { 0x0010 } else { 0x0100 }, // POLLWRNORM / POLLRDNORM
            revents: 0,
        };
        let mut stream = self.stream;
        while !self.forced.load(Ordering::Acquire) {
            match io(&mut stream) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                result => return result,
            }
            // SAFETY: one initialized WSAPOLLFD, borrowed socket remains
            // alive, and the synchronous call does not retain the pointer.
            if unsafe { WSAPoll(&mut fd, 1, 20) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Err(std::io::ErrorKind::ConnectionAborted.into())
    }
}

impl Read for RpcIo<'_> {
    fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
        #[cfg(windows)]
        { self.retry(false, |s| s.read(dst)) }
        #[cfg(not(windows))]
        { self.stream.read(dst) }
    }
}

impl Write for RpcIo<'_> {
    fn write(&mut self, src: &[u8]) -> std::io::Result<usize> {
        #[cfg(windows)]
        { self.retry(true, |s| s.write(src)) }
        #[cfg(not(windows))]
        { self.stream.write(src) }
    }

    fn flush(&mut self) -> std::io::Result<()> { self.stream.flush() }
}

fn dispatch(mode: &str, payload: &[u8]) -> Vec<u8> {
    match mode {
        "add" => {
            if payload.len() < 16 {
                return Vec::new();
            }
            let a = i64::from_le_bytes(payload[0..8].try_into().unwrap());
            let b = i64::from_le_bytes(payload[8..16].try_into().unwrap());
            a.wrapping_add(b).to_le_bytes().to_vec()
        }
        _ => payload.to_vec(),
    }
}

fn serve_conn(conn: &Arc<std::net::TcpStream>, inner: &Arc<Mutex<ServerInner>>) {
    let state = inner.lock().unwrap();
    let mode = state.mode.clone();
    #[cfg(windows)]
    let forced = state.forced.clone();
    drop(state);
    let mut stream = RpcIo {
        stream: conn,
        #[cfg(windows)]
        forced: &forced,
    };
    let mut len_buf = [0u8; 4];
    loop {
        if stream.read_exact(&mut len_buf).is_err() {
            break;
        }
        let n = u32::from_le_bytes(len_buf) as usize;
        if n == 0 || n > 16 * 1024 * 1024 {
            break;
        }
        let mut payload = vec![0u8; n];
        if stream.read_exact(&mut payload).is_err() {
            break;
        }
        let reply = dispatch(&mode, &payload);
        let header = (reply.len() as u32).to_le_bytes();
        if stream.write_all(&header).is_err() || stream.write_all(&reply).is_err() {
            break;
        }
    }
}

impl Drop for ServerRegistry {
    fn drop(&mut self) {
        for id in self.servers.keys().copied().collect::<Vec<_>>() {
            let _ = self.shutdown(id, 0);
        }
    }
}
