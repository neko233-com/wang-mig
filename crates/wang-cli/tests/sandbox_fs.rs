//! Source and archive children operate on independent, disposable roots.
mod support;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn native_delete_rejects_sandbox_root_before_walking() {
    let serial = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let temp = std::env::temp_dir().join(format!("wang-root-{}-{serial}", std::process::id()));
    fs::create_dir(&temp).unwrap();
    let scratch = Scratch(temp);
    let root = scratch.0.join("sandbox");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("child")).unwrap();
    fs::write(root.join("child/keep"), b"sentinel").unwrap();
    fs::write(scratch.0.join("probe.wang"), r#"
import fs;
fn main() {
    fs.grant("delete");
    AssertEq(Json.AsString(Json.Get(Sys.FsRemove("."), "kind")), "SandboxViolation");
    AssertEq(Json.AsString(Json.Get(Sys.FsRemoveAll("child/.."), "kind")), "SandboxViolation");
}
"#).unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_wang")).current_dir(&scratch.0)
        .args(["build-bin", "probe.wang", "--backend=native", "--no-plugins", "-o", "bin"])
        .output().unwrap();
    assert!(build.status.success(), "{build:?}");
    let run = Command::new(scratch.0.join("bin/probe.exe"))
        .current_dir(&root).env("WANG_SANDBOX", &root).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(fs::read(root.join("child/keep")).unwrap(), b"sentinel");
}

#[test]
fn vm_resolves_relative_entries_from_the_canonical_sandbox_root() {
    let serial = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let temp = std::env::temp_dir().join(format!("wang-alias-{}-{serial}", std::process::id()));
    fs::create_dir(&temp).unwrap();
    let scratch = Scratch(temp);
    fs::create_dir(scratch.0.join("sandbox")).unwrap();
    fs::write(scratch.0.join("sandbox/local"), b"inside").unwrap();
    fs::write(scratch.0.join("local"), b"outside").unwrap();
    fs::write(scratch.0.join("probe.wang"), r#"
import fs;
fn main() {
    AssertEq(fs.read_text("local"), "inside");
    AssertEq(Json.AsString(Json.Get(fs.read_text_result("../local"), "kind")), "SandboxViolation");
}
"#).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_wang")).current_dir(&scratch.0)
        .args(["run", "probe.wang"]).env("WANG_SANDBOX", "./sandbox").output().unwrap();
    assert!(run.status.success(), "{run:?}");
}

fn make_links(root: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../outside", root.join("redirect")).unwrap();
        std::os::unix::fs::symlink("../outside", root.join("redirect-single")).unwrap();
        std::os::unix::fs::symlink("../outside/keep", root.join("alias")).unwrap();
        true
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        match symlink_dir("../outside", root.join("redirect")) {
            Ok(()) => {
                symlink_dir("../outside", root.join("redirect-single")).unwrap();
                symlink_file("../outside/keep", root.join("alias")).unwrap();
                true
            }
            Err(error) if error.raw_os_error() == Some(1314) => {
                let _ = fs::remove_dir(root.join("redirect"));
                let _ = fs::remove_file(root.join("redirect"));
                let _ = fs::remove_dir(root.join("redirect-single"));
                let _ = fs::remove_file(root.join("redirect-single"));
                let _ = fs::remove_file(root.join("alias"));
                eprintln!("Windows link branch NOT RUN: {error}");
                false
            }
            Err(error) => panic!("create test directory link: {error}"),
        }
    }
}

#[test]
fn source_and_archive_never_traverse_redirects() {
    let serial = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let temp = std::env::temp_dir().join(format!("wang-fs-{}-{serial}", std::process::id()));
    fs::create_dir(&temp).unwrap();
    let project = Scratch(temp);
    let dir = &project.0;
    fs::create_dir(dir.join("outside")).unwrap();
    fs::write(dir.join("outside/keep"), b"keep").unwrap();
    fs::write(dir.join("files.wang"), r#"
import fs;

fn rejected(result: json, kind: string) {
    Assert(!Json.AsBool(Json.Get(result, "ok")));
    AssertEq(Json.AsString(Json.Get(result, "kind")), kind);
}

fn main() {
    Assert(fs.is_absolute(fs.root()));
    AssertEq(fs.join("first/second", ".."), fs.normalize("first"));
    AssertEq(fs.normalize("first/./second/.."), fs.normalize("first"));
    rejected(Sys.FsNormalize("../outside"), "SandboxViolation");
    rejected(Sys.FsTempDir("../outside"), "InvalidPath");
    let dir = fs.temp_dir("数据 report");
    let file = fs.create_temp("scratch");
    Assert(fs.exists(file));
    fs.mkdir_all(fs.join(dir, "a/b"));
    fs.mkdir_all(fs.join(dir, "a/b"));
    rejected(Sys.FsMkdir(fs.join(dir, "a")), "AlreadyExists");
    let payload = fs.join(dir, "a/b/payload");
    fs.write_bytes(payload, " 00Ff6100 ");
    rejected(Sys.FsWriteBytes(payload, "zz"), "InvalidPath");
    rejected(fs.read_text_result(payload), "IoError");
    AssertEq(fs.read_bytes(payload), "00ff6100");
    let info = fs.stat(payload, true);
    Assert(Json.AsBool(Json.Get(info, "is_file")));
    Assert(!Json.AsBool(Json.Get(info, "is_symlink")));
    AssertEq(Json.AsI64(Json.Get(info, "size")), 4);
    Assert(Json.AsI64(Json.Get(info, "permissions")) > 0);
    Assert(Json.AsI64(Json.Get(info, "modified")) > 0);
    let data = fs.read_byte_buf(payload);
    fs.write_byte_buf(file, data);
    AssertEq(fs.read_bytes(file), "00ff6100");
    let text = fs.join(dir, "z");
    fs.write_text(text, "hello");
    fs.append_text(text, "世界");
    AssertEq(fs.read_text(text), "hello世界");
    AssertEq(fs.walk(dir).Join(","), "a,a/b,a/b/payload,z");
    rejected(Sys.FsRemoveAll(dir), "PermissionDenied");
    fs.revoke("traverse");
    rejected(Sys.FsWalk(dir), "PermissionDenied");
    fs.grant("traverse");
    fs.revoke("read");
    rejected(Sys.FsCopy(payload, text), "PermissionDenied");
    rejected(Sys.FsStat(text, false), "PermissionDenied");
    rejected(Sys.FsOpenReader(text), "PermissionDenied");
    fs.grant("read");
    fs.revoke("write");
    rejected(Sys.FsCopy(payload, text), "PermissionDenied");
    rejected(Sys.FsOpenWriter(text), "PermissionDenied");
    rejected(Sys.FsAppendText(text, "!"), "PermissionDenied");
    fs.grant("write");
    rejected(Sys.FsRename(text, "../outside/keep"), "SandboxViolation");
    AssertEq(fs.read_text(text), "hello世界");
    fs.copy(payload, text);
    AssertEq(fs.read_bytes(text), "00ff6100");
    fs.rename(file, text);
    Assert(!fs.exists(file));
    let writer = fs.open_writer(text);
    AssertEq(writer.write_chunk("abc"), 3);
    rejected(Sys.FsReadChunk(writer.handle, 1), "InvalidPath");
    writer.close();
    rejected(Sys.FsWriteChunk(writer.handle, "x"), "InvalidPath");
    let append = fs.open_append(text);
    append.write_chunk("de");
    append.close();
    let reader = fs.open_reader(text);
    AssertEq(reader.read_chunk(0), "a");
    Assert(!reader.is_eof());
    rejected(Sys.FsWriteChunk(reader.handle, "x"), "InvalidPath");
    AssertEq(Json.AsI64(Json.Get(Sys.FsSeek(reader.handle, -2, 2), "value")), 3);
    AssertEq(reader.read_chunk(65536), "de");
    AssertEq(reader.read_chunk(1), "");
    Assert(reader.is_eof());
    reader.close();
    reader.close();
    let lock = fs.lock_exclusive(file);
    rejected(Sys.FsLockExclusive(file), "AlreadyExists");
    fs.unlock(lock);
    fs.grant("delete");
    rejected(Sys.FsRemove("."), "SandboxViolation");
    rejected(Sys.FsRemoveAll("a/.."), "SandboxViolation");
    if (Os.Args().Len() > 0) {
        Assert(Json.AsBool(Json.Get(fs.lstat("alias"), "is_symlink")));
        rejected(Sys.FsStat("alias", true), "SandboxViolation");
        rejected(Sys.FsWriteText("alias", "bad"), "SandboxViolation");
        rejected(Sys.FsAppendText("redirect/keep", "bad"), "SandboxViolation");
        rejected(Sys.FsCopy(text, "alias"), "SandboxViolation");
        rejected(Sys.FsWalk("redirect"), "SandboxViolation");
        rejected(Sys.FsMkdirAll("redirect/new"), "SandboxViolation");
        rejected(Sys.FsRemove("redirect/keep"), "SandboxViolation");
        fs.remove("alias");
        fs.remove("redirect-single");
        fs.remove_all("redirect");
        rejected(Sys.FsStat("redirect-single", false), "NotFound");
        rejected(Sys.FsStat("redirect", false), "NotFound");
    }
    fs.remove(file);
    fs.remove_all(dir);
    Assert(!fs.exists(dir));
    Io.Println("files ok");
}
"#).unwrap();
    let compiler = env!("CARGO_BIN_EXE_wang");
    let archive = support::build_archive(dir, "files.wang");
    for (backend, input) in [("vm", dir.join("files.wang")), ("archive", archive)] {
        let root = dir.join(format!("{backend} 数据"));
        fs::create_dir(&root).unwrap();
        #[cfg(unix)]
        let root = root.canonicalize().unwrap();
        let mut command = Command::new(compiler);
        command.arg("run").arg(input).arg("--");
        if make_links(&root) { command.arg("links"); }
        let output = command.current_dir(dir).env("WANG_SANDBOX", &root).output().unwrap();
        assert!(output.status.success(), "{backend}: {output:?}");
        assert_eq!(output.stdout, b"files ok\n");
        assert!(support::app_stderr(&output.stderr, backend == "archive").is_empty(), "{backend}: {output:?}");
        assert_eq!(fs::read(dir.join("outside/keep")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(dir.join("outside")).unwrap().count(), 1);
        let root_entries: Vec<_> = fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(root_entries.len(), 1, "{backend} root entries: {root_entries:?}");
        assert_eq!(fs::read_dir(root.join(".wang-tmp")).unwrap().count(), 0);
    }
}
