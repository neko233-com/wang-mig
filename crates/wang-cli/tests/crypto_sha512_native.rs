use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

#[allow(dead_code)]
mod support;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(support::exclusive_temp_dir("sha512-native"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const VECTORS: &[(usize, &str)] = &[
    (
        0,
        "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
    ),
    (
        3,
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
    ),
    (
        111,
        "fa9121c7b32b9e01733d034cfc78cbf67f926c7ed83e82200ef86818196921760b4beff48404df811b953828274461673c68d04e297b0eb7b2b4d60fc6b566a2",
    ),
    (
        112,
        "c01d080efd492776a1c43bd23dd99d0a2e626d481e16782e75d54c2503b5dc32bd05f0f1ba33e568b88fd2d970929b719ecbb152f58f130a407c8830604b70ca",
    ),
    (
        128,
        "b73d1929aa615934e61a871596b3f3b33359f42b8175602e89f7e06e5f658a243667807ed300314b95cacdd579f3e33abdfbe351909519a846d465c59582f321",
    ),
    (
        200,
        "4b11459c33f52a22ee8236782714c150a3b2c60994e9acee17fe68947a3e6789f31e7668394592da7bef827cddca88c4e6f86e4df7ed1ae6cba71f3e98faee9f",
    ),
];

fn source() -> String {
    let mut source = String::from("fn main() {\n");
    for (len, _) in VECTORS {
        let text = if *len == 3 {
            "abc".to_owned()
        } else {
            "a".repeat(*len)
        };
        source.push_str(&format!("    Io.Println(Crypto.Sha512(\"{text}\"));\n"));
    }
    source.push_str("}\n");
    source
}

fn expected() -> Vec<u8> {
    let mut out = String::new();
    for (_, digest) in VECTORS {
        out.push_str(digest);
        out.push('\n');
    }
    out.into_bytes()
}

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(dir)
        .env("WANG_HOME", dir.join("wang-home"))
        .env_remove("WANG_AOT_CC")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn sha512_matches_vm_wbc_and_native() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    fs::write(dir.join("main.wang"), source()).unwrap();
    let expected = expected();

    let vm = cli(dir, &["run", "main.wang"]);
    assert!(vm.status.success(), "{vm:?}");
    assert_eq!(vm.stdout, expected);
    assert!(vm.stderr.is_empty(), "{vm:?}");

    support::wbc_archive(dir, "main.wang", "sha512.wanglib");
    let wbc = cli(dir, &["run", "sha512.wanglib"]);
    assert!(wbc.status.success(), "{wbc:?}");
    assert_eq!(wbc.stdout, expected);
    assert!(wbc.stderr.is_empty(), "{wbc:?}");

    #[cfg(any(
        target_os = "macos",
        target_os = "linux",
        all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")
    ))]
    {
        let build = cli(dir, &["build", "main.wang", "--no-plugins", "-o", "out"]);
        assert!(build.status.success(), "{build:?}");
        let pack: Value =
            serde_json::from_slice(&fs::read(dir.join("out/wang.pack.json")).unwrap()).unwrap();
        assert_eq!(pack["target"], "bin-aot");
        let image = pack["retention"]["image"]["file"].as_str().unwrap();
        let native = Command::new(dir.join("out").join(image))
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, expected);
        assert!(native.stderr.is_empty(), "{native:?}");
    }
}
