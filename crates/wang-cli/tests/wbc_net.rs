use std::{fs, path::PathBuf, process::{Command, Output}};

#[allow(dead_code)]
mod support;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("wbc-net"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(dir)
        .env("WANG_HOME", dir.join("wang-home"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn net_loopback_and_http_helpers_match_vm_and_wbc() {
    let scratch = Scratch::new();
    let net = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/Net.wang"),
    )
    .unwrap();
    fs::write(scratch.0.join("main.wang"), net).unwrap();
    let vm = cli(&scratch.0, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    support::wbc_archive(&scratch.0, "main.wang", "net.wanglib");
    let wbc = cli(&scratch.0, &["run", "net.wanglib"]);
    assert!(wbc.status.success(), "{wbc:?}");
    let normalize = |out: &Output| {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|line| {
                if let Some(rest) = line.strip_prefix("tcp listen 127.0.0.1:") {
                    format!("tcp listen 127.0.0.1:{}", if rest.chars().all(|c| c.is_ascii_digit()) { "<port>" } else { rest })
                } else {
                    line.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(normalize(&vm), normalize(&wbc));
    assert!(String::from_utf8_lossy(&vm.stdout).contains("tcp got=ping"));
    assert!(String::from_utf8_lossy(&vm.stdout).contains("udp got=pong"));

    let http = r#"
fn main() {
    let req = "GET /a/b?x=1 HTTP/1.1\r\nHost: example.test\r\n\r\n";
    Io.Println(Http.Method(req));
    Io.Println(Http.Path(req));
    Io.Println(Http.Query(req));
    Io.Println(Http.Header(req, "Host"));
    Io.Println(Http.Response(200, "text/plain", "ok").Len() > 0);
}
"#;
    fs::write(scratch.0.join("http.wang"), http).unwrap();
    let vm = cli(&scratch.0, &["run", "http.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    support::wbc_archive(&scratch.0, "http.wang", "http.wanglib");
    let wbc = cli(&scratch.0, &["run", "http.wanglib"]);
    assert!(wbc.status.success(), "{wbc:?}");
    assert_eq!(vm.stdout, wbc.stdout);
    assert_eq!(
        String::from_utf8_lossy(&vm.stdout),
        "GET\n/a/b\nx=1\nexample.test\ntrue\n"
    );
}
