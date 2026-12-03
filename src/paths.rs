use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};

/// Remove `.` and `..` components from an absolute path without touching
/// the filesystem. (A relative path's leading `..` would be lost.)
pub fn lexical_normalize(path: &Path) -> PathBuf {
    assert!(path.is_absolute(), "not an absolute path: {path:?}");
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Normalize an absolute path by resolving symlinks in its parent directory
/// but not in its final component, so that a file that no longer exists (it
/// was unlinked or renamed away) still gets a stable name.
pub fn normalize(path: &Path) -> PathBuf {
    assert!(path.is_absolute(), "not an absolute path: {path:?}");
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
            match std::fs::canonicalize(parent) {
                Ok(parent) => parent.join(name),
                Err(_) => lexical_normalize(path),
            }
        }
        _ => std::fs::canonicalize(path).unwrap_or_else(|_| lexical_normalize(path)),
    }
}

/// Finds the files that names in makefiles refer to, resolving symlinks in
/// their directories. A live run asks the filesystem, and remembers the
/// directories whose real paths differ from their spelling. A saved trace
/// keeps those, so that analyzing it again gives the same results without
/// the files.
pub struct Resolver {
    /// Whether to ask the filesystem.
    live: bool,
    /// Directories as spelled, and their real paths where those differ.
    known: BTreeMap<PathBuf, PathBuf>,
    /// Directories already looked up.
    cache: HashMap<PathBuf, PathBuf>,
}

impl Resolver {
    pub fn live() -> Resolver {
        Resolver {
            live: true,
            known: BTreeMap::new(),
            cache: HashMap::new(),
        }
    }

    /// Use only what a live run found.
    pub fn replay(known: BTreeMap<PathBuf, PathBuf>) -> Resolver {
        Resolver {
            live: false,
            known,
            cache: HashMap::new(),
        }
    }

    /// The directories whose real paths differ from their spelling.
    pub fn known(&self) -> &BTreeMap<PathBuf, PathBuf> {
        &self.known
    }

    /// Resolve `name` from a makefile against the make's directory, if
    /// that's known (absolute). The final component isn't resolved, like
    /// [`normalize`].
    pub fn resolve(&mut self, dir: &Path, name: &str) -> Option<PathBuf> {
        let path = dir.join(name);
        if !path.is_absolute() {
            return None;
        }
        Some(match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => self.dir(parent).join(name),
            // `/`, or ending in `..`.
            _ => self.dir(&path),
        })
    }

    fn dir(&mut self, dir: &Path) -> PathBuf {
        if let Some(real) = self.known.get(dir).or_else(|| self.cache.get(dir)) {
            return real.clone();
        }
        let lexical = lexical_normalize(dir);
        let real = match std::fs::canonicalize(dir) {
            Ok(real) if self.live => real,
            _ => lexical.clone(),
        };
        if real != lexical {
            self.known.insert(dir.to_owned(), real.clone());
        }
        self.cache.insert(dir.to_owned(), real.clone());
        real
    }
}

/// Show `path` relative to `root` when it is inside it.
pub fn display(path: &str, root: &Path) -> String {
    match Path::new(path).strip_prefix(root) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".into(),
        Ok(rel) => rel.display().to_string(),
        Err(_) => path.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical() {
        assert_eq!(
            lexical_normalize(Path::new("/a/./b/../c")),
            PathBuf::from("/a/c")
        );
    }

    #[test]
    #[should_panic(expected = "not an absolute path")]
    fn lexical_relative() {
        lexical_normalize(Path::new("a/../../b"));
    }

    #[test]
    fn resolve_needs_directory() {
        let mut resolver = Resolver::replay(BTreeMap::new());
        assert_eq!(
            resolver.resolve(Path::new("/a/b"), "../c"),
            Some(PathBuf::from("/a/c"))
        );
        assert_eq!(
            resolver.resolve(Path::new("/a"), "/x/./y"),
            Some(PathBuf::from("/x/y"))
        );
        assert_eq!(resolver.resolve(Path::new(""), "c"), None);
    }

    /// Replaying uses what the live run found, not the filesystem.
    #[test]
    fn replay_uses_recorded_directories() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        std::fs::create_dir(real.join("real")).unwrap();
        std::os::unix::fs::symlink("real", real.join("lnk")).unwrap();
        let mut live = Resolver::live();
        let expected = real.join("real/x");
        assert_eq!(live.resolve(&real, "lnk/x"), Some(expected.clone()));
        assert_eq!(live.resolve(&real, "plain"), Some(real.join("plain")));
        assert_eq!(live.known().len(), 1);

        let known = live.known().clone();
        std::fs::remove_file(real.join("lnk")).unwrap();
        let mut replay = Resolver::replay(known);
        assert_eq!(replay.resolve(&real, "lnk/x"), Some(expected));
    }

    #[test]
    fn display_relative() {
        let root = Path::new("/src/proj");
        assert_eq!(display("/src/proj/a/b", root), "a/b");
        assert_eq!(display("/src/proj", root), ".");
        assert_eq!(display("/elsewhere", root), "/elsewhere");
    }
}
