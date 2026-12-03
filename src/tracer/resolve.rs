//! Resolving the paths that system calls name, the way the kernel would.

use super::tracee::read_cstr;
use super::{Named, Tracer};
use crate::paths::{lexical_normalize, normalize};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

impl Tracer<'_> {
    /// Resolve a path argument the way the kernel would, relative to
    /// `dirfd`. Returns None for paths that are clearly outside the root.
    pub(super) fn path_arg(&mut self, pid: libc::pid_t, dirfd: i32, addr: u64) -> Option<Named> {
        let bytes = read_cstr(pid, addr)?;
        self.path_from(pid, dirfd, &bytes)
    }

    /// Like `path_arg`, for a path we already have.
    pub(super) fn path_from(
        &mut self,
        pid: libc::pid_t,
        dirfd: i32,
        bytes: &[u8],
    ) -> Option<Named> {
        if bytes.is_empty() {
            return None;
        }
        let path = Path::new(OsStr::from_bytes(bytes));
        let full = if path.is_absolute() {
            path.to_path_buf()
        } else {
            let base = if dirfd == libc::AT_FDCWD {
                fs::read_link(format!("/proc/{pid}/cwd"))
            } else {
                fs::read_link(format!("/proc/{pid}/fd/{dirfd}"))
            };
            // A directory fd that isn't a file (a pipe, say) reads as
            // something like `pipe:[123]`; the call will fail anyway.
            let base = base.ok().filter(|b| b.is_absolute())?;
            base.join(path)
        };
        // Most traced calls are for system files (the dynamic loader alone
        // looks up dozens). Skip those before touching the filesystem.
        let lexical = lexical_normalize(&full);
        if !self.prefixes.iter().any(|p| lexical.starts_with(p)) {
            return None;
        }
        Some(self.named(&full))
    }

    /// Resolve `full` (absolute, possibly with `..` and symlinks) up to its
    /// final component. `..` is resolved after the symlinks before it, as
    /// the kernel does.
    pub(super) fn named(&mut self, full: &Path) -> Named {
        match (full.parent(), full.file_name()) {
            (Some(parent), Some(name)) => match self.resolve_dir(parent) {
                Some((dir, links)) => Named {
                    path: dir.join(name),
                    links,
                },
                None => Named {
                    path: lexical_normalize(full),
                    links: Vec::new(),
                },
            },
            // `/`, or ending in `..`.
            _ => Named {
                path: normalize(full),
                links: Vec::new(),
            },
        }
    }

    /// The canonical form of a directory and the symlinks under the root
    /// on the way to it, cached.
    fn resolve_dir(&mut self, dir: &Path) -> Option<(PathBuf, Vec<PathBuf>)> {
        if let Some(hit) = self.dir_cache.get(dir) {
            return Some(hit.clone());
        }
        let canonical = fs::canonicalize(dir).ok()?;
        // Only look for symlinks when there must be some.
        let links = if canonical == lexical_normalize(dir) {
            Vec::new()
        } else {
            let mut links = Vec::new();
            let mut prefix = PathBuf::new();
            for component in dir.components() {
                prefix.push(component);
                if matches!(component, Component::Normal(_))
                    && is_symlink(&prefix)
                    && let (Some(parent), Some(name)) = (prefix.parent(), prefix.file_name())
                    && let Ok(parent) = fs::canonicalize(parent)
                    && parent.starts_with(self.root)
                {
                    links.push(parent.join(name));
                }
            }
            links
        };
        self.dir_cache
            .insert(dir.to_owned(), (canonical.clone(), links.clone()));
        Some((canonical, links))
    }

    /// Follow a chain of symlinks, even to a target that doesn't exist yet
    /// (which opening with `O_CREAT` would create).
    pub(super) fn target(&mut self, path: &Path) -> PathBuf {
        let mut path = path.to_owned();
        // The kernel's limit on symlinks in one lookup.
        for _ in 0..40 {
            let Ok(target) = fs::read_link(&path) else {
                break;
            };
            let full = path.parent().unwrap_or(Path::new("/")).join(target);
            path = self.named(&full).path;
        }
        path
    }

    /// Like `path_arg`, but a null or empty path means `dirfd` itself.
    pub(super) fn path_arg_or_fd(
        &mut self,
        pid: libc::pid_t,
        dirfd: i32,
        addr: u64,
    ) -> Option<Named> {
        match read_cstr(pid, addr) {
            Some(bytes) if !bytes.is_empty() => self.path_arg(pid, dirfd, addr),
            _ => fd_path(pid, dirfd.into())
                .filter(|p| p.is_absolute())
                .map(|path| Named {
                    path,
                    links: Vec::new(),
                }),
        }
    }
}

/// The first component of `path` that doesn't exist, if that's one of its
/// directories rather than the file itself.
pub(super) fn first_missing(path: &Path) -> Option<PathBuf> {
    let mut below = path;
    for ancestor in path.ancestors().skip(1) {
        if fs::symlink_metadata(ancestor).is_ok() {
            return (below != path).then(|| below.to_owned());
        }
        below = ancestor;
    }
    None
}

pub(super) fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// The path of the file that the tracee's descriptor `fd` refers to, unless
/// that file has been removed (the kernel then adds ` (deleted)` to it).
pub(super) fn fd_path(pid: libc::pid_t, fd: i64) -> Option<PathBuf> {
    let link = format!("/proc/{pid}/fd/{fd}");
    let path = fs::read_link(&link).ok()?;
    let removed = path.as_os_str().as_bytes().ends_with(b" (deleted)")
        && fs::metadata(&link).is_ok_and(|m| m.nlink() == 0);
    (!removed).then_some(path)
}
