//! Local TLS HTTPS Git smart-HTTP fixture with a private test CA. Exercises
//! real `https://` package acquisition over loopback `git upload-pack --stateless-rpc`.
#![cfg(unix)]

#[allow(dead_code)]
mod support;

use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

const CA_PEM: &[u8] = include_bytes!("fixtures/https/ca.pem");
const SERVER_DER: &[u8] = include_bytes!("fixtures/https/server.der");
const SERVER_KEY_DER: &[u8] = include_bytes!("fixtures/https/server.key.der");

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("git-https-fixture"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join("empty.gitconfig"))
        .env("GIT_CONFIG_COUNT", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

struct Server {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn read_request(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
) -> Option<(String, String, HashMap<String, String>, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = match stream.read(&mut chunk) { Ok(n) => n, Err(e) => { eprintln!("HTTPS DEBUG read err: {e}"); return None; } };
        if n == 0 || buf.len() > 64 * 1024 {
            eprintln!("HTTPS DEBUG eof/oversize n={n} len={}", buf.len());
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let body_start = header_end + 4;
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let length = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[body_start..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    Some((method, target, headers, body))
}

fn handle_request(
    root: &Path,
    method: &str,
    target: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> Result<(String, Vec<u8>), String> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let (repo_rel, action) = if let Some(rel) = path.strip_prefix('/').and_then(|p| p.strip_suffix("/info/refs")) {
        (rel, "info/refs")
    } else if let Some(rel) = path.strip_prefix('/').and_then(|p| p.strip_suffix("/git-upload-pack")) {
        (rel, "git-upload-pack")
    } else {
        return Err(format!("unsupported smart HTTP path {path}"));
    };
    let repo = root.join(repo_rel);
    let run_git = |args: &[&str], input: Option<&[u8]>| -> Result<Vec<u8>, String> {
        let mut cmd = Command::new("git");
        cmd.current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("empty.gitconfig"))
            .env("GIT_CONFIG_COUNT", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(args);
        if let Some(protocol) = headers.get("git-protocol") {
            cmd.env("GIT_PROTOCOL", protocol);
        }
        if input.is_some() {
            cmd.stdin(Stdio::piped());
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("spawn git upload-pack: {e}"))?;
        if let Some(input) = input {
            child.stdin.take().unwrap().write_all(input).map_err(|e| e.to_string())?;
        }
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!("git upload-pack failed: {}", String::from_utf8_lossy(&output.stderr)));
        }
        Ok(output.stdout)
    };
    let (content_type, response_body) = if method == "GET" && action == "info/refs" && query == "service=git-upload-pack" {
        let mut advert = Vec::new();
        let service = "# service=git-upload-pack\n";
        advert.extend_from_slice(format!("{:04x}{}", 4 + service.len(), service).as_bytes());
        advert.extend_from_slice(b"0000");
        advert.extend_from_slice(&run_git(
            &["upload-pack", "--stateless-rpc", "--advertise-refs", repo.to_str().unwrap()],
            None,
        )?);
        ("application/x-git-upload-pack-advertisement", advert)
    } else if method == "POST" && action == "git-upload-pack" {
        let output = run_git(&["upload-pack", "--stateless-rpc", repo.to_str().unwrap()], Some(body))?;
        ("application/x-git-upload-pack-result", output)
    } else {
        return Err(format!("unsupported request {method} {target}"));
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response_body.len()
    );
    Ok((head, response_body))
}

fn start_server(root: PathBuf) -> Server {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cert = CertificateDer::from(SERVER_DER.to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(SERVER_KEY_DER.to_vec()));
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("tls versions")
    .with_no_client_auth()
    .with_single_cert(vec![cert], key)
    .expect("server tls config");
    let config = Arc::new(config);
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let thread = thread::spawn(move || {
        while !stop_thread.load(Ordering::SeqCst) {
            let (tcp, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => continue,
            };
            let _ = tcp.set_nonblocking(false);
            let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
            let _ = tcp.set_write_timeout(Some(Duration::from_secs(10)));
            let Ok(conn) = rustls::ServerConnection::new(Arc::clone(&config)) else { continue };
            let mut stream = rustls::StreamOwned::new(conn, tcp);
            let Some((method, target, headers, body)) = read_request(&mut stream) else { continue };
            let Ok((response_head, response_body)) = handle_request(&root, &method, &target, &headers, &body) else { continue };
            let _ = stream.write_all(response_head.as_bytes());
            let _ = stream.write_all(&response_body);
            let _ = stream.flush();
        }
    });
    Server { port, stop, thread: Some(thread) }
}

fn wang(app: &Path, home: &Path, extra_env: &[(&str, &str)], args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wang"));
    cmd.current_dir(app)
        .env("WANG_HOME", home)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", app.join("empty.gitconfig"))
        .env("GIT_CONFIG_COUNT", "0");
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    cmd.args(args).output().unwrap()
}

fn write_app(app: &Path, url: &str) {
    fs::create_dir_all(app).unwrap();
    fs::write(app.join("empty.gitconfig"), "").unwrap();
    fs::write(
        app.join("wang.toml"),
        format!("[package]\nname='app'\nentry='main.wang'\n[dependencies]\nlib = {{ git = '{url}', branch = 'main' }}\n"),
    )
    .unwrap();
    fs::write(app.join("main.wang"), "import lib;\nfn main() { Io.Println(lib.answer()); }\n").unwrap();
}

#[test]
fn https_origin_installs_verifies_tls_and_updates_over_local_fixture() {
    let scratch = Scratch::new();
    fs::write(scratch.0.join("empty.gitconfig"), "").unwrap();
    let origin = scratch.0.join("origin");
    fs::create_dir_all(&origin).unwrap();
    git(&scratch.0, &["init", "-q", "--initial-branch=main", "--template=", origin.to_str().unwrap()]);
    fs::write(
        origin.join("wang.toml"),
        "[package]\nname='library'\nentry='lib.wang'\n",
    )
    .unwrap();
    fs::write(origin.join("lib.wang"), "pub fn answer() -> int { return 7; }\n").unwrap();
    git(&origin, &["add", "wang.toml", "lib.wang"]);
    git(&origin, &["commit", "-qm", "v1"]);
    let served = scratch.0.join("served");
    fs::create_dir_all(&served).unwrap();
    git(
        &scratch.0,
        &["clone", "-q", "--bare", origin.to_str().unwrap(), served.join("repo.git").to_str().unwrap()],
    );
    let server = start_server(served.clone());
    let ca = scratch.0.join("ca.pem");
    fs::write(&ca, CA_PEM).unwrap();
    let ca = ca.to_str().unwrap();
    let url = format!("https://127.0.0.1:{}/repo.git", server.port);
    let app = scratch.0.join("app");
    let home = scratch.0.join("home");
    write_app(&app, &url);

    // Missing CA must fail before any lock is written.
    let untrusted = wang(&app, &home, &[("GIT_ALLOW_PROTOCOL", "https")], &["get", ".", "--update"]);
    assert!(!untrusted.status.success(), "{untrusted:?}");
    assert!(!app.join("wang.lock").exists());
    // GIT_SSL_NO_VERIFY is scrubbed; it must not disable certificate checks.
    let bypass = wang(
        &app,
        &home,
        &[("GIT_ALLOW_PROTOCOL", "https"), ("GIT_SSL_NO_VERIFY", "1")],
        &["get", ".", "--update"],
    );
    assert!(!bypass.status.success(), "{bypass:?}");
    assert!(!app.join("wang.lock").exists());

    let trusted = wang(
        &app,
        &home,
        &[("GIT_ALLOW_PROTOCOL", "https"), ("GIT_SSL_CAINFO", ca)],
        &["get", ".", "--update"],
    );
    assert!(trusted.status.success(), "{trusted:?}");
    let lock = fs::read_to_string(app.join("wang.lock")).unwrap();
    let run = wang(&app, &home, &[("GIT_ALLOW_PROTOCOL", "none")], &["run", "main.wang"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"7\n");

    // Advance the origin and refresh the served bare repository.
    fs::write(origin.join("lib.wang"), "pub fn answer() -> int { return 9; }\n").unwrap();
    git(&origin, &["add", "lib.wang"]);
    git(&origin, &["commit", "-qm", "v2"]);
    let bare = served.join("repo.git");
    git(
        &scratch.0,
        &["--git-dir", bare.to_str().unwrap(), "fetch", "-q", "--no-tags", "origin", "+refs/heads/main:refs/heads/main"],
    );
    let advanced = wang(
        &app,
        &home,
        &[("GIT_ALLOW_PROTOCOL", "https"), ("GIT_SSL_CAINFO", ca)],
        &["get", ".", "--update"],
    );
    assert!(advanced.status.success(), "{advanced:?}");
    assert_ne!(fs::read_to_string(app.join("wang.lock")).unwrap(), lock);
    let run = wang(&app, &home, &[("GIT_ALLOW_PROTOCOL", "none")], &["run", "main.wang"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"9\n");
}
