//! Actual CLI, private local Git origin. Run the whole test in a suspended-
//! before-entry job; fixture_process also gives each child a deadline.
#![cfg(all(target_os = "windows", target_arch = "x86_64"))]

#[path = "support/fixture_process.rs"]
mod fixture_process;
#[allow(dead_code)]
mod support;
#[cfg(target_env = "msvc")]
#[path = "../src/native_test/windows_job.rs"]
mod windows_job;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

#[cfg(target_env = "msvc")]
struct BoundedGitFixture {
    git: PathBuf,
    canonical_parent: PathBuf,
    canonical_root: PathBuf,
    environment: std::collections::BTreeMap<String, std::ffi::OsString>,
}

#[cfg(target_env = "msvc")]
impl BoundedGitFixture {
    fn new() -> (PathBuf, Self) {
        use std::os::windows::fs::MetadataExt;
        use std::path::{Component, Prefix};
        use wang_core::project::LocalWorkspaceRoot;

        let get_path = |key: &str| PathBuf::from(std::env::var_os(key)
            .unwrap_or_else(|| panic!("set {key} for the installed-Git fixture")));
        let plain_drive = |path: &Path| path.is_absolute() && matches!(path.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)));
        let parent = get_path("WANG_TEST_GIT_FIXTURE_DIR");
        let git = get_path("WANG_TEST_GIT_EXE");
        assert!(plain_drive(&parent), "fixture scratch must use an ordinary absolute drive path");
        assert!(plain_drive(&git) && git.file_name().and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("git.exe")));
        let metadata = fs::symlink_metadata(&git).unwrap();
        assert!(metadata.is_file() && metadata.file_attributes() & 0x400 == 0,
            "need the bound installed Git executable, not a redirect");
        let system = get_path("SYSTEMROOT");
        assert!(plain_drive(&system) && system.is_dir());

        let owner = LocalWorkspaceRoot::open(&parent).unwrap();
        assert!(fs::read_dir(owner.path()).unwrap().next().is_none(),
            "Git fixture needs an empty exclusively provisioned directory");
        let leaf = Path::new("installed-git-members");
        let canonical_root = owner.admit_direct_child(leaf).unwrap();
        assert_eq!(canonical_root.parent(), Some(owner.path()));
        let root = parent.join(leaf);

        // No inherited Git/object/config/credential paths, package cache, or
        // ambient executable lookup other than this bound Git install and Windows.
        let tools = [git.parent().unwrap().to_owned(), system.join("System32")];
        let mut environment = std::collections::BTreeMap::new();
        for key in ["HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "GIT_CEILING_DIRECTORIES"] {
            environment.insert(key.into(), root.clone().into());
        }
        for key in ["TEMP", "TMP"] { environment.insert(key.into(), root.join("temp").into()); }
        for key in ["SYSTEMROOT", "WINDIR"] { environment.insert(key.into(), system.clone().into()); }
        environment.insert("SystemDrive".into(),
            std::env::var_os("SystemDrive").unwrap_or_else(|| "C:".into()));
        environment.insert("PATH".into(), std::env::join_paths(tools).unwrap());
        environment.insert("GIT_NO_LAZY_FETCH".into(), "1".into());

        // Acquire only the exact new child. The owner and canonical expected
        // identity are retained for scoped cleanup, including on a fixture failure.
        fs::create_dir(&root).unwrap();
        (root, Self {
            git, canonical_parent: owner.path().to_owned(), canonical_root, environment,
        })
    }

    fn capture(&self, command: &Command, root: &Path) -> Output {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::time::Duration;
        use windows_job::Image;

        let program = command.get_program();
        let cli = Path::new(env!("CARGO_BIN_EXE_wang"));
        let exe = if program == OsStr::new("git") {
            self.git.as_path()
        } else {
            assert_eq!(program, cli.as_os_str());
            cli
        };
        assert_eq!(command.get_current_dir(), Some(root));
        let allowed = |arg: &str| !arg.is_empty()
            && !arg.contains('"') && !arg.chars().any(char::is_control);
        // The fixture uses only fixed switches and directly owned paths.
        // Quote spaces, and reject cases needing general Windows argv escapes.
        let tail = command.get_args().map(|arg| {
            let arg = arg.to_str().expect("UTF-8 Git fixture argument");
            assert!(allowed(arg));
            if arg.contains(' ') {
                assert!(!arg.ends_with('\\'));
                format!("\"{arg}\"")
            } else {
                arg.to_owned()
            }
        }).collect::<Vec<_>>().join(" ");

        let mut vars = self.environment.clone();
        for (key, value) in command.get_envs() {
            let key = key.to_str().expect("UTF-8 fixture environment key");
            assert!(key.bytes().all(|byte| byte.is_ascii_uppercase() || byte == b'_'));
            if let Some(value) = value {
                vars.insert(key.to_owned(), value.to_owned());
            } else {
                vars.remove(key);
            }
        }
        assert!(vars["GIT_ALLOW_PROTOCOL"].as_os_str() == OsStr::new("file")
            || vars["GIT_ALLOW_PROTOCOL"].as_os_str() == OsStr::new("none"));
        let mut block = Vec::new();
        for (key, value) in vars {
            block.extend(key.encode_utf16());
            block.push('=' as u16);
            block.extend(value.encode_wide());
            block.push(0);
        }
        block.push(0);

        let mut image = Image::new(exe);
        image.cwd = Some(root);
        image.tail = &tail;
        image.environment = Some(&block);
        image.nested_git = true;
        let result = image.capture_native_test(Duration::from_secs(45)).unwrap();
        assert!(result.issues.is_empty(), "{tail:?}: {:?}: {}",
            result.issues, String::from_utf8_lossy(&result.stderr));
        Output {
            status: result.status.expect("owned Git or Wang exit status"),
            stdout: result.stdout,
            stderr: result.stderr,
        }
    }

    fn remove(&self, root: &Path) -> std::io::Result<()> {
        let resolved = root.canonicalize()?;
        if resolved != self.canonical_root || resolved.parent() != Some(self.canonical_parent.as_path()) {
            return Err(std::io::Error::other("installed-Git fixture changed identity before cleanup"));
        }
        fs::remove_dir_all(root)
    }
}

struct Fixture {
    root: PathBuf,
    origin: PathBuf,
    url: String,
    #[cfg(target_env = "msvc")]
    bounded: Option<BoundedGitFixture>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        #[cfg(target_env = "msvc")]
        if let Some(bounded) = &self.bounded {
            if let Err(error) = bounded.remove(&self.root) {
                if !std::thread::panicking() { panic!("owned installed-Git fixture cleanup: {error}"); }
            }
            return;
        }
        // Only our exclusively created tree (including its disposable clones).
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Fixture {
    fn new() -> Self {
        Self::initialize(
            support::exclusive_temp_dir("git-update"),
            #[cfg(target_env = "msvc")]
            None,
        )
    }

    #[cfg(target_env = "msvc")]
    fn new_bounded() -> Self {
        let (root, bounded) = BoundedGitFixture::new();
        Self::initialize(root, Some(bounded))
    }

    fn initialize(
        root: PathBuf,
        #[cfg(target_env = "msvc")]
        bounded: Option<BoundedGitFixture>,
    ) -> Self {
        let origin = root.join("origin");
        let path = origin.to_str().unwrap().replace('\\', "/");
        let path = path.strip_prefix("//?/").unwrap_or(&path);
        let url = format!("file:///{}", path.replace('%', "%25").replace(' ', "%20")
            .replace('#', "%23").replace('\'', "%27"));
        let f = Self {
            root, origin, url,
            #[cfg(target_env = "msvc")]
            bounded,
        };
        fs::create_dir(&f.origin).unwrap();
        fs::write(f.root.join("empty.gitconfig"), "").unwrap();
        #[cfg(target_env = "msvc")]
        if f.bounded.is_some() { fs::create_dir(f.root.join("temp")).unwrap(); }
        f.git(&f.origin, &["init", "-q", "--initial-branch=main", "--template="]);
        fs::write(f.origin.join("wang.toml"),
            "[package]\nname='library'\nentry='lib.wang'\n").unwrap();
        f
    }

    fn command(&self, exe: &str) -> Command {
        let mut cmd = Command::new(exe);
        cmd.current_dir(&self.root)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.root.join("empty.gitconfig"))
            .env("GIT_CONFIG_COUNT", "0")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid");
        for key in [
            "GIT_CONFIG_PARAMETERS", "GIT_TEMPLATE_DIR", "GIT_DIR", "GIT_COMMON_DIR",
            "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        ] {
            cmd.env_remove(key);
        }
        cmd
    }

    fn run_owned(&self, command: &mut Command) -> Output {
        #[cfg(target_env = "msvc")]
        if let Some(bounded) = &self.bounded { return bounded.capture(command, &self.root); }
        fixture_process::run(command)
    }

    fn git(&self, repo: &Path, args: &[&str]) -> String {
        let output = self.run_owned(self.command("git")
            .args(["-c", "core.longpaths=true"]).arg("-C").arg(repo).args(args));
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn commit(&self, value: i64) -> String {
        fs::write(self.origin.join("lib.wang"),
            format!("pub fn answer() -> int {{ return {value}; }}\n")).unwrap();
        self.git(&self.origin, &["add", "wang.toml", "lib.wang"]);
        self.git(&self.origin, &["commit", "-qm", &value.to_string()]);
        self.git(&self.origin, &["rev-parse", "HEAD"])
    }

    fn project(&self, label: &str, extra: &str) -> PathBuf {
        let project = self.root.join(label);
        fs::create_dir(&project).unwrap();
        let manifest = format!(
            "[package]\nname='app'\nentry='main.wang'\n[dependencies]\nlib={{git='{}'{extra}}}\n",
            self.url,
        );
        fs::write(project.join("wang.toml"), manifest).unwrap();
        fs::write(project.join("main.wang"),
            "import lib;\nfn main() { Io.Println(lib.answer()); }\n").unwrap();
        project
    }

    fn cli(&self, project: &Path, home: &str, command: &str, update: bool) -> Output {
        let mut cmd = self.command(env!("CARGO_BIN_EXE_wang"));
        let home_path = if home == "member-home/../member-home" {
            // Preserve the authored parent component; a verbatim
            // Windows PathBuf join could normalize it before Wang sees it.
            let mut literal = self.root.as_os_str().to_owned();
            literal.push(r"\member-home\..\member-home");
            PathBuf::from(literal)
        } else {
            self.root.join(home)
        };
        cmd.env("WANG_HOME", home_path).arg(command).arg(project);
        if update {
            cmd.arg("--update");
        } else {
            // Ordinary get and actual source consumption must work offline.
            cmd.env("GIT_ALLOW_PROTOCOL", "none");
        }
        self.run_owned(&mut cmd)
    }

    #[cfg(target_env = "msvc")]
    fn install_member(&self, project: &Path, home: &str, alias: &str, commit: &str) -> Output {
        let mut cmd = self.command(env!("CARGO_BIN_EXE_wang"));
        cmd.env("WANG_HOME", self.root.join(home)).env("GIT_ALLOW_PROTOCOL", "file")
            .arg("get").arg(project)
            .args(["--install", alias, "--commit", commit]);
        self.run_owned(&mut cmd)
    }

    fn assert_cache_path(&self, cache: &Path, home: &str) {
        // Wang can report the validated checkout using Windows' verbatim
        // prefix. Compare real existing paths, not their lexical spellings.
        assert!(cache.is_absolute());
        let cache = fs::canonicalize(cache).unwrap();
        let pkg = fs::canonicalize(self.root.join(home).join("pkg")).unwrap();
        assert_eq!(cache.parent(), Some(pkg.as_path()), "cache escaped the owned package root");
    }

    fn get(&self, project: &Path, home: &str, update: bool, hash: &str, value: i64) -> Vec<u8> {
        let output = self.cli(project, home, "get", update);
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("resolved 1 package(s)"));
        let cache = Path::new(lines.next().unwrap().trim());
        self.assert_cache_path(cache, home);
        assert_eq!(self.git(cache, &["rev-parse", "HEAD"]), hash);
        assert_eq!(self.git(cache, &["rev-parse", "--abbrev-ref", "HEAD"]), "HEAD");

        let lock = fs::read(project.join("wang.lock")).unwrap();
        let file: toml::Value = toml::from_str(std::str::from_utf8(&lock).unwrap()).unwrap();
        let rows = file["packages"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["git"].as_str(), Some(self.url.as_str()));
        assert_eq!(rows[0]["commit"].as_str(), Some(hash));
        let run = self.cli(project, home, "run", false);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, format!("{value}\n").as_bytes());
        lock
    }

    fn reject(&self, project: &Path, home: &str, message: &str) {
        let lock = project.join("wang.lock");
        let before = fs::read(&lock).unwrap();
        let output = self.cli(project, home, "get", true);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains(message), "{output:?}");
        assert_eq!(fs::read(&lock).unwrap(), before);
    }
}

#[test]
fn explicit_git_update_uses_the_selected_remote_commit_only() {
    let f = Fixture::new();
    let a = f.commit(11);
    f.git(&f.origin, &["branch", "gameplay"]);
    f.git(&f.origin, &["tag", "-a", "gameplay", "-m", "first"]);
    let branch = f.project("branch", ",branch='gameplay'");
    let default = f.project("default", "");
    let tag = f.project("tag", ",tag='gameplay',branch='main'");
    let branch_a = f.get(&branch, "warm", true, &a, 11);
    let head_a = f.get(&default, "default-home", true, &a, 11);
    let tag_a = f.get(&tag, "warm", true, &a, 11);

    // A stale local branch, an annotated tag with the same short name,
    // and the remote default now point at three different commits.
    let b = f.commit(22);
    f.git(&f.origin, &["update-ref", "refs/heads/gameplay", &b, &a]);
    let c = f.commit(33);
    assert_eq!(f.get(&branch, "warm", false, &a, 11), branch_a);
    assert_eq!(f.get(&default, "default-home", false, &a, 11), head_a);
    let branch_b = f.get(&branch, "warm", true, &b, 22);
    fs::write(branch.join("wang.lock"), &branch_a).unwrap();
    assert_eq!(f.get(&branch, "cold", true, &b, 22), branch_b);
    assert_eq!(f.get(&branch, "warm", false, &b, 22), branch_b);
    f.get(&default, "default-home", true, &c, 33);
    assert_eq!(f.get(&tag, "warm", true, &a, 11), tag_a);
    assert_eq!(f.get(&tag, "tag-cold", true, &a, 11), tag_a);

    // Deleting the branch leaves a valid same-name tag and prior FETCH_HEAD.
    f.git(&f.origin, &["branch", "-d", "gameplay"]);
    f.reject(&branch, "warm", "cannot fetch the requested Git reference");
    assert_eq!(f.get(&branch, "warm", false, &b, 22), branch_b);

    // A newly cloned cache must not authorize silently retargeting a locked tag.
    f.git(&f.origin, &["tag", "-d", "gameplay"]);
    f.git(&f.origin, &["tag", "-a", "gameplay", "-m", "moved"]);
    f.reject(&tag, "warm", "locked Git tag changed");
    f.reject(&tag, "tag-fresh", "locked Git tag changed");
    assert_eq!(f.get(&tag, "warm", false, &a, 11), tag_a);

    f.git(&f.origin, &["tag", "next"]);
    let next = f.project("new-tag", ",tag='next'");
    fs::write(next.join("wang.lock"), &tag_a).unwrap();
    f.get(&next, "tag-home", true, &c, 33);

    let invalid = f.project("invalid", ",branch='bad..ref'");
    fs::write(invalid.join("wang.lock"), b"# preserve\r\nversion = 1\r\n").unwrap();
    f.reject(&invalid, "never-created", "invalid Git reference");
    assert!(!f.root.join("never-created").exists());
}

impl Fixture {
    fn parent(&self, name: &str, alias: &str) -> PathBuf {
        let dir = self.root.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("wang.toml"), format!(
            "[package]\nname='{name}'\nentry='lib.wang'\n[dependencies]\n{alias}={{git='{}',branch='main'}}\n",
            self.url,
        )).unwrap();
        fs::write(dir.join("lib.wang"), format!(
            "import {alias};\npub fn read() -> int {{ return {alias}.answer(); }}\n"
        )).unwrap();
        dir
    }

    fn diamond(&self, name: &str, left: &str, right: &str) -> PathBuf {
        let dir = self.root.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("wang.toml"), format!(
            "[package]\nname='{name}'\nentry='main.wang'\n[dependencies]\nleftlib={{path='../{left}'}}\nrightlib={{path='../{right}'}}\n"
        )).unwrap();
        fs::write(dir.join("main.wang"), concat!(
            "import leftlib;\nimport rightlib;\n",
            "fn main() { Io.Println(leftlib.read() + rightlib.read()); }\n"
        )).unwrap();
        dir
    }

    fn resolve_graph(
        &self, app: &Path, update: bool, commit: &str, aliases: &[&str],
    ) -> PathBuf {
        let result = self.cli(app, "shared", "get", update);
        assert!(result.status.success(), "{result:?}");
        let text = String::from_utf8(result.stdout).unwrap();
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("resolved 3 package(s)"));
        let paths: Vec<_> = lines.map(|line| PathBuf::from(line.trim())).collect();
        assert_eq!(paths.len(), 3);
        let cache = &paths[1]; // left path, shared Git leaf, right path
        self.assert_cache_path(cache, "shared");
        assert_eq!(self.git(cache, &["rev-parse", "HEAD"]), commit);

        let doc: toml::Value = fs::read_to_string(app.join("wang.lock")).unwrap().parse().unwrap();
        let rows = doc["packages"].as_array().unwrap();
        assert_eq!(rows.len(), 2 + aliases.len());
        let names: Vec<_> = rows.iter().filter(|r| r.get("git").is_some()).map(|row| {
            assert_eq!(row["git"].as_str(), Some(self.url.as_str()));
            assert_eq!(row["tag"].as_str(), Some("main"));
            assert_eq!(row["selector"].as_str(), Some("branch"));
            assert_eq!(row["commit"].as_str(), Some(commit));
            row["name"].as_str().unwrap()
        }).collect();
        assert_eq!(names.as_slice(), aliases);
        cache.clone()
    }

    fn run_graph(&self, app: &Path, expected: &[u8]) {
        let output = self.cli(app, "shared", "run", false);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, expected);
    }

    fn conflict(&self, app: &Path, command: &str, update: bool) {
        eprintln!("checking conflict: {command} update={update} app={:?}", app.file_name());
        let output = self.cli(app, "shared", command, update);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr)
            .contains("conflicting wang.lock pins for dependency lib"), "{output:?}");
    }
}

#[test]
fn transitive_pins_bind_the_checkout_and_the_published_graph() {
    let f = Fixture::new();
    let a = f.commit(11);
    let peer = f.project("peer", ",branch='main'");
    let left = f.parent("first", "lib");
    let right = f.parent("second", "lib");
    let app = f.diamond("consumer", "first", "second");
    let lock = |dir: &Path| fs::read(dir.join("wang.lock")).unwrap();
    let cache = f.resolve_graph(&app, true, &a, &["lib"]);
    let app_a = lock(&app);
    let pin_a = f.get(&peer, "shared", false, &a, 11);
    assert!(!left.join("wang.lock").exists() && !right.join("wang.lock").exists());

    // The peer updates the shared cache normally. Reintroduce that drift
    // independently before each ordinary command without changing app_a.
    let b = f.commit(22);
    let pin_b = f.get(&peer, "shared", true, &b, 22);
    f.run_graph(&app, b"22\n");
    assert_eq!(f.git(&cache, &["rev-parse", "HEAD"]), a);
    // A stale unrelated row is not a selected pin. Missing and short
    // commits on the selected key must fail before creating this cache.
    let incomplete = format!("version = 1\n[[packages]]\nname='lib'\ngit='{}'\n", f.url);
    for suffix in ["", "commit='1234567'\n"] {
        let invalid = format!("{incomplete}{suffix}");
        fs::write(right.join("wang.lock"), &invalid).unwrap();
        let result = f.cli(&right, "unused", "get", true);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8_lossy(&result.stderr).contains("invalid wang.lock commit"));
        assert_eq!(lock(&right), invalid.as_bytes());
        assert!(!f.root.join("unused").exists());
        let ordinary = f.cli(&app, "shared", "get", false);
        assert_eq!(ordinary.status.code(), Some(1), "{ordinary:?}");
        assert!(String::from_utf8_lossy(&ordinary.stderr).contains("invalid wang.lock commit"));
        assert_eq!(lock(&app), app_a);
    }
    let unrelated = incomplete.replace("name='lib'", "name='retired'");
    fs::write(right.join("wang.lock"), &unrelated).unwrap();
    f.get(&peer, "shared", false, &b, 22);
    let check = f.cli(&app, "shared", "check", false);
    assert!(check.status.success(), "{check:?}");
    assert_eq!(f.git(&cache, &["rev-parse", "HEAD"]), a);
    f.get(&peer, "shared", false, &b, 22);
    f.resolve_graph(&app, false, &a, &["lib"]);
    assert_eq!(lock(&app), app_a);
    assert_eq!(lock(&right), unrelated.as_bytes());

    // A coherent A remains readable. Updating only the app must not
    // override the independently pinned parent while the new tip is B.
    fs::write(left.join("wang.lock"), &pin_a).unwrap();
    f.run_graph(&app, b"22\n");
    f.reject(&app, "shared", "fetched Git commit disagrees with declaring package lock");
    assert_eq!(lock(&left), pin_a);
    assert_eq!(f.git(&cache, &["rev-parse", "HEAD"]), a);

    // Both maintainers independently opt into B before the application.
    // No sibling can legally reselect A while collecting diagnostics.
    // This tests refusal before access, not rollback of the whole cache.
    for parent in [&left, &right] {
        let updated = f.cli(parent, "shared", "get", true);
        assert!(updated.status.success(), "{parent:?}: {updated:?}");
        assert_eq!(lock(parent), pin_b);
    }
    for command in ["get", "check", "run"] {
        f.conflict(&app, command, false);
        assert_eq!(lock(&app), app_a, "{command}: application lock");
        assert_eq!(lock(&left), pin_b, "{command}: first lock");
        assert_eq!(lock(&right), pin_b, "{command}: second lock");
        assert_eq!(f.git(&cache, &["rev-parse", "HEAD"]), b, "{command}: conflict");
    }
    f.resolve_graph(&app, true, &b, &["lib"]);
    f.run_graph(&app, b"44\n");
    let app_b = lock(&app);

    // No application pin yet: the second parent cannot move the same
    // checkout after the first has been read, even during update.
    let fresh = f.diamond("fresh", "first", "second");
    fs::write(right.join("wang.lock"), &pin_a).unwrap();
    fs::write(peer.join("wang.lock"), &pin_a).unwrap();
    // Start on A: a failed plain get must still have honored the first
    // parent's B before rejecting its sibling, not merely kept stale A.
    f.get(&peer, "shared", false, &a, 11);
    for (command, update) in [("get", false), ("get", true), ("run", false)] {
        f.conflict(&fresh, command, update);
        assert!(!fresh.join("wang.lock").exists(), "{command} update={update}");
        assert_eq!(lock(&left), pin_b, "{command} update={update}: first lock");
        assert_eq!(lock(&right), pin_a, "{command} update={update}: second lock");
        assert_eq!(f.git(&cache, &["rev-parse", "HEAD"]), b, "{command} update={update}");
    }
    assert!(f.cli(&right, "shared", "get", true).status.success());
    f.resolve_graph(&fresh, false, &b, &["lib"]);
    assert_eq!(lock(&fresh), app_b);
    f.run_graph(&fresh, b"44\n");

    // A second name for the same checkout needs its own root lock row.
    let third = f.parent("third", "lib");
    let fourth = f.parent("fourth", "another");
    let aliases = f.diamond("aliases", "third", "fourth");
    f.resolve_graph(&aliases, false, &b, &["lib", "another"]);
    f.run_graph(&aliases, b"44\n");

    // An otherwise ordinary future package version has a newer lock
    // format. Reject before publication; ordinary reuse still selects B.
    fs::write(f.origin.join("wang.lock"), b"version = 4\n").unwrap();
    f.git(&f.origin, &["add", "wang.lock"]);
    let c = f.commit(33);
    f.reject(&aliases, "shared", "unsupported dependency lock version 4");
    assert!(!third.join("wang.lock").exists() && !fourth.join("wang.lock").exists());
    f.run_graph(&aliases, b"44\n");
    assert_eq!(f.git(&cache, &["rev-parse", "HEAD"]), b);
    eprintln!("local-only diamond A={a} B={b} incompatible leaf={c}; restored B");
}

#[test]
fn typed_cache_acquisition_refuses_missing_wrong_origin_and_unadmitted_head() {
    let f = Fixture::new();
    let commit = f.commit(41);
    let project = f.project("first-get", ",branch='main'");
    let home = f.root.join("guarded-home");
    let slot = wang_core::manifest::package_cache_dir_under(&home, &f.url, None, Some("main"));
    let missing = f.cli(&project, "guarded-home", "get", false);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert!(missing.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("missing typed Git cache"));
    assert!(!home.exists() && !project.join("wang.lock").exists());

    fs::create_dir_all(&slot).unwrap();
    f.git(&slot, &["init", "-q", "--initial-branch=main", "--template="]);
    f.git(&slot, &["remote", "add", "origin", "file:///not-the-declared-origin"]);
    let previous = b"version = 2\n";
    fs::write(project.join("wang.lock"), previous).unwrap();
    f.reject(&project, "guarded-home", "typed Git cache origin does not match");
    assert_eq!(fs::read(project.join("wang.lock")).unwrap(), previous);
    assert!(!slot.join(".git/FETCH_HEAD").exists());
    let config = fs::read_to_string(slot.join(".git/config")).unwrap();
    assert!(!config.contains("selector-tip"));

    f.get(&project, "warm-guard", true, &commit, 41);
    let warm = wang_core::manifest::package_cache_dir_under(
        &f.root.join("warm-guard"), &f.url, None, Some("main"),
    );
    let stamp = f.git(&warm, &["config", "--local", "--get", "wang.selector-tip"]);
    f.git(&warm, &["config", "--local", "wang.selector-tip", &format!("selector-v2-{}:{commit}", "0".repeat(64))]);
    let misplaced = f.project("warm-misplaced", ",branch='main'");
    let invalid = f.cli(&misplaced, "warm-guard", "get", false);
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("no admitted Git tip"));
    assert!(!misplaced.join("wang.lock").exists());
    f.git(&warm, &["config", "--local", "wang.selector-tip", &stamp]);
    f.git(&warm, &["checkout", "-q", "-b", "attached"]);
    let fresh = f.project("warm-fresh", ",branch='main'");
    let refused = f.cli(&fresh, "warm-guard", "get", false);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(refused.stdout.is_empty());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("no admitted Git tip"));
    assert!(!fresh.join("wang.lock").exists());
}

#[test]
#[cfg_attr(all(windows, target_arch = "x86_64", target_env = "msvc"), ignore = "requires provisioned installed Git and owned scratch")]
fn installed_git_member_graph_imports_root_two_packages_and_declared_child_offline() {
    // The outer runner still owns the libtest process and test descendants.
    #[cfg(target_env = "msvc")]
    let f = Fixture::new_bounded();
    #[cfg(not(target_env = "msvc"))]
    let f = Fixture::new();
    let math = f.origin.join("libs/math");
    let play = f.origin.join("libs/play");
    fs::create_dir_all(&math).unwrap();
    fs::create_dir_all(&play).unwrap();
    fs::write(math.join("wang.toml"), "[package]\nname='math'\nentry='api.wang'\n").unwrap();
    fs::write(math.join("api.wang"), "import \"detail.wang\" as detail;\npub fn answer() -> int { return detail.value(); }\n").unwrap();
    fs::write(math.join("detail.wang"), "pub fn value() -> int { return 31; }\n").unwrap();
    fs::write(play.join("wang.toml"), format!(
        "[package]\nname='play'\nentry='lib.wang'\n[dependencies]\ninternal={{git_package={{origin='{}',branch='main',subdir='libs/math'}}}}\n",
        f.url)).unwrap();
    fs::write(play.join("lib.wang"), "import internal;\npub fn answer() -> int { return internal.answer() + 10; }\n").unwrap();
    // Separately declared parent package; its file import must not inherit
    // the installed nested package, even when app source never imports math.
    fs::write(f.origin.join("libs/wang.toml"), "[package]\nname='hub'\nentry='hub.wang'\n").unwrap();
    fs::write(f.origin.join("libs/hub.wang"),
        "import \"math/detail.wang\" as detail;\npub fn answer() -> int { return detail.value(); }\n").unwrap();
    f.git(&f.origin, &["add", "libs"]);
    let hash = f.commit(11);

    // Existing exact root bootstrap provisions one private named checkout.
    let seed = f.project("seed", ",branch='main'");
    let installed = f.cli(&seed, "member-home", "get", true);
    assert!(installed.status.success(), "{installed:?}");
    let installed = String::from_utf8(installed.stdout).unwrap();
    let cache = PathBuf::from(installed.lines().nth(1).unwrap().trim());
    f.assert_cache_path(&cache, "member-home");
    let git_files = [".git/HEAD", ".git/config", ".git/FETCH_HEAD"];
    let cache_before = git_files.map(|name| fs::read(cache.join(name)).unwrap());
    assert_eq!(f.git(&cache, &["rev-parse", "HEAD"]), hash);

    let app = f.root.join("mixed");
    fs::create_dir(&app).unwrap();
    let text = format!(
        "[package]\nname='mixed'\nentry='main.wang'\n[dependencies]\nmath={{git_package={{origin='{0}',branch='main',subdir='libs/math'}}}}\nplay={{git_package={{origin='{0}',branch='main',subdir='libs/play'}}}}\nrootlib={{git='{0}',branch='main'}}\n",
        f.url);
    let manifest = app.join("wang.toml");
    fs::write(&manifest, &text).unwrap();
    fs::write(app.join("main.wang"),
        "import math; import play; import rootlib;\nfn main() { Io.Println(rootlib.answer()); Io.Println(math.answer()); Io.Println(play.answer()); }\n").unwrap();
    let no_pin = f.cli(&app, "member-home", "check", false);
    assert_eq!(no_pin.status.code(), Some(1), "{no_pin:?}");
    assert!(String::from_utf8_lossy(&no_pin.stderr).contains("E_GIT_PACKAGE_PIN"), "{no_pin:?}");

    let offline = f.cli(&app, "member-home", "get", false);
    assert!(offline.status.success(), "{offline:?}");
    let reported = String::from_utf8(offline.stdout).unwrap();
    let mut lines = reported.lines();
    assert_eq!(lines.next(), Some("resolved 3 package(s)"));
    let actual: std::collections::BTreeSet<_> =
        lines.map(|line| fs::canonicalize(line.trim()).unwrap()).collect();
    assert_eq!(actual, [cache.clone(), cache.join("libs/math"), cache.join("libs/play")]
        .into_iter().map(|path| fs::canonicalize(path).unwrap()).collect());
    let lock = app.join("wang.lock");
    let before = fs::read(&lock).unwrap();
    let file: toml::Value = toml::from_str(std::str::from_utf8(&before).unwrap()).unwrap();
    assert_eq!(file["version"].as_integer(), Some(3));
    let rows = file["packages"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    for (name, dir) in [("math", Some("libs/math")), ("play", Some("libs/play")),
        ("rootlib", None), ("internal", Some("libs/math"))] {
        let row = rows.iter().find(|row| row["name"].as_str() == Some(name)).unwrap();
        assert_eq!(row["commit"].as_str(), Some(hash.as_str()));
        assert_eq!(row.get("subdir").and_then(toml::Value::as_str), dir);
    }
    let run = f.cli(&app, "member-home", "run", false);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"11\n31\n41\n");
    assert!(run.stderr.is_empty(), "{run:?}");
    assert!(f.cli(&app, "member-home", "get", false).status.success());
    assert_eq!(fs::read(&lock).unwrap(), before);

    for (contents, message) in [
        (text.replace("libs/math", "../math"), "E_GIT_PACKAGE_DECLARATION"),
        (text.replace("libs/math", "libs/not-present"), "E_GIT_PACKAGE_PATH"),
        (text.replace("libs/math", "libs/Math"), "E_GIT_PACKAGE_PATH"),
    ] {
        fs::write(&manifest, contents).unwrap();
        let reject = f.cli(&app, "member-home", "get", false);
        assert_eq!(reject.status.code(), Some(1), "{reject:?}");
        assert!(reject.stdout.is_empty() && String::from_utf8_lossy(&reject.stderr).contains(message), "{reject:?}");
        assert_eq!(fs::read(&lock).unwrap(), before);
        assert_eq!(git_files.map(|name| fs::read(cache.join(name)).unwrap()), cache_before);
    }
    let app_entry = app.join("main.wang");
    let app_source = fs::read(&app_entry).unwrap();
    for alias in ["a_path", "z_path"] {
        let local = cache.join("libs/math");
        fs::write(&manifest, format!("{text}{alias}={{path={:?}}}\n", local.to_str().unwrap())).unwrap();
        fs::write(&app_entry, format!(
            "import {alias};\nfn main() {{ Io.Println({alias}.answer()); }}\n")).unwrap();
        for command in ["get", "check", "run"] {
            let reject = f.cli(&app, "member-home", command, false);
            assert_eq!(reject.status.code(), Some(1), "{command}: {reject:?}");
            assert!(reject.stdout.is_empty(), "{command}: {reject:?}");
            assert!(String::from_utf8_lossy(&reject.stderr)
                .contains(&format!("path dependency {alias} is not admitted in the installed Git graph")), "{reject:?}");
            assert_eq!(fs::read(&lock).unwrap(), before);
            assert_eq!(git_files.map(|name| fs::read(cache.join(name)).unwrap()), cache_before);
        }
    }
    fs::write(&manifest, &text).unwrap();
    fs::write(&app_entry, app_source).unwrap();

    for command in ["get", "check", "run"] {
        // Same physical cache if canonicalized first; the non-normal
        // configured prefix must be refused before reaching any Git slot.
        let reject = f.cli(&app, "member-home/../member-home", command, false);
        assert_eq!(reject.status.code(), Some(1), "{command}: {reject:?}");
        assert!(reject.stdout.is_empty(), "{command}: {reject:?}");
        assert!(String::from_utf8_lossy(&reject.stderr)
            .contains("missing or redirected configured Wang package cache"), "{reject:?}");
        assert_eq!(fs::read(&lock).unwrap(), before);
        assert_eq!(git_files.map(|name| fs::read(cache.join(name)).unwrap()), cache_before);
    }

    let nested = f.root.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("wang.toml"), format!(
        "[package]\nname='nested'\nentry='main.wang'\n[dependencies]\nhub={{git_package={{origin='{0}',branch='main',subdir='libs'}}}}\nmath={{git_package={{origin='{0}',branch='main',subdir='libs/math'}}}}\n", f.url)).unwrap();
    fs::write(nested.join("main.wang"),
        "import hub;\nfn main() { Io.Println(hub.answer()); }\n").unwrap();
    let acquired = f.cli(&nested, "member-home", "get", false);
    assert!(acquired.status.success(), "{acquired:?}");
    let nested_lock = fs::read(nested.join("wang.lock")).unwrap();
    for command in ["check", "run"] {
        let reject = f.cli(&nested, "member-home", command, false);
        assert_eq!(reject.status.code(), Some(1), "{command}: {reject:?}");
        assert!(reject.stdout.is_empty(), "{command}: {reject:?}");
        assert!(String::from_utf8_lossy(&reject.stderr)
            .contains("file import belongs to another installed package"), "{reject:?}");
        assert_eq!(fs::read(nested.join("wang.lock")).unwrap(), nested_lock);
        assert_eq!(fs::read(&lock).unwrap(), before);
        assert_eq!(git_files.map(|name| fs::read(cache.join(name)).unwrap()), cache_before);
    }
    f.reject(&app, "member-home", "E_GIT_PACKAGE_OFFLINE");
    let dirty = cache.join("libs/math/api.wang");
    let source = fs::read(&dirty).unwrap();
    fs::write(&dirty, "pub fn answer() -> int { return 99; }\n").unwrap();
    let rejected = f.cli(&app, "member-home", "run", false);
    assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
    assert!(rejected.stdout.is_empty());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("does not match its locked Git blob"), "{rejected:?}");
    fs::write(&dirty, source).unwrap();
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert_eq!(git_files.map(|name| fs::read(cache.join(name)).unwrap()), cache_before);
}

#[cfg(target_env = "msvc")]
#[test]
#[cfg_attr(all(windows, target_arch = "x86_64", target_env = "msvc"), ignore = "requires provisioned installed Git and owned scratch")]
fn rootless_git_member_install_stages_exact_named_source_before_read_only_use() {
    // The outer runner owns libtest; every process uses the capped inner Job.
    let f = Fixture::new_bounded();
    assert!(f.url.starts_with("file:///"));
    fs::remove_file(f.origin.join("wang.toml")).unwrap();
    let base = f.origin.join("libs/base");
    let higher = f.origin.join("libs/higher");
    fs::create_dir_all(&base).unwrap();
    fs::create_dir(&higher).unwrap();
    fs::write(base.join("wang.toml"), b"[package]\nname='base'\nentry='lib.wang'\n").unwrap();
    fs::write(base.join("lib.wang"), b"pub fn base() -> int { return 7; }\n").unwrap();
    fs::write(higher.join("wang.toml"), format!(
        "[package]\nname='higher'\nentry='lib.wang'\n[dependencies]\ninternal={{git_package={{origin='{}',branch='main',subdir='libs/base'}}}}\n", f.url)).unwrap();
    fs::write(higher.join("lib.wang"),
        b"import internal;\npub fn answer() -> int { return 6 * internal.base(); }\n").unwrap();
    f.git(&f.origin, &["add", "libs"]);
    f.git(&f.origin, &["commit", "-qm", "rootless fixture"]);
    let exact = f.git(&f.origin, &["rev-parse", "HEAD"]);
    f.git(&f.origin, &["tag", "-a", "stable", "-m", "rootless annotated pin"]);
    f.git(&f.origin, &["branch", "missing-member"]);
    assert!(!f.origin.join("wang.toml").exists());

    let application = |name: &str, dependencies: &str, source: &[u8]| {
        let app = f.root.join(name);
        fs::create_dir(&app).unwrap();
        fs::write(app.join("wang.toml"), format!(
            "[package]\nname='{name}'\nentry='main.wang'\n[dependencies]\n{dependencies}")).unwrap();
        fs::write(app.join("main.wang"), source).unwrap();
        app
    };
    let app = application("rootless_branch", &format!(
        "higher={{git_package={{origin='{0}',branch='main',subdir='libs/higher'}}}}\nbase={{git_package={{origin='{0}',branch='main',subdir='libs/base'}}}}\n", f.url),
        b"import higher; import base;\nfn main() { Io.Println(higher.answer()); Io.Println(base.base()); }\n");
    let lock_path = app.join("wang.lock");
    let home = "rootless-home";
    let cache = f.root.join(home).join("pkg");
    let bad = if exact == "a".repeat(40) { "b".repeat(40) } else { "a".repeat(40) };

    // The normal routes cannot mutate an empty cache.
    let offline = f.cli(&app, home, "get", false);
    assert_eq!(offline.status.code(), Some(1), "{offline:?}");
    assert!(!cache.exists() && !lock_path.exists());

    let wrong = f.install_member(&app, home, "higher", &bad);
    assert_eq!(wrong.status.code(), Some(1), "{wrong:?}");
    assert!(wrong.stdout.is_empty());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("exact named Git ref does not match the requested commit"), "{wrong:?}");
    assert!(!lock_path.exists() && fs::read_dir(&cache).unwrap().next().is_none());

    let installed = f.install_member(&app, home, "higher", &exact);
    assert!(installed.status.success(), "{installed:?}");
    assert!(String::from_utf8_lossy(&installed.stdout).starts_with("resolved 2 package(s)\n"));
    let lock = fs::read(&lock_path).unwrap();
    let file: toml::Value = toml::from_str(std::str::from_utf8(&lock).unwrap()).unwrap();
    let rows = file["packages"].as_array().unwrap();
    assert_eq!(file["version"].as_integer(), Some(3));
    assert_eq!(rows.len(), 3);
    for row in rows {
        assert_eq!(row["commit"].as_str(), Some(exact.as_str()));
        assert_eq!(row["selector"].as_str(), Some("branch"));
    }
    let generations = cache.join("installed-v1");
    let original_generation = fs::read_dir(&generations).unwrap().next().unwrap().unwrap().path();
    let original_repo = fs::read_dir(&original_generation).unwrap().next().unwrap().unwrap().path();
    let original_head = fs::read(original_repo.join(".git/HEAD")).unwrap();
    let original_config = fs::read(original_repo.join(".git/config")).unwrap();
    assert!(!original_repo.join("wang.toml").exists());

    assert!(f.cli(&app, home, "get", false).status.success());
    assert!(f.cli(&app, home, "check", false).status.success());
    let run = f.cli(&app, home, "run", false);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"42\n7\n");
    assert!(run.stderr.is_empty(), "{run:?}");
    assert_eq!(fs::read(&lock_path).unwrap(), lock);

    // A requested different pin never advances an existing application lock.
    let conflicted = f.install_member(&app, home, "higher", &bad);
    assert_eq!(conflicted.status.code(), Some(1), "{conflicted:?}");
    assert!(String::from_utf8_lossy(&conflicted.stderr).contains("conflicting wang.lock pins"), "{conflicted:?}");
    assert_eq!(fs::read(&lock_path).unwrap(), lock);

    let missing = application("rootless_missing", &format!(
        "absent={{git_package={{origin='{}',branch='missing-member',subdir='libs/absent'}}}}\n", f.url),
        b"fn main() {}\n");
    let missing_lock = missing.join("wang.lock");
    fs::write(&missing_lock, b"version = 2\n").unwrap();
    let refused = f.install_member(&missing, home, "absent", &exact);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(refused.stdout.is_empty());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("missing or redirected Git package subdir"), "{refused:?}");
    assert_eq!(fs::read(&missing_lock).unwrap(), b"version = 2\n");
    assert_eq!(fs::read_dir(&generations).unwrap().count(), 1);

    let tagged = application("rootless_tag", &format!(
        "base={{git_package={{origin='{}',tag='stable',subdir='libs/base'}}}}\n", f.url),
        b"import base;\nfn main() { Io.Println(base.base()); }\n");
    let tag_install = f.install_member(&tagged, home, "base", &exact);
    assert!(tag_install.status.success(), "{tag_install:?}");
    let tag_run = f.cli(&tagged, home, "run", false);
    assert!(tag_run.status.success(), "{tag_run:?}");
    assert_eq!(tag_run.stdout, b"7\n");
    assert!(tag_run.stderr.is_empty(), "{tag_run:?}");
    assert_eq!(fs::read_dir(&generations).unwrap().count(), 2);
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 1, "transaction stage was not cleaned");
    assert_eq!(fs::read(original_repo.join(".git/HEAD")).unwrap(), original_head);
    assert_eq!(fs::read(original_repo.join(".git/config")).unwrap(), original_config);
}
