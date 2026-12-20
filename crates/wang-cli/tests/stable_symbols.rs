use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const REMOTE: &str = "https://identity.invalid/team/shared.git";
static NEXT_CASE: AtomicUsize = AtomicUsize::new(0);

fn root(label: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    for _ in 0..32 {
        let target = base.join(format!(
            "checked-identity-{label}-{}-{}",
            std::process::id(),
            NEXT_CASE.fetch_add(1, Ordering::Relaxed),
        ));
        match fs::create_dir(&target) {
            Ok(()) => return target,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => panic!("fixture directory: {err}"),
        }
    }
    panic!("unable to create unique fixture directory");
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn cli(root: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wang"))
        .current_dir(root)
        .env("WANG_HOME", home)
        .args(args)
        .output()
        .unwrap()
}

fn parsed(output: &Output) -> Value {
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "invalid query JSON {err}: {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn stable(root: &Path, home: &Path) -> Value {
    let out = cli(root, home, &["stable-symbols", ".", "--json"]);
    let data = parsed(&out);
    assert!(out.status.success(), "{data}");
    assert_eq!(data["format"], "wang-stable-symbols/1");
    assert_eq!(data["ok"], true);
    data
}

fn rejects(root: &Path, home: &Path, path: &str, code: &str, message: &str) {
    let output = cli(root, home, &["stable-symbols", path, "--json"]);
    let data = parsed(&output);
    assert_eq!(output.status.code(), Some(1), "{data}");
    assert_eq!(data["format"], "wang-stable-symbols/1");
    assert_eq!(data["ok"], false);
    assert!(data["symbols"].is_null());
    assert!(
        data["diagnostics"].as_array().unwrap().iter().any(|d| {
            d["code"] == code && d["message"].as_str().unwrap_or("").contains(message)
        }),
        "expected {code} {message}, got {data}"
    );
}

fn root_manifest(dependencies: &str) -> String {
    format!(
        r#"[package]
name = "app"
stable_id = "test.app"
version = "1.0.0"
entry = "src/main.wang"

{dependencies}
"#
    )
}

#[test]
fn specialization_has_no_synthetic_stable_symbol_rows() {
    let scratch = root("specialization");
    write(&scratch.join("wang.toml"), &root_manifest(""));
    write(&scratch.join("src/main.wang"), r#"
        @Specialize fn pass<T>(x:T)->T { return x; }
        @WangSymbol(id = "published")
        pub fn Published() -> float64 { return pass(1.25); }
        fn main() { Io.Println(pass(true)); }
    "#);
    let result = stable(&scratch, &scratch.join("home"));
    let symbols = result["symbols"].as_array().unwrap();
    assert_eq!(symbols.len(), 1, "{result}");
    assert_eq!(symbols[0]["name"], "Published");
}

#[test]
fn source_namespace_survives_renames_import_reorder_and_checkout_moves() {
    let scratch = root("renames");
    let first = scratch.join("checkout-a");
    let second = scratch.join("another checkout").join("nested");
    for (workspace, main) in [
        (
            &first,
            r#"
import "utility.wang" as left;
import "helper.wang" as right;
@WangSymbol(id = "entrypoint")
pub fn earlier() -> int { return left.value() + right.value(); }
fn main() { Panic("queries do not run the entry point"); }
"#,
        ),
        (
            &second,
            r#"
import "helper.wang" as swapped;
import "utility.wang" as renamed;
@WangSymbol(id = "entrypoint")
pub fn latest() -> int { return swapped.value() + renamed.value(); }
fn main() { Panic("queries do not run the entry point"); }
"#,
        ),
    ] {
        write(&workspace.join("wang.toml"), &root_manifest(""));
        write(&workspace.join("src/main.wang"), main);
        write(
            &workspace.join("src/utility.wang"),
            r#"
@WangSymbol(id = "utility")
pub fn value() -> int { return 20; }
"#,
        );
        write(
            &workspace.join("src/helper.wang"),
            r#"
@WangSymbol(id = "helper")
pub fn value() -> int { return 22; }
"#,
        );
    }
    let a = stable(&first, &scratch);
    let b = stable(&second, &scratch);
    let rows = |data: &Value| {
        data["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["declared_id"].as_str().unwrap().to_string(),
                    row["symbol_id"].as_str().unwrap().to_string(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert_eq!(rows(&a).len(), 3);
    assert_eq!(rows(&a), rows(&b));
    let main = b["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["declared_id"] == "entrypoint")
        .unwrap();
    assert_eq!(main["name"], "latest");
    assert_eq!(main["module"], "src/main.wang");
    assert_eq!(
        main["package"]["package_id"],
        "wpkg1:31a4854bb9c6d8c303ed08036af42262fcc1db2ead376132f7ec4f83e1efaf1c"
    );
    assert_eq!(
        main["symbol_id"],
        "wsym1:ac724da5873eb93e261b1f5f68c96c77d8ed15d0f71d9675af4d025f7b95d627"
    );
    assert_eq!(main["package"]["namespace"], "test.app");
    assert_eq!(main["package"]["version"], "1.0.0");
    assert!(main["package"]["git"].is_null());

    // The existing query keeps short, project-local keys and protocol.
    let legacy = cli(&first, &scratch, &["symbols", ".", "--json"]);
    let legacy = parsed(&legacy);
    assert_eq!(legacy["format"], "wang-symbols/1");
    assert!(legacy["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["symbol_id"] == "fn:m0::earlier"));

    let archive = cli(
        &first,
        &scratch,
        &["build-lib", "--format", "1", ".", "-o", "project.wanglib"],
    );
    assert!(
        archive.status.success(),
        "{}",
        String::from_utf8_lossy(&archive.stderr)
    );
    assert!(first.join("project.wanglib").is_file());
    rejects(
        &first,
        &scratch,
        "project.wanglib",
        "E_STABLE_SYMBOL_ARCHIVE",
        "lock provenance",
    );
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn cache(home: &Path, tag: &str) -> PathBuf {
    wang_core::manifest::package_cache_dir_under(home, REMOTE, Some(tag), None)
}

fn install(home: &Path, tag: &str, version: &str, value: i64) -> (PathBuf, String) {
    let repo = cache(home, tag);
    write(
        &repo.join("wang.toml"),
        &format!(
            r#"[package]
name = "same-name"
stable_id = "test.shared"
version = "{version}"
entry = "lib.wang"
"#
        ),
    );
    write(
        &repo.join("lib.wang"),
        &format!(
            r#"
@WangSymbol(id = "shared-value")
pub fn read_value() -> int {{ return {value}; }}
"#
        ),
    );
    git(&repo, &["init", "--quiet"]);
    for (key, value) in [
        ("user.email", "fixture@example.invalid"),
        ("user.name", "Wang identity fixture"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
    ] {
        git(&repo, &["config", "--local", key, value]);
    }
    git(&repo, &["remote", "add", "origin", REMOTE]);
    git(&repo, &["add", "wang.toml", "lib.wang"]);
    git(&repo, &["commit", "--quiet", "-m", tag]);
    git(&repo, &["tag", tag]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    (repo, head)
}

fn lock_entry(alias: &str, tag: &str, hash: &str) -> String {
    format!(
        r#"
[[packages]]
name = "{alias}"
git = "{REMOTE}"
selector = "tag"
tag = "{tag}"
commit = "{hash}"
"#
    )
}

#[test]
fn locked_origins_disambiguate_repeated_packages_and_never_repair_cache() {
    let scratch = root("locks");
    let workspace = scratch.join("project");
    let home = scratch.join("installed-cache");
    let (old, old_commit) = install(&home, "v1", "1.0.0", 10);
    let (_, new_commit) = install(&home, "v2", "2.0.0", 20);
    let (_, alternate_commit) = install(&home, "alt", "1.0.0", 11);
    let manifest = root_manifest(&format!(
        r#"[dependencies]
alpha = {{ git = "{REMOTE}", tag = "v1" }}
beta = {{ git = "{REMOTE}", tag = "v2" }}
other = {{ git = "{REMOTE}", tag = "alt" }}
"#
    ));
    write(&workspace.join("wang.toml"), &manifest);
    let a = lock_entry("alpha", "v1", &old_commit);
    let b = lock_entry("beta", "v2", &new_commit);
    let c = lock_entry("other", "alt", &alternate_commit);
    let all = format!("version = 2\n{a}{b}{c}");
    write(&workspace.join("wang.lock"), &all);
    let main = workspace.join("src/main.wang");
    write(
        &main,
        "import alpha as old;\nimport beta as newlib;\nimport other as extra;\nfn main() {}\n",
    );
    let forward = stable(&workspace, &home);
    write(
        &main,
        "import other as changed;\nimport beta as newer;\nimport alpha as older;\nfn main() {}\n",
    );
    let backward = stable(&workspace, &home);
    assert_eq!(forward, backward);
    let rows = forward["symbols"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r["module"] == "lib.wang"
        && r["package"]["display_name"] == "same-name"
        && r["package"]["git"]["origin"] == "https://identity.invalid/team/shared"));
    for (version, commit) in [
        ("1.0.0", &old_commit),
        ("2.0.0", &new_commit),
        ("1.0.0", &alternate_commit),
    ] {
        assert!(rows.iter().any(|r| r["package"]["version"] == version
            && r["package"]["git"]["commit"] == commit.as_str()));
    }
    let empty_cache = scratch.join("not-installed");
    rejects(
        &workspace,
        &empty_cache,
        ".",
        "E_STABLE_SYMBOL_LOCK",
        "not installed",
    );
    assert!(
        !empty_cache.exists(),
        "query must not create or fetch into the cache"
    );

    write(&workspace.join("wang.lock"), &format!("{all}{a}"));
    rejects(
        &workspace,
        &home,
        ".",
        "E_STABLE_SYMBOL_LOCK",
        "ambiguous wang.lock",
    );

    write(
        &workspace.join("wang.lock"),
        &format!(
            "version = 2\n{}{b}{c}",
            lock_entry("alpha", "v1", &new_commit)
        ),
    );
    rejects(
        &workspace,
        &home,
        ".",
        "E_STABLE_SYMBOL_LOCK",
        "HEAD is not the locked commit",
    );
    assert_eq!(git(&old, &["rev-parse", "HEAD"]), old_commit);

    write(&workspace.join("wang.lock"), &all);
    write(&old.join("lib.wang"), "fn locally_changed() {}\n");
    rejects(
        &workspace,
        &home,
        ".",
        "E_STABLE_SYMBOL_LOCK",
        "worktree for dependency alpha is dirty",
    );
    assert_eq!(
        fs::read_to_string(old.join("lib.wang")).unwrap(),
        "fn locally_changed() {}\n"
    );

    write(&workspace.join("wang.lock"), "version = 1\n");
    rejects(
        &workspace,
        &home,
        ".",
        "E_STABLE_SYMBOL_LOCK",
        "is not pinned",
    );
}

#[test]
fn marked_ids_require_public_unambiguous_source_declarations() {
    let workspace = root("rejection");
    write(&workspace.join("wang.toml"), &root_manifest(""));
    let module = workspace.join("src/main.wang");
    for (source, message) in [
        (
            r#"@WangSymbol(id = "same") pub fn first() {} @WangSymbol(id = "same") pub fn second() {}"#,
            "duplicate stable symbol id",
        ),
        (
            r#"@WangSymbol(id = "private") fn internal() {}"#,
            "public top-level",
        ),
        (r#"@WangSymbol(2) pub fn bad() {}"#, "single named ASCII"),
        (
            r#"@WangSymbol(id = "a") @WangSymbol(id = "b") pub fn duplicate() {}"#,
            "duplicate @WangSymbol",
        ),
        (
            r#"pub class Room { @WangSymbol(id = "field") value: int; }"#,
            "public top-level",
        ),
    ] {
        write(&module, &format!("{source}\nfn main() {{}}"));
        rejects(&workspace, &workspace, ".", "E_STABLE_SYMBOL", message);
    }
    write(&module, "import portable;\nfn main() {}");
    write(
        &workspace.join("wang.toml"),
        &root_manifest("[dependencies]\nportable = { path = \"dep\" }"),
    );
    write(
        &workspace.join("dep/wang.toml"),
        "[package]\nname = \"dep\"\nstable_id = \"test.dep\"\nentry = \"lib.wang\"\n",
    );
    write(
        &workspace.join("dep/lib.wang"),
        r#"@WangSymbol(id = "export") pub fn value() {}"#,
    );
    rejects(
        &workspace,
        &workspace,
        ".",
        "E_STABLE_SYMBOL",
        "path dependency has no immutable Git lock",
    );

    // Resolving the same physical module first as a local file and then as a
    // dependency must not silently change which package owns its declaration.
    write(
        &module,
        "import \"../dep/lib.wang\" as by_file;\nimport portable as by_package;\nfn main() {}",
    );
    rejects(
        &workspace,
        &workspace,
        ".",
        "E_STABLE_SYMBOL_LOCK",
        "conflicting checked package owners",
    );
}

fn archive_value(path: &Path) -> Value {
    let bytes = fs::read(path).unwrap();
    let content = bytes.strip_prefix(b"WANGLIB\x01").unwrap();
    serde_json::from_slice(content).unwrap()
}

fn write_archive(path: &Path, header: &Value) {
    let mut bytes = b"WANGLIB\x01".to_vec();
    bytes.extend(serde_json::to_vec(header).unwrap());
    fs::write(path, bytes).unwrap();
}

fn verified_query(workspace: &Path, home: &Path, archive: &str, reference: &Path) -> Output {
    cli(
        workspace,
        home,
        &[
            "stable-symbols",
            archive,
            "--verify-source",
            reference.to_str().unwrap(),
            "--json",
        ],
    )
}

fn verified(workspace: &Path, home: &Path, archive: &str, reference: &Path) -> Value {
    let output = verified_query(workspace, home, archive, reference);
    let data = parsed(&output);
    assert!(output.status.success(), "{data}");
    assert_eq!(data["ok"], true);
    assert_eq!(data["format"], "wang-stable-symbols/1");
    assert_eq!(data["scope"], "archive-matched-to-checked-local-source");
    assert_eq!(
        data["verified_against"],
        "local-checked-source-and-git-locks"
    );
    assert_eq!(data["archive_sha256"].as_str().unwrap().len(), 64);
    data
}

fn archive_rejected(
    workspace: &Path,
    home: &Path,
    archive: &str,
    reference: &Path,
    expected: &str,
) {
    let output = verified_query(workspace, home, archive, reference);
    let data = parsed(&output);
    assert_eq!(output.status.code(), Some(1), "{data}");
    assert_eq!(data["ok"], false);
    assert!(data["symbols"].is_null());
    assert!(
        data["diagnostics"].as_array().unwrap().iter().any(|diag| {
            diag["code"] == "E_STABLE_SYMBOL_ARCHIVE"
                && diag["message"].as_str().unwrap_or("").contains(expected)
        }),
        "expected {expected}: {data}"
    );
}

fn archive_source(
    root: &Path,
    source: &str,
    alpha_tag: &str,
    alpha_commit: &str,
    beta_commit: &str,
) {
    let dependencies = format!(
        r#"
[dependencies]
alpha = {{ git = "{REMOTE}", tag = "{alpha_tag}" }}
beta = {{ git = "{REMOTE}", tag = "v2" }}

[build]
before = "hook.wang"
"#
    );
    write(&root.join("wang.toml"), &root_manifest(&dependencies));
    write(
        &root.join("wang.lock"),
        &format!(
            "version = 2\n{}{}",
            lock_entry("alpha", alpha_tag, alpha_commit),
            lock_entry("beta", "v2", beta_commit),
        ),
    );
    write(&root.join("src/main.wang"), source);
    write(
        &root.join("hook.wang"),
        "fn main() { Panic(\"build hook must never run for archive provenance\"); }",
    );
}

const ARCHIVE_SOURCE: &str = r#"
import alpha as left;
import alpha as again;
import beta as right;
import binary as built_in;

@WangSymbol(id = "entrypoint")
pub fn before_rename() -> int { return left.read_value() + again.read_value() + right.read_value(); }
fn main() { Panic("archive program must not run during provenance"); }
"#;

fn build_evidence(root: &Path, home: &Path, out: &str) {
    let result = cli(root, home, &["build-lib", "--format", "1", ".", "--provenance", "-o", out]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(root.join(out).is_file());
}

#[test]
fn archives_round_trip_against_moved_authority_and_keep_stable_symbols() {
    let scratch = root("archive-positive");
    let project = scratch.join("source");
    let mirror = scratch.join("moved checkout");
    let home = scratch.join("git-cache");
    let (_, alpha) = install(&home, "v1", "1.0.0", 17);
    let (_, beta) = install(&home, "v2", "2.0.0", 29);
    archive_source(&project, ARCHIVE_SOURCE, "v1", &alpha, &beta);
    archive_source(&mirror, ARCHIVE_SOURCE, "v1", &alpha, &beta);

    build_evidence(&project, &home, "one.wanglib");
    build_evidence(&mirror, &home, "same.wanglib");
    let one = project.join("one.wanglib");
    let same = mirror.join("same.wanglib");
    // Exact bytes, not merely calculated symbol IDs, are independent of
    // the authorized local absolute checkout path.
    assert_eq!(fs::read(&one).unwrap(), fs::read(&same).unwrap());
    let data = verified(&project, &home, "one.wanglib", &mirror);
    assert_eq!(data["symbols"], stable(&project, &home)["symbols"]);
    let descriptor = archive_value(&one);
    assert_eq!(descriptor["abi"], wang_core::wanglib::ABI_VERSION);
    let claims = descriptor["provenance"]["sources"].as_array().unwrap();
    assert_eq!(claims.len(), descriptor["files"].as_array().unwrap().len());
    assert!(claims
        .iter()
        .any(|row| row["owner"]["kind"] == "embedded-library"));
    assert!(claims
        .iter()
        .any(|row| row["owner"]["git"]["commit"] == alpha.as_str()));
    assert!(claims
        .iter()
        .any(|row| row["owner"]["git"]["commit"] == beta.as_str()));
    assert_eq!(
        descriptor["links"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|link| link["package"] == "alpha")
            .count(),
        1
    );
    // Ordinary runtime decode succeeds with the additive envelope and
    // reconstructed built-in/locked links; it does not verify archive claims.
    let ordinary = wang_core::wanglib::open(&one).unwrap();
    assert!(ordinary
        .program
        .functions
        .values()
        .any(|def| def.name == "before_rename"));

    let renamed = r#"
import binary as std_binary;
import beta as now_first;
import alpha as second;
import alpha as also_second;

@WangSymbol(id = "entrypoint")
pub fn after_rename() -> int {
    return now_first.read_value() + second.read_value() + also_second.read_value();
}
fn main() { Panic("archive program must not run during provenance"); }
"#;
    archive_source(&mirror, renamed, "v1", &alpha, &beta);
    build_evidence(&mirror, &home, "two.wanglib");
    let two = verified(&mirror, &home, "two.wanglib", &mirror);
    let ids = |value: &Value| {
        value["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["symbol_id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(&data),
        ids(&two),
        "archive identity must not depend on aliases/ordering"
    );
    assert_ne!(
        data["archive_sha256"], two["archive_sha256"],
        "exact archive digest must bind source text"
    );
    assert!(two["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["name"] == "after_rename"));
}

#[test]
fn verifier_rejects_claim_and_graph_tampering_and_another_exact_git_pin() {
    let scratch = root("archive-rejection");
    let project = scratch.join("source");
    let other_source = scratch.join("same data from another commit");
    let home = scratch.join("git-cache");
    let (_, alpha) = install(&home, "v1", "1.0.0", 17);
    let (_, beta) = install(&home, "v2", "2.0.0", 29);
    let (_, other_alpha) = install(&home, "alt", "1.0.0", 17);
    assert_ne!(alpha, other_alpha);
    archive_source(&project, ARCHIVE_SOURCE, "v1", &alpha, &beta);
    archive_source(&other_source, ARCHIVE_SOURCE, "alt", &other_alpha, &beta);
    build_evidence(&project, &home, "complete.wanglib");
    rejects(
        &project,
        &home,
        "complete.wanglib",
        "E_STABLE_SYMBOL_ARCHIVE",
        "--verify-source",
    );
    archive_rejected(
        &project,
        &home,
        "complete.wanglib",
        &other_source,
        "claims do not match",
    );
    let base = archive_value(&project.join("complete.wanglib"));
    let entry = base["entry"].as_str().unwrap();
    let index = base["files"]
        .as_array()
        .unwrap()
        .iter()
        .position(|file| file["name"] == entry)
        .unwrap();
    let claim = base["provenance"]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .position(|file| file["archive_file"] == entry)
        .unwrap();

    let mut change = base.clone();
    change.as_object_mut().unwrap().remove("provenance");
    write_archive(&project.join("unproven.wanglib"), &change);
    assert!(wang_core::wanglib::open(&project.join("unproven.wanglib")).is_ok());
    archive_rejected(
        &project,
        &home,
        "unproven.wanglib",
        &project,
        "no source provenance claims",
    );

    let mut change = base.clone();
    change["files"][index]["source"] = Value::String(String::new());
    write_archive(&project.join("source-tamper.wanglib"), &change);
    archive_rejected(
        &project,
        &home,
        "source-tamper.wanglib",
        &project,
        "source bytes or runtime graph",
    );
    change["provenance"]["sources"][claim]["source_sha256"] =
        Value::String("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into());
    write_archive(&project.join("rehashed.wanglib"), &change);
    archive_rejected(
        &project,
        &home,
        "rehashed.wanglib",
        &project,
        "claims do not match",
    );

    let mut change = base.clone();
    change["links"][0]["to"] = Value::String(entry.into());
    write_archive(&project.join("link-tamper.wanglib"), &change);
    archive_rejected(
        &project,
        &home,
        "link-tamper.wanglib",
        &project,
        "source bytes or runtime graph",
    );
    let mut change = base.clone();
    change["required"]
        .as_array_mut()
        .unwrap()
        .push(Value::String("unknown-capability".into()));
    write_archive(&project.join("capability-tamper.wanglib"), &change);
    archive_rejected(
        &project,
        &home,
        "capability-tamper.wanglib",
        &project,
        "source bytes or runtime graph",
    );

    for (field, expected) in [
        ("files", "duplicate archived source"),
        ("links", "duplicate or ambiguous archived package link"),
    ] {
        let mut change = base.clone();
        let duplicate = change[field][0].clone();
        change[field].as_array_mut().unwrap().push(duplicate);
        let artifact = format!("duplicate-{field}.wanglib");
        write_archive(&project.join(&artifact), &change);
        archive_rejected(&project, &home, &artifact, &project, expected);
    }

    let mut change = base.clone();
    let repeated = change["provenance"]["sources"][claim].clone();
    change["provenance"]["sources"]
        .as_array_mut()
        .unwrap()
        .insert(claim, repeated);
    write_archive(&project.join("duplicate-claim.wanglib"), &change);
    archive_rejected(
        &project,
        &home,
        "duplicate-claim.wanglib",
        &project,
        "duplicate or unsorted provenance",
    );
}
