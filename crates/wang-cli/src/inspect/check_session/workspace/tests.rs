//! One in-process editor transcript. The fixture never invokes Wang or a hook.
use super::*;
use std::collections::BTreeMap;
use std::fs;

const WORKSPACE: &str = "[workspace]\nmembers=['.']\n";
const MANIFEST: &str = "[package]\nname='same-name'\nversion='0.1.0'\nentry='main.wang'\n";
const ROOT: &str = "fn main() {}\n";
const GOOD: &str = "fn main() { var label: string = \"猫\"; var n: int32 = 7; }\n";
const BAD: &str = "fn main() { var label: string = \"猫\"; var n: int32 = \"错\"; }\n";
const CHECK: &str = "{\"format\":\"wang-check-session/1\",\"op\":\"check\"}\n";
const QUIT: &str = "{\"format\":\"wang-check-session/1\",\"op\":\"quit\"}\n";
const DIRS: [&str; 2] = ["nested", "nested/tool"];
const FILES: [(&str, &str); 5] = [
    ("wang.project.toml", WORKSPACE),
    ("wang.toml", MANIFEST),
    ("main.wang", ROOT),
    ("nested/tool/wang.toml", MANIFEST),
    ("nested/tool/main.wang", GOOD),
];

struct Tree(PathBuf);

impl Tree {
    fn new() -> Self {
        for n in 0..128 {
            let root = std::env::temp_dir().join(format!("wang-workspace-check-{}-{n}", std::process::id()));
            match fs::create_dir(&root) {
                Ok(()) => {
                    let owned = Self(root);
                    for dir in DIRS { fs::create_dir(owned.0.join(dir)).unwrap(); }
                    for (file, data) in FILES { fs::write(owned.0.join(file), data.as_bytes()).unwrap(); }
                    return owned;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("cannot reserve owned workspace: {error}"),
            }
        }
        panic!("could not reserve an exclusive workspace");
    }

    fn inventory(&self) -> BTreeMap<String, Option<Vec<u8>>> {
        let mut entries = BTreeMap::new();
        for dir in std::iter::once("").chain(DIRS) {
            for entry in fs::read_dir(self.0.join(dir)).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                let rel = if dir.is_empty() { name } else { format!("{dir}/{name}") };
                let kind = entry.file_type().unwrap();
                assert!(kind.is_dir() || kind.is_file(), "unexpected owned entry kind");
                entries.insert(rel, if kind.is_dir() { None } else { Some(fs::read(entry.path()).unwrap()) });
            }
        }
        entries
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        for (file, _) in FILES { let _ = fs::remove_file(self.0.join(file)); }
        for dir in DIRS.into_iter().rev() { let _ = fs::remove_dir(self.0.join(dir)); }
        let _ = fs::remove_dir(&self.0);
    }
}

struct Editor<'a> {
    member: &'a Path,
    transcript: Vec<u8>,
    flushes: usize,
}

impl Write for Editor<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> { self.transcript.write(bytes) }

    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        match self.flushes {
            2 => fs::write(self.member, BAD.as_bytes()),
            3 => fs::write(self.member, GOOD.as_bytes()),
            _ => Ok(()),
        }
    }
}

#[test]
fn workspace_session_reports_current_same_name_members_and_recovers_after_edit() {
    let tree = Tree::new();
    let initial = tree.inventory();
    assert_eq!(initial.len(), FILES.len() + DIRS.len());
    let member = tree.0.join("nested/tool/main.wang");
    let mut editor = Editor { member: &member, transcript: Vec::new(), flushes: 0 };
    let input = Input { path: tree.0.clone(), profile: None, json: true };
    let stream = format!("{}{QUIT}{CHECK}", CHECK.repeat(4));
    let mut log = Vec::new();
    assert_eq!(serve(&input, crate::inspect::OwnershipMode::Relaxed, stream.as_bytes(), &mut editor, Some(&mut log)).unwrap(), 1);
    assert_eq!(editor.flushes, 4);
    let text = std::str::from_utf8(&editor.transcript).unwrap();
    let frames: Vec<serde_json::Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(frames.len(), 4);
    for frame in &frames {
        assert_eq!(frame["format"], FORMAT);
        assert_eq!(frame["diagnostics"], serde_json::json!([]));
        assert_eq!(frame["members"].as_array().unwrap().len(), 2);
        assert_eq!(frame["members"][0]["path"], ".");
        assert_eq!(frame["members"][1]["path"], "nested/tool");
        assert_eq!(frame["members"][0], frames[0]["members"][0]);
    }
    assert_eq!(frames[0]["ok"], true);
    assert_eq!(frames[0]["members"][0]["result"]["modules"], 1);
    assert_eq!(frames[0]["members"][1]["result"]["modules"], 1);
    assert_eq!(frames[1], frames[0]);
    assert_eq!(frames[3], frames[0]);
    assert_eq!(frames[2]["ok"], false);
    let broken = &frames[2]["members"][1];
    assert_eq!(broken["ok"], false);
    assert!(broken["result"].is_null());
    let rows = broken["diagnostics"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let lo = BAD.find("\"错\"").unwrap();
    let hi = lo + "\"错\"".len();
    assert_eq!(rows[0]["message"], "type mismatch");
    assert_eq!(rows[0]["location"], serde_json::json!({
        "file":"nested/tool/main.wang","start":lo,"end":hi,"line":1,
        "column":1+BAD[..lo].chars().count(),"end_line":1,"end_column":1+BAD[..hi].chars().count(),
    }));
    let stats = std::str::from_utf8(&log).unwrap().lines().collect::<Vec<_>>();
    assert_eq!(stats.len(), 4);
    assert!(stats[0].ends_with("semantic_hits=0 checks=2"), "{log:?}");
    assert!(stats[1].ends_with("semantic_hits=2 checks=0"), "{log:?}");
    assert!(stats[2].ends_with("semantic_hits=1 checks=1"), "{log:?}");
    assert_eq!(tree.inventory(), initial);
}
