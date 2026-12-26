//! Bundled release changelog lookup (`wang changelog`).
//!
//! The source of truth is the repository `CHANGELOG.md`, embedded at build
//! time so installed binaries are self-contained. Default output is readable
//! release notes; `--json` emits one `wang-changelog/1` document for agents.

use serde_json::{json, Value};

const SOURCE: &str = include_str!("../../../CHANGELOG.md");
const FORMAT: &str = "wang-changelog/1";

pub(crate) struct Options {
    pub version: Option<String>,
    pub all: bool,
    pub json: bool,
}

struct Section {
    title: String,
    items: Vec<String>,
}

struct Release {
    version: String,
    date: String,
    sections: Vec<Section>,
}

fn parse_releases(source: &str) -> Result<Vec<Release>, String> {
    let mut releases: Vec<Release> = Vec::new();
    for (number, raw) in source.lines().enumerate() {
        let line = raw.trim_end();
        if let Some(rest) = line.strip_prefix("## [") {
            let (head, tail) = rest
                .split_once(']')
                .ok_or_else(|| format!("CHANGELOG.md:{}: malformed release heading", number + 1))?;
            let mark = tail
                .strip_prefix(" - ")
                .ok_or_else(|| format!("CHANGELOG.md:{}: missing release date", number + 1))?;
            let version = head.trim();
            let date = mark.trim();
            if version.is_empty() || date.is_empty() {
                return Err(format!(
                    "CHANGELOG.md:{}: empty version or date",
                    number + 1
                ));
            }
            releases.push(Release {
                version: version.to_string(),
                date: date.to_string(),
                sections: Vec::new(),
            });
            continue;
        }
        let Some(release) = releases.last_mut() else {
            continue;
        };
        if let Some(title) = line.strip_prefix("### ") {
            release.sections.push(Section {
                title: title.trim().to_string(),
                items: Vec::new(),
            });
            continue;
        }
        if let Some(item) = line.strip_prefix("- ") {
            let Some(section) = release.sections.last_mut() else {
                return Err(format!(
                    "CHANGELOG.md:{}: bullet outside a section",
                    number + 1
                ));
            };
            section.items.push(item.trim().to_string());
            continue;
        }
        if line.starts_with("  ") && !line.trim().is_empty() {
            if let Some(section) = release.sections.last_mut() {
                if let Some(last) = section.items.last_mut() {
                    last.push('\n');
                    last.push_str(line.trim());
                }
            }
        }
    }
    if releases.is_empty() {
        return Err("CHANGELOG.md contains no released version heading".into());
    }
    Ok(releases)
}

fn to_json(release: &Release, current: &str) -> Value {
    json!({
        "version": release.version,
        "date": release.date,
        "current": release.version == current,
        "sections": release.sections.iter().map(|section| json!({
            "title": section.title,
            "items": section.items,
        })).collect::<Vec<_>>(),
    })
}

fn render_text(release: &Release, _current: &str) {
    println!("Wang {} ({})", release.version, release.date);
    for section in &release.sections {
        println!();
        println!("{}", section.title);
        for item in &section.items {
            println!("  - {}", item.replace('\n', " "));
        }
    }
    println!();
}

pub(crate) fn run(options: Options) -> Result<(), String> {
    let releases = parse_releases(SOURCE)?;
    let current = env!("CARGO_PKG_VERSION");
    if !releases.iter().any(|release| release.version == current) {
        return Err(format!(
            "CHANGELOG.md has no section for current version {current}"
        ));
    }
    let selected: Vec<&Release> = if let Some(requested) = options.version.as_deref() {
        let normalized = requested.strip_prefix('v').unwrap_or(requested);
        let release = releases
            .iter()
            .find(|release| release.version == normalized)
            .ok_or_else(|| format!("unknown changelog version `{requested}`"))?;
        vec![release]
    } else if options.all || options.json {
        releases.iter().collect()
    } else {
        releases
            .iter()
            .filter(|release| release.version == current)
            .collect()
    };
    if options.json {
        let releases: Vec<Value> = selected
            .iter()
            .map(|release| to_json(release, current))
            .collect();
        println!(
            "{}",
            json!({
                "format": FORMAT,
                "current_version": current,
                "source": "CHANGELOG.md",
                "releases": releases,
            })
        );
    } else {
        for (index, release) in selected.iter().enumerate() {
            if index > 0 {
                println!();
            }
            render_text(release, current);
        }
    }
    Ok(())
}
