use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use wang_core::driver::{build, build_project_cached, build_sources};
use wang_core::loader::ParseCache;
use wang_core::manifest::Project;

struct Package {
    root: PathBuf,
    files: Vec<String>,
}

impl Package {
    fn new(sources: &[(String, String)]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..32 {
            let slot = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join(format!("wang-import-depth-{}-{slot}", std::process::id()));
            match fs::create_dir(&root) {
                Ok(()) => {
                    let mut fixture = Self {
                        root,
                        files: Vec::new(),
                    };
                    for (name, source) in sources {
                        fixture.files.push(name.clone());
                        fs::write(fixture.root.join(name), source).unwrap();
                    }
                    return fixture;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("create import fixture: {error}"),
            }
        }
        panic!("no exclusive import fixture path available");
    }
}

impl Drop for Package {
    fn drop(&mut self) {
        for name in &self.files {
            let _ = fs::remove_file(self.root.join(name));
        }
        let _ = fs::remove_dir(&self.root);
    }
}

fn chain(count: usize, cycle: bool) -> Vec<(String, String)> {
    (0..count)
        .map(|id| {
            let name = format!("m{id}.wang");
            let import = if id + 1 < count {
                format!("import \"m{}.wang\" as next;", id + 1)
            } else if cycle {
                "import \"m0.wang\" as start;".into()
            } else {
                String::new()
            };
            let suffix = if id == 0 { " fn main() {}" } else { "" };
            (name, format!("{import}{suffix}"))
        })
        .collect()
}

#[test]
fn filesystem_and_memory_sources_reject_the_same_active_depth() {
    let valid = chain(64, false);
    let package = Package::new(&valid);
    let result = build(&package.root.join("m0.wang")).unwrap();
    assert_eq!(result.program.modules.len(), 64);
    assert_eq!(
        build_sources("m0.wang", &valid).unwrap().modules.len(),
        64
    );

    let invalid = chain(65, false);
    let package = Package::new(&invalid);
    let project = Project::discover(&package.root.join("m0.wang")).unwrap();
    let err = build_project_cached(&project, None, &mut ParseCache::default())
        .err()
        .expect("65 active modules must be rejected before codegen");
    assert_eq!(err[0].code.as_deref(), Some("E_IMPORT_DEPTH"));
    assert!(err[0].message.contains("m64.wang"));
    let err = build_sources("m0.wang", &invalid).err().unwrap();
    assert!(err[0].message.contains("E_ARCHIVE_DEPTH"));
}

#[test]
fn width_and_already_seen_cycles_do_not_consume_the_active_depth_budget() {
    let cycle = chain(64, true);
    let package = Package::new(&cycle);
    assert_eq!(
        build(&package.root.join("m0.wang"))
            .unwrap()
            .program
            .modules
            .len(),
        64
    );
    assert_eq!(build_sources("m0.wang", &cycle).unwrap().modules.len(), 64);

    let mut sources = Vec::new();
    let mut entry = String::new();
    for id in 1..=70 {
        entry.push_str(&format!("import \"m{id}.wang\" as w{id};\n"));
        sources.push((format!("m{id}.wang"), String::new()));
    }
    entry.push_str("fn main() {}");
    sources.push(("m0.wang".into(), entry));
    let package = Package::new(&sources);
    assert_eq!(
        build(&package.root.join("m0.wang"))
            .unwrap()
            .program
            .modules
            .len(),
        71
    );
    assert_eq!(
        build_sources("m0.wang", &sources).unwrap().modules.len(),
        71
    );
}
