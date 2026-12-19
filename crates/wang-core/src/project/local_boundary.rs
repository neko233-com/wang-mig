//! Admission for the opt-in editor workspace, not a general filesystem sandbox.
//! The caller owns a local tree and must not redirect it during a read.
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

const OUTSIDE: &str = "workspace session input is not an ordinary path in the selected local workspace";

#[derive(Clone, Debug)]
pub struct LocalWorkspaceRoot(PathBuf);

impl LocalWorkspaceRoot {
    /// Require an explicit local directory; do not discover up through parents.
    pub fn open(path: &Path) -> Result<Self, String> {
        let absolute = if path.is_absolute() {
            path.to_owned()
        } else {
            std::env::current_dir().map_err(|_| OUTSIDE.to_owned())?.join(path)
        };
        if !absolute.is_absolute() {
            return Err(OUTSIDE.into());
        }
        // Canonicalize first so platform root aliases (for example macOS
        // /var -> /private/var) are resolved before the ordinary-path walk.
        let absolute = absolute.canonicalize().map_err(|_| OUTSIDE.to_owned())?;
        let mut plain = PathBuf::new();
        let mut names = 0;
        for component in absolute.components() {
            match component {
                #[cfg(windows)]
                Component::Prefix(prefix) => {
                    use std::path::Prefix;
                    if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
                        return Err(OUTSIDE.into());
                    }
                    plain.push(prefix.as_os_str());
                }
                #[cfg(not(windows))]
                Component::Prefix(_) => return Err(OUTSIDE.into()),
                Component::RootDir => plain.push(component.as_os_str()),
                Component::CurDir => {}
                Component::ParentDir => return Err(OUTSIDE.into()),
                Component::Normal(name) => {
                    ordinary_name(name)?;
                    plain.push(name);
                    if !ordinary_metadata(&plain)?.is_some_and(|entry| entry.is_dir()) {
                        return Err(OUTSIDE.into());
                    }
                    names += 1;
                }
            }
        }
        if names == 0 || !plain.is_absolute() {
            return Err(OUTSIDE.into());
        }
        Ok(Self(plain))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Open one explicitly selected package inside the admitted local root.
    /// This does not scan or search the surrounding workspace.
    pub fn discover_explicit_package(&self) -> Result<crate::manifest::Project, String> {
        let manifest = self.admit_file(&self.0.join("wang.toml"))?;
        if !ordinary_metadata(&manifest)?.is_some_and(|entry| entry.is_file()) {
            return Err(OUTSIDE.into());
        }
        crate::manifest::Project::discover(&self.0)
    }

    /// Admit one literal child of this root without creating it or following
    /// redirects. The caller still owns the decision to create it exclusively.
    pub fn admit_direct_child(&self, leaf: &Path) -> Result<PathBuf, String> {
        match leaf.components().next() {
            Some(Component::Normal(name)) if leaf.as_os_str() == name => {
                self.admit(&self.0.join(name))
            }
            _ => Err(OUTSIDE.into()),
        }
    }

    /// Check each prefix before accessing the next one. Allows absence (for
    /// optional lock files and missing-source diagnostics), never redirection.
    pub(crate) fn admit(&self, path: &Path) -> Result<PathBuf, String> {
        let request = path.strip_prefix(&self.0).map_err(|_| OUTSIDE.to_owned())?;
        let mut admitted = self.0.clone();
        for component in request.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir if admitted != self.0 => {
                    if !ordinary_metadata(&admitted)?.is_some_and(|entry| entry.is_dir()) {
                        return Err(OUTSIDE.into());
                    }
                    admitted.pop();
                }
                Component::Normal(name) => {
                    ordinary_name(name)?;
                    admitted.push(name);
                    ordinary_metadata(&admitted)?;
                }
                _ => return Err(OUTSIDE.into()),
            }
        }
        Ok(admitted)
    }

    pub(crate) fn admit_file(&self, path: &Path) -> Result<PathBuf, String> {
        let admitted = self.admit(path)?;
        if ordinary_metadata(&admitted)?.is_some_and(|entry| !entry.is_file()) {
            return Err(OUTSIDE.into());
        }
        Ok(admitted)
    }

    pub(crate) fn admit_dir(&self, path: &Path) -> Result<PathBuf, String> {
        let admitted = self.admit(path)?;
        if !ordinary_metadata(&admitted)?.is_some_and(|entry| entry.is_dir()) {
            return Err(OUTSIDE.into());
        }
        Ok(admitted)
    }
}

fn ordinary_name(name: &std::ffi::OsStr) -> Result<(), String> {
    let name = name.to_str().ok_or_else(|| OUTSIDE.to_owned())?;
    if name.is_empty() || name.contains([':', '\\', '/'])
        || name.ends_with(['.', ' ']) || name.chars().any(char::is_control)
    {
        return Err(OUTSIDE.into());
    }
    #[cfg(windows)]
    {
        let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
            || stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")).is_some_and(|end| {
                matches!(end, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
            })
        {
            return Err(OUTSIDE.into());
        }
    }
    Ok(())
}

pub(super) fn ordinary_metadata(path: &Path) -> Result<Option<Metadata>, String> {
    let value = match fs::symlink_metadata(path) {
        Ok(value) => value,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(OUTSIDE.into()),
    };
    if value.file_type().is_symlink() {
        return Err(OUTSIDE.into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if value.file_attributes() & 0x400 != 0 {
            return Err(OUTSIDE.into());
        }
    }
    Ok(Some(value))
}
