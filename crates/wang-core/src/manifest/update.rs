//! Only explicit Git updates advance beyond the current pin.
use super::{identity_lock::offline_git_command, git_head, is_commit_id, Dependency, LockPackage, LockSelector};
use std::path::{Path, PathBuf};
use std::fs;
use std::process::Command;

pub(super) fn remote_ref(name: &str, dep: &Dependency) -> Result<String, String> {
    let source = if let Some(tag) = &dep.tag {
        format!("refs/tags/{tag}")
    } else if let Some(branch) = &dep.branch {
        format!("refs/heads/{branch}")
    } else {
        return Ok("HEAD".to_owned());
    };
    // Check the full name (not --branch shorthand). In particular, reject
    // refspec patterns, destinations and revisions before resolving the cache.
    let valid = Command::new("git")
        .args(["check-ref-format", &source])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !valid.status.success() {
        return Err(format!("invalid Git reference for dependency {name}"));
    }
    Ok(source)
}

pub(super) fn check_tag(
    name: &str,
    dep: &Dependency,
    pin: Option<&LockPackage>,
    commit: &str,
) -> Result<(), String> {
    // Ambiguous legacy pins retain the conservative immutable-tag guard.
    if let Some(old) = pin.filter(|p| dep.tag.is_some() && p.tag == dep.tag
        && p.selector != Some(LockSelector::Branch))
    {
        if old.commit.as_deref() != Some(commit) {
            return Err(format!(
                "locked Git tag changed for dependency {name}; select a different tag explicitly"
            ));
        }
    }
    Ok(())
}

pub(super) fn refresh_to_tip(
    repo: &Path,
    name: &str,
    dep: &Dependency,
    pin: Option<&LockPackage>,
    source: &str,
    owner: Option<&str>,
) -> Result<String, String> {
    let named = dep.tag.is_some() || dep.branch.is_some();
    if named {
        check_named_origin(repo, name, dep.git.as_deref().ok_or("missing named Git origin")?)?;
    }
    let run = |args: &[&str], step: &str| -> Result<Vec<u8>, String> {
        let mut git = Command::new("git");
        git.arg("-C").arg(repo);
        if named {
            super::configure_named_git(&mut git);
            bind_checkout(&mut git);
        }
        if named && matches!(args.first().copied(), Some("fetch" | "checkout")) {
            // Local recurse configuration must not extend the exact named
            // source's fetch or checkout to an independent submodule.
            git.arg(args[0]).arg("--no-recurse-submodules").args(&args[1..]);
        } else {
            git.args(args);
        }
        let output = git.output()
            .map_err(|e| format!("cannot run git: {e}"))?;
        if !output.status.success() {
            // Remote diagnostics may include a credential-bearing URL.
            return Err(format!("cannot {step} for dependency {name}"));
        }
        Ok(output.stdout)
    };

    // A single explicit source, no opportunistic tags or tracking refspecs,
    // and replace (never append to) FETCH_HEAD. Do not read it on failure.
    run(
        &[
            "fetch",
            "--no-tags",
            "--refmap=",
            "--write-fetch-head",
            "origin",
            source,
        ],
        "fetch the requested Git reference",
    )?;
    let raw = run(
        &["rev-parse", "--verify", "FETCH_HEAD^{commit}"],
        "resolve the fetched Git commit",
    )?;
    let commit = std::str::from_utf8(&raw)
        .ok()
        .map(str::trim)
        .filter(|oid| is_commit_id(oid))
        .ok_or_else(|| format!("invalid fetched Git commit for dependency {name}"))?;

    check_tag(name, dep, pin, commit)?;
    if owner.is_some_and(|required| required != commit) {
        return Err(format!(
            "fetched Git commit disagrees with declaring package lock for dependency {name}"
        ));
    }
    run(&["checkout", "--detach", commit], "check out the fetched Git commit")?;
    let exact = if named { detached_head(repo).as_deref() == Some(commit) } else { git_head(repo)? == commit };
    if !exact {
        return Err(format!("Git HEAD disagrees with the fetched commit for dependency {name}"));
    }
    if named {
        let stamp = format!("{}:{commit}", typed_slot_name(repo)?);
        run(&["config", "--local", "wang.selector-tip", &stamp], "record the selected Git tip")?;
    }
    Ok(commit.to_owned())
}

fn ordinary_dir(path: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else { return false };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 { return false; }
    }
    metadata.is_dir()
}

pub(super) fn installed_named_slot(cache: &Path, name: &str) -> Result<PathBuf, String> {
    let missing = || format!(
        "missing typed Git cache for dependency {name}; run wang get --update in the lock-owning package"
    );
    let admin = cache.join(".git");
    if !ordinary_dir(cache) || !ordinary_dir(&admin) {
        return Err(missing());
    }
    let config = admin.join("config");
    let metadata = fs::symlink_metadata(&config).map_err(|_| missing())?;
    if !metadata.is_file() || config.canonicalize().map_err(|_| missing())?
        != admin.canonicalize().map_err(|_| missing())?.join("config")
        || ["commondir", "objects/info/alternates"].iter()
            .any(|relative| !matches!(fs::symlink_metadata(admin.join(relative)),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound))
    {
        return Err(missing());
    }
    let parent = cache.parent().ok_or_else(missing)?.canonicalize().map_err(|_| missing())?;
    let expected = parent.join(cache.file_name().ok_or_else(missing)?);
    let actual = cache.canonicalize().map_err(|_| missing())?;
    if actual != expected || actual.join(".git").canonicalize().map_err(|_| missing())? != actual.join(".git") {
        return Err(missing());
    }
    Ok(actual)
}

fn bind_checkout(cmd: &mut Command) {
    // Both callers set -C to the validated cache root. Bind its exact
    // checkout without feeding Git for Windows a canonical verbatim path
    // in --git-dir, or allowing discovery of an ancestor repository.
    cmd.args(["--git-dir=.git", "--work-tree=."]);
}

fn offline_named_command(repo: &Path) -> Command {
    let mut git = offline_git_command(repo, &[]);
    super::configure_named_git(&mut git);
    bind_checkout(&mut git);
    git
}

fn typed_slot_name(repo: &Path) -> Result<&str, String> {
    repo.file_name().and_then(|name| name.to_str())
        .filter(|name| name.strip_prefix("selector-v2-").is_some_and(|key|
            key.len() == 64 && is_commit_id(key)))
        .ok_or_else(|| "invalid typed Git cache slot".into())
}

pub(super) fn named_read(repo: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    for attempt in 0..8 {
        let output = offline_named_command(repo).args(args).output()
            .map_err(|_| "cannot run Git for the typed dependency cache")?;
        if output.status.success() { return Ok(output.stdout); }
        if !output.stderr.is_empty() || attempt == 7 {
            return Err("cannot read the typed Git cache".into());
        }
    }
    unreachable!()
}

fn check_named_origin(repo: &Path, name: &str, origin: &str) -> Result<(), String> {
    let keys = named_read(repo, &["config", "--local", "--no-includes", "--name-only", "--list"])?;
    let keys = std::str::from_utf8(&keys).map_err(|_| "invalid typed Git cache configuration")?;
    if keys.lines().map(str::to_ascii_lowercase).any(|key| {
        key.starts_with("include.") || key.starts_with("includeif.")
            || key.starts_with("filter.") || key.starts_with("url.")
            || key == "core.worktree" || key == "extensions.worktreeconfig"
            || key == "remote.origin.uploadpack" || key == "remote.origin.receivepack"
    }) {
        return Err(format!("unsafe Git cache configuration for dependency {name}"));
    }
    let url = named_read(repo, &["config", "--local", "--no-includes", "--get-all", "remote.origin.url"])?;
    if std::str::from_utf8(&url).ok().and_then(|out| {
        let mut lines = out.lines();
        let first = lines.next()?;
        lines.next().is_none().then_some(first)
    }) != Some(origin) || std::str::from_utf8(
        &named_read(repo, &["remote", "get-url", "origin"])?
    ).map(str::trim_end).ok() != Some(origin) {
        return Err(format!("typed Git cache origin does not match dependency {name}"));
    }
    Ok(())
}

fn detached_head(repo: &Path) -> Option<String> {
    let status = offline_named_command(repo).args(["symbolic-ref", "--quiet", "HEAD"]).output().ok()?;
    if status.status.code() != Some(1) { return None; }
    let raw = named_read(repo, &["rev-parse", "--verify", "HEAD^{commit}"]).ok()?;
    let head = std::str::from_utf8(&raw).ok()?.trim();
    is_commit_id(head).then(|| head.to_owned())
}

pub(super) fn admitted_named_tip(repo: &Path, name: &str, origin: &str) -> Result<String, String> {
    admitted_named_tip_for_slot(repo, name, origin, None)
}

/// Immutable generations use a compact worktree leaf. Check the same
/// selector stamp against the caller's exact derived origin/ref slot instead
/// of interpreting that leaf as a legacy slot name.
pub(super) fn admitted_named_tip_for_slot(
    repo: &Path, name: &str, origin: &str, expected_slot: Option<&str>,
) -> Result<String, String> {
    check_named_origin(repo, name, origin)?;
    let invalid = || format!(
        "no admitted Git tip for dependency {name}; run wang get --update in the lock-owning package"
    );
    let stamp = named_read(repo, &["config", "--local", "--no-includes", "--get-all", "wang.selector-tip"])
        .map_err(|_| invalid())?;
    let stamp = std::str::from_utf8(&stamp).map_err(|_| invalid())?.trim_end();
    let (slot, commit) = stamp.split_once(':').ok_or_else(invalid)?;
    let expected_slot = match expected_slot {
        Some(expected) if typed_slot_name(Path::new(expected))? == expected => expected,
        Some(_) => return Err("invalid typed Git cache slot".into()),
        None => typed_slot_name(repo)?,
    };
    if slot != expected_slot || !is_commit_id(commit)
        || detached_head(repo).as_deref() != Some(commit) {
        return Err(invalid());
    }
    Ok(commit.to_owned())
}

/// Unlike the legacy restore path, never check out or fetch an object.
pub(super) fn require_installed_pin(repo: &Path, name: &str, origin: &str, pin: &str) -> Result<(), String> {
    check_named_origin(repo, name, origin)?;
    if detached_head(repo).as_deref() == Some(pin) {
        Ok(())
    } else {
        Err(format!("E_GIT_PACKAGE_PIN: installed named Git checkout for {name} does not match its locked commit; provision the exact detached checkout separately"))
    }
}

pub(super) fn ensure_named_pin(repo: &Path, name: &str, origin: &str, pin: &str) -> Result<(), String> {
    check_named_origin(repo, name, origin)?;
    if detached_head(repo).as_deref() == Some(pin) { return Ok(()); }
    let invalid = || format!(
        "cannot restore pinned commit offline for dependency {name}; provision its exact object in the typed cache"
    );
    let object = format!("{pin}^{{commit}}");
    let bytes = named_read(repo, &["rev-parse", "--verify", &object]).map_err(|_| invalid())?;
    // Checkout is the sole local restore mutation. Do not permit hooks,
    // submodule operations or configured clean/smudge/process filters.
    let filters = offline_named_command(repo)
        .args(["config", "--name-only", "--get-regexp", "^filter[.]"])
        .output().map_err(|_| invalid())?;
    if filters.status.code() != Some(1) || !filters.stdout.is_empty() { return Err(invalid()); }
    if std::str::from_utf8(&bytes).map(str::trim).ok() != Some(pin)
        || named_read(repo, &["cat-file", "-e", &object]).is_err()
        || named_read(repo, &["-c", "core.hooksPath=/dev/null", "checkout", "--no-recurse-submodules", "--detach", pin]).is_err()
        || detached_head(repo).as_deref() != Some(pin)
    {
        return Err(invalid());
    }
    Ok(())
}
