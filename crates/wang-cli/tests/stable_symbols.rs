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

    let archive = first.join("project.wanglib");
    fs::write(&archive, b"legacy archive data").unwrap();
    rejects(
        &first,
        &scratch,
        "project.wanglib",
        "E_STABLE_SYMBOL_ARCHIVE",
        "source projects",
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

#[test]
fn schema_and_field_identity_is_package_scoped_and_stable_across_versions() {
    let scratch = root("schema-identity");
    let manifest = |namespace: &str, version: &str| {
        format!(
            "[package]\nname = \"app\"\nstable_id = \"{namespace}\"\nversion = \"{version}\"\nentry = \"src/main.wang\"\n"
        )
    };
    let query = |namespace: &str, version: &str, source: &str| {
        write(&scratch.join("wang.toml"), &manifest(namespace, version));
        write(&scratch.join("src/main.wang"), source);
        stable(&scratch, &scratch.join("home"))
    };

    let v1 = query(
        "test.app",
        "1.0.0",
        r#"
@WangSchema(id = "game.room", version = 1)
class Room {
    @WangField(id = 1) health: int;
    @WangField(id = 2) retired: int;
}
@WangRecord(id = "game.save", version = 1)
class Save {
    @WangField(id = 1) health: int;
}
fn main() {}
"#,
    );
    let schemas = v1["schemas"].as_array().unwrap();
    assert_eq!(schemas.len(), 2, "{v1}");
    let find_schema = |doc: &Value, kind: &str, declared: &str| {
        doc["schemas"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["kind"] == kind && s["declared_id"] == declared)
            .cloned()
            .unwrap_or_else(|| panic!("missing {kind} schema {declared}: {doc}"))
    };
    let room_v1 = find_schema(&v1, "hot", "game.room");
    assert_eq!(room_v1["version"], 1);
    assert_eq!(room_v1["class"], "Room");
    assert_eq!(room_v1["package"]["namespace"], "test.app");
    let room_id = room_v1["schema_id"].as_str().unwrap().to_string();
    assert!(room_id.starts_with("wsch1:"), "{room_id}");
    let save_v1 = find_schema(&v1, "record", "game.save");
    let save_id = save_v1["schema_id"].as_str().unwrap().to_string();
    assert_ne!(room_id, save_id);
    let field_v1 = |schema: &Value, id: u64| {
        schema["fields"]
            .as_array()
            .unwrap()
            .iter()
            .chain(schema["reserved"].as_array().unwrap())
            .find(|f| f["declared_id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("missing field id {id}: {schema}"))
    };
    let health_v1 = field_v1(&room_v1, 1);
    let health_id = health_v1["field_id"].as_str().unwrap().to_string();
    assert!(health_id.starts_with("wfld1:"), "{health_id}");
    let retired_v1 = field_v1(&room_v1, 2);
    let retired_id = retired_v1["field_id"].as_str().unwrap().to_string();
    assert_ne!(health_id, retired_id);

    let v2 = query(
        "test.app",
        "2.0.0",
        r#"
@WangSchema(id = "game.room", version = 2)
@WangReservedField(id = 2)
class RenamedRoom {
    @WangField(id = 3) label: string;
    @WangField(id = 1) hp: int;
}
@WangRecord(id = "game.save", version = 2)
@WangReservedField(id = 2, wire = "int64")
class RenamedSave {
    @WangField(id = 1) hp: int;
}
fn main() {}
"#,
    );
    let room_v2 = find_schema(&v2, "hot", "game.room");
    assert_eq!(room_v2["schema_id"], room_id.as_str(), "{v2}");
    assert_eq!(room_v2["version"], 2);
    assert_eq!(room_v2["class"], "RenamedRoom");
    assert_eq!(field_v1(&room_v2, 1)["field_id"], health_id.as_str());
    assert_eq!(field_v1(&room_v2, 1)["name"], "hp");
    assert_eq!(field_v1(&room_v2, 2)["field_id"], retired_id.as_str());
    let label = field_v1(&room_v2, 3);
    assert!(label["field_id"].as_str().unwrap().starts_with("wfld1:"));
    assert_ne!(label["field_id"], health_id.as_str());
    let save_v2 = find_schema(&v2, "record", "game.save");
    assert_eq!(save_v2["schema_id"], save_id.as_str());
    assert_eq!(field_v1(&save_v2, 2)["wire"], "int64");

    let other = query(
        "test.other",
        "2.0.0",
        r#"
@WangSchema(id = "game.room", version = 2)
class RenamedRoom {
    @WangField(id = 1) hp: int;
}
fn main() {}
"#,
    );
    let other_room = find_schema(&other, "hot", "game.room");
    assert_ne!(other_room["schema_id"], room_id.as_str());
    assert_ne!(
        field_v1(&other_room, 1)["field_id"],
        health_id.as_str()
    );
}
