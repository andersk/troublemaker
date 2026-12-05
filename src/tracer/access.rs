//! What each traced system call did to files, recorded as accesses.

use super::resolve::{fd_path, first_missing, is_symlink};
use super::syscalls::{Sys, arch, lookup};
use super::tracee::{SyscallInfo, read_cstr, read_labels, read_u64, syscall_info};
use super::{Env, Named, Pending, Tracer};
use crate::event::{Event, Exec, Labels, Op};
use crate::makedb::is_make_program;
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl Tracer<'_> {
    pub(super) fn on_seccomp(&mut self, pid: libc::pid_t) {
        if let Some(SyscallInfo::Seccomp { arch, nr, args }) = syscall_info(pid)
            && let Some(sys) = lookup(arch, nr)
        {
            let exec_path = match sys {
                Sys::Execve => self.path_arg(pid, libc::AT_FDCWD, args[0]),
                Sys::Execveat => self.path_arg_or_fd(pid, args[0] as i32, args[1]),
                _ => None,
            };
            let interpreter = exec_path.as_ref().and_then(|named| {
                let script = self.target(&named.path);
                let interpreter = read_interpreter(&script)?;
                self.path_from(pid, libc::AT_FDCWD, &interpreter)
            });
            let fdcwd = libc::AT_FDCWD;
            // Opening follows a final symlink; renaming replaces it.
            let existed = match sys {
                Sys::Open if open_writes(args[1]) => self.exists(pid, fdcwd, args[0], true),
                Sys::Creat => self.exists(pid, fdcwd, args[0], true),
                Sys::Openat if open_writes(args[2]) => {
                    self.exists(pid, args[0] as i32, args[1], true)
                }
                Sys::Openat2 if open_writes(read_u64(pid, args[2]).unwrap_or(0)) => {
                    self.exists(pid, args[0] as i32, args[1], true)
                }
                Sys::Rename => self.exists(pid, fdcwd, args[1], false),
                Sys::Renameat(_) => self.exists(pid, args[2] as i32, args[3], false),
                _ => None,
            };
            if let Some(proc) = self.procs.get_mut(&pid) {
                proc.pending = Some(Pending {
                    sys,
                    args,
                    exec_path,
                    interpreter,
                    existed,
                    pointer_size: arch::pointer_size(arch, nr),
                });
            }
        }
        self.resume(pid, 0);
    }

    pub(super) fn on_syscall_stop(&mut self, pid: libc::pid_t) {
        if let Some(SyscallInfo::Exit { rval, is_error }) = syscall_info(pid)
            && let Some(pending) = self.procs.get_mut(&pid).and_then(|p| p.pending.take())
        {
            if !is_error {
                self.complete(pid, pending, rval);
            } else if rval == -i64::from(libc::ENOENT) {
                self.not_found(pid, pending);
            } else if matches!(pending.sys, Sys::Execve | Sys::Execveat) {
                // The exec found the program, and failed for another reason
                // (such as ETXTBSY, while another target is still writing it).
                self.exec_labels(pid, &pending);
                if let Some(program) = pending.exec_path {
                    self.access(pid, program, Op::Read, true);
                }
                if let Some(interpreter) = pending.interpreter {
                    self.access(pid, interpreter, Op::Read, true);
                }
            } else if rval == -i64::from(libc::EEXIST) {
                let a = pending.args;
                let named = match pending.sys {
                    Sys::Mkdir => self.path_arg(pid, libc::AT_FDCWD, a[0]),
                    Sys::Mkdirat => self.path_arg(pid, a[0] as i32, a[1]),
                    _ => None,
                };
                // `mkdir -p` treats a symlink to a directory as one.
                if let Some(named) = named {
                    let op = if fs::metadata(&named.path).is_ok_and(|m| m.is_dir()) {
                        Op::MkdirExists
                    } else {
                        Op::Read
                    };
                    self.access(pid, named, op, false);
                }
            } else if rval == -i64::from(libc::ENOTDIR) || rval == -i64::from(libc::ENAMETOOLONG) {
                self.recipe_record(pid, &pending);
            }
        }
        self.resume(pid, 0);
    }

    /// Record a successful system call.
    fn complete(&mut self, pid: libc::pid_t, pending: Pending, rval: i64) {
        let a = pending.args;
        let fdcwd = libc::AT_FDCWD;
        let dirfd = |i: usize| a[i] as i32;
        let nofollow = |i: usize| a[i] & libc::AT_SYMLINK_NOFOLLOW as u64 != 0;
        match pending.sys {
            Sys::Open | Sys::Creat | Sys::Openat | Sys::Openat2 => {
                let (path_arg, writes) = match pending.sys {
                    Sys::Open => ((fdcwd, a[0]), open_writes(a[1])),
                    Sys::Creat => ((fdcwd, a[0]), true),
                    Sys::Openat => ((dirfd(0), a[1]), open_writes(a[2])),
                    _ => (
                        (dirfd(0), a[1]),
                        open_writes(read_u64(pid, a[2]).unwrap_or(0)),
                    ),
                };
                let op = match (writes, pending.existed) {
                    (false, _) => Op::Read,
                    (true, Some(false)) => Op::Create,
                    (true, _) => Op::Write,
                };
                let named = self.path_arg(pid, path_arg.0, path_arg.1);
                self.opened(pid, rval, op, named);
            }
            Sys::Read0 { follow } => self.examined(pid, fdcwd, a[0], follow),
            Sys::ReadAt { flags, follow } => {
                let empty_path_ok = flags.is_some_and(|i| a[i] & libc::AT_EMPTY_PATH as u64 != 0);
                let follow = follow && !flags.is_some_and(nofollow);
                // An empty path with AT_EMPTY_PATH refers to an fd we
                // already saw being opened.
                if !(empty_path_ok && read_cstr(pid, a[1]).is_some_and(|p| p.is_empty())) {
                    self.examined(pid, dirfd(0), a[1], follow);
                }
            }
            Sys::Execve | Sys::Execveat => {
                self.execed(pid, pending.exec_path);
                if let Some(interpreter) = pending.interpreter {
                    self.access(pid, interpreter, Op::Read, true);
                }
            }
            Sys::Unlink => self.access_at(pid, fdcwd, a[0], Op::Remove, false),
            Sys::Unlinkat => {
                if a[2] & libc::AT_REMOVEDIR as u64 == 0 {
                    self.access_at(pid, dirfd(0), a[1], Op::Remove, false);
                } else {
                    self.dir_cache.clear();
                    self.access_at(pid, dirfd(0), a[1], Op::Remove, false);
                }
            }
            Sys::Mkdir => self.made_dir(pid, fdcwd, a[0]),
            Sys::Mkdirat => self.made_dir(pid, dirfd(0), a[1]),
            Sys::Rmdir => {
                self.dir_cache.clear();
                self.access_at(pid, fdcwd, a[0], Op::Remove, false);
            }
            Sys::Rename => self.renamed(pid, (fdcwd, a[0]), (fdcwd, a[1]), 0, pending.existed),
            Sys::Renameat(has_flags) => self.renamed(
                pid,
                (dirfd(0), a[1]),
                (dirfd(2), a[3]),
                if has_flags { a[4] } else { 0 },
                pending.existed,
            ),
            Sys::Link => {
                self.access_at(pid, fdcwd, a[0], Op::Read, false);
                self.access_at(pid, fdcwd, a[1], Op::Create, false);
            }
            Sys::Linkat => {
                let follow = a[4] & libc::AT_SYMLINK_FOLLOW as u64 != 0;
                self.access_at(pid, dirfd(0), a[1], Op::Read, follow);
                self.access_at(pid, dirfd(2), a[3], Op::Create, false);
            }
            Sys::Symlink => {
                self.dir_cache.clear();
                self.access_at(pid, fdcwd, a[1], Op::Symlink, false);
            }
            Sys::Symlinkat => {
                self.dir_cache.clear();
                self.access_at(pid, dirfd(1), a[2], Op::Symlink, false);
            }
            // mknod fails if the name exists.
            Sys::Mknod => self.access_at(pid, fdcwd, a[0], Op::Create, false),
            Sys::Mknodat => self.access_at(pid, dirfd(0), a[1], Op::Create, false),
            Sys::Modify0 { follow } => self.access_at(pid, fdcwd, a[0], Op::Write, follow),
            Sys::ModifyAt { flags } => {
                if let Some(named) = self.path_arg_or_fd(pid, dirfd(0), a[1]) {
                    self.access(pid, named, Op::Write, !flags.is_some_and(nofollow));
                }
            }
            Sys::ModifyFd => {
                if let Some(named) = self.path_arg_or_fd(pid, a[0] as i32, 0) {
                    self.access(pid, named, Op::Write, true);
                }
            }
        }
    }

    /// Record a lookup of a file that didn't exist. If another target creates
    /// it, the two targets race, even though this one never got to read it.
    fn not_found(&mut self, pid: libc::pid_t, pending: Pending) {
        let a = pending.args;
        let fdcwd = libc::AT_FDCWD;
        let nofollow = |i: usize| a[i] & libc::AT_SYMLINK_NOFOLLOW as u64 != 0;
        let (named, follow) = match pending.sys {
            Sys::Open if !open_writes(a[1]) => (self.path_arg(pid, fdcwd, a[0]), true),
            Sys::Openat if !open_writes(a[2]) => (self.path_arg(pid, a[0] as i32, a[1]), true),
            Sys::Openat2 if !open_writes(read_u64(pid, a[2]).unwrap_or(0)) => {
                (self.path_arg(pid, a[0] as i32, a[1]), true)
            }
            Sys::Read0 { follow } => (self.path_arg(pid, fdcwd, a[0]), follow),
            Sys::ReadAt { flags, follow } => (
                self.path_arg(pid, a[0] as i32, a[1]),
                follow && !flags.is_some_and(nofollow),
            ),
            Sys::Execve | Sys::Execveat => {
                self.exec_labels(pid, &pending);
                match (pending.exec_path, pending.interpreter) {
                    // The script is there; its interpreter isn't.
                    (Some(script), Some(interpreter)) => {
                        self.access(pid, script, Op::Read, true);
                        (Some(interpreter), true)
                    }
                    (script, _) => (script, true),
                }
            }
            _ => {
                // Creating a file fails this way when its directory is
                // missing.
                let created = match pending.sys {
                    Sys::Open | Sys::Creat | Sys::Mkdir | Sys::Mknod => Some((fdcwd, a[0])),
                    Sys::Openat | Sys::Openat2 | Sys::Mkdirat | Sys::Mknodat => {
                        Some((a[0] as i32, a[1]))
                    }
                    Sys::Rename | Sys::Link | Sys::Symlink => Some((fdcwd, a[1])),
                    Sys::Renameat(_) | Sys::Linkat => Some((a[2] as i32, a[3])),
                    Sys::Symlinkat => Some((a[1] as i32, a[2])),
                    _ => None,
                };
                if let Some((dirfd, addr)) = created
                    && let Some(named) = self.path_arg(pid, dirfd, addr)
                {
                    self.missing_dir(pid, named);
                }
                return;
            }
        };
        if let Some(named) = named {
            self.access(pid, named, Op::Probe, follow);
        }
    }

    /// Give a process whose exec failed the labels of the program it was
    /// going to run, which would have had them in the environment it was
    /// given. Its failed lookups belong to that program.
    fn exec_labels(&mut self, pid: libc::pid_t, pending: &Pending) {
        let a = pending.args;
        let envp = if matches!(pending.sys, Sys::Execve) {
            a[2]
        } else {
            a[3]
        };
        let labels = read_labels(pid, envp, pending.pointer_size);
        if let Some(proc) = self.procs.get(&pid)
            && !labels.is_empty()
        {
            let labels = self.interner.labels(labels);
            self.events.push(Event::Labels {
                pid: proc.id,
                labels,
            });
        }
    }

    /// Record the lookups of a path whose directory doesn't exist.
    fn missing_dir(&mut self, pid: libc::pid_t, named: Named) {
        for link in named.links {
            self.record(pid, link, Op::Read);
        }
        if let Some(missing) = first_missing(&named.path) {
            self.record(pid, missing, Op::ProbeDir);
        }
    }

    /// Record a stat-like look at a path. Finding a directory there is how
    /// recipes check whether to create it (`test -d obj || mkdir obj`).
    fn examined(&mut self, pid: libc::pid_t, dirfd: i32, addr: u64, follow: bool) {
        let Some(named) = self.path_arg(pid, dirfd, addr) else {
            return;
        };
        let path = if follow {
            self.target(&named.path)
        } else {
            named.path.clone()
        };
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            return self.access(pid, named, Op::Read, follow);
        }
        for link in named.links {
            self.record(pid, link, Op::Read);
        }
        if follow && path != named.path {
            self.record(pid, named.path, Op::Read);
        }
        self.record(pid, path, Op::DirExists);
    }

    /// Record a directory that mkdir created.
    fn made_dir(&mut self, pid: libc::pid_t, dirfd: i32, addr: u64) {
        if let Some(named) = self.path_arg(pid, dirfd, addr) {
            let path = named.path.clone();
            self.access(pid, named, Op::Mkdir, false);
            if path.starts_with(self.root) {
                self.made_dirs.insert(path);
            }
        }
    }

    /// Record an access to a file under the root. Directories are skipped,
    /// but a symlink to a directory is a file of its own.
    fn record(&mut self, pid: libc::pid_t, path: PathBuf, op: Op) {
        let Some(id) = self.procs.get(&pid).map(|p| p.id) else {
            return;
        };
        if !path.starts_with(self.root) {
            return;
        }
        if matches!(op, Op::Read | Op::Write | Op::Create)
            && fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
        {
            return;
        }
        if op == Op::Remove {
            // Anything cached under a removed name (a symlink to a
            // directory, say) is stale.
            self.dir_cache.retain(|dir, _| !dir.starts_with(&path));
            self.made_dirs.retain(|dir| !dir.starts_with(&path));
        }
        // Using a path looks up its directories. That matters for the ones
        // created during the build.
        if !self.made_dirs.is_empty() {
            for dir in path.ancestors().skip(1) {
                if !dir.starts_with(self.root) {
                    break;
                }
                if self.made_dirs.contains(dir) && self.dir_lookups.insert((id, dir.to_owned())) {
                    let dir = self.interner.path(&dir.to_string_lossy());
                    self.events.push(Event::Access {
                        pid: id,
                        op: Op::Read,
                        path: dir,
                    });
                }
            }
        }
        let path = self.interner.path(&path.to_string_lossy());
        self.events.push(Event::Access { pid: id, op, path });
    }

    /// Record an access through a named path: reads of the symlinks used to
    /// find it, and the access itself. If `follow`, a final symlink is read
    /// and the access applies to its target.
    fn access(&mut self, pid: libc::pid_t, named: Named, op: Op, follow: bool) {
        for link in named.links {
            self.record(pid, link, Op::Read);
        }
        // A lookup can fail because a directory (or symlink) on the way
        // doesn't exist yet. Whoever creates that is who it raced with.
        if op == Op::Probe
            && let Some(missing) = first_missing(&named.path)
        {
            self.record(pid, missing, Op::ProbeDir);
        }
        if follow && is_symlink(&named.path) {
            let target = self.target(&named.path);
            self.record(pid, named.path, Op::Read);
            self.record(pid, target, op);
        } else {
            self.record(pid, named.path, op);
        }
    }

    fn access_at(&mut self, pid: libc::pid_t, dirfd: i32, addr: u64, op: Op, follow: bool) {
        if let Some(named) = self.path_arg(pid, dirfd, addr) {
            self.access(pid, named, op, follow);
        }
    }

    /// Whether the file named by a path argument exists, if it's under the root.
    fn exists(&mut self, pid: libc::pid_t, dirfd: i32, addr: u64, follow: bool) -> Option<bool> {
        let named = self.path_arg(pid, dirfd, addr)?;
        let path = if follow {
            self.target(&named.path)
        } else {
            named.path
        };
        path.starts_with(self.root)
            .then(|| fs::symlink_metadata(&path).is_ok())
    }

    /// Record a successful open. The kernel says which file the fd refers
    /// to; `named` adds the symlinks that led there.
    fn opened(&mut self, pid: libc::pid_t, fd: i64, op: Op, named: Option<Named>) {
        if let Some(named) = named {
            for link in named.links {
                self.record(pid, link, Op::Read);
            }
            if is_symlink(&named.path) {
                self.record(pid, named.path, Op::Read);
            }
        }
        let path = fd_path(pid, fd);
        if let Some(path) = &path
            && *path == self.snippet
            && let Some(proc) = self.procs.get(&pid)
        {
            // Only make reads the snippet, whatever its program is called.
            let id = proc.id;
            self.events.push(Event::Make { pid: id });
            self.save_env(pid, id);
        }
        if let Some(path) = path
            && path.starts_with(self.root)
            && !fs::metadata(format!("/proc/{pid}/fd/{fd}")).is_ok_and(|m| m.is_dir())
        {
            self.record(pid, path, op);
        }
    }

    fn renamed(
        &mut self,
        pid: libc::pid_t,
        from: (i32, u64),
        to: (i32, u64),
        flags: u64,
        existed: Option<bool>,
    ) {
        let (Some(from), Some(to)) = (
            self.path_arg(pid, from.0, from.1),
            self.path_arg(pid, to.0, to.1),
        ) else {
            return;
        };
        if fs::symlink_metadata(&to.path).is_ok_and(|m| m.is_dir()) {
            self.dir_cache.clear();
            return;
        }
        // Anything cached under the name renamed over (a symlink to a
        // directory, say) is stale, and under the other name if they were
        // exchanged.
        let exchanged = flags & u64::from(libc::RENAME_EXCHANGE) != 0;
        self.dir_cache.retain(|dir, _| {
            !dir.starts_with(&to.path) && !(exchanged && dir.starts_with(&from.path))
        });
        self.access(
            pid,
            from,
            if exchanged { Op::Write } else { Op::Remove },
            false,
        );
        let op = if existed == Some(false) {
            Op::Create
        } else {
            Op::Write
        };
        self.access(pid, to, op, false);
    }

    fn execed(&mut self, pid: libc::pid_t, exec_path: Option<Named>) {
        let Some(id) = self.procs.get(&pid).map(|p| p.id) else {
            return;
        };
        let path = match &exec_path {
            Some(named) => Some(self.target(&named.path)),
            None => fs::read_link(format!("/proc/{pid}/exe")).ok(),
        };
        // Each argument is followed by a NUL; an argument may be empty.
        let argv = fs::read(format!("/proc/{pid}/cmdline"))
            .unwrap_or_default()
            .split_inclusive(|&b| b == 0)
            .map(|a| String::from_utf8_lossy(a.strip_suffix(b"\0").unwrap_or(a)).into_owned())
            .collect();
        let cwd = fs::read_link(format!("/proc/{pid}/cwd")).unwrap_or_default();
        let (labels, _) = read_environ(pid, false);
        let path = path
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        // A make that doesn't read the snippet (its environment was
        // cleared) can still be asked for its rules.
        if is_make_program(&path) {
            self.save_env(pid, id);
        }
        self.events.push(Event::Exec(Box::new(Exec {
            pid: id,
            path,
            argv,
            cwd: cwd.to_string_lossy().into_owned(),
            labels: self.interner.labels(labels),
        })));
        // Reading the program is part of what the new image does: make
        // runs simple commands without a shell, so this process only now
        // has the recipe's labels.
        if let Some(named) = exec_path {
            self.access(pid, named, Op::Read, true);
        }
    }

    /// Save the environment of the make `pid`, whose id is `id`.
    fn save_env(&mut self, pid: libc::pid_t, id: u64) {
        let (_, env) = read_environ(pid, true);
        let env = match self.envs.get(&env) {
            Some(env) => env.clone(),
            None => {
                let env = Arc::new(env);
                self.envs.insert(env.clone());
                env
            }
        };
        self.make_envs.insert(id, env);
    }
}

/// The `TROUBLEMAKER_*` variables in the environment of `pid`, and (if
/// `full`) the others.
fn read_environ(pid: libc::pid_t, full: bool) -> (Labels, Env) {
    let mut labels = Labels::new();
    let mut env = Env::new();
    let environ = fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
    for entry in environ.split(|&b| b == 0).filter(|e| !e.is_empty()) {
        let (key, value) = match entry.iter().position(|&b| b == b'=') {
            Some(i) => (&entry[..i], &entry[i + 1..]),
            None => (entry, &[][..]),
        };
        if key.starts_with(b"TROUBLEMAKER_") {
            labels.insert(
                String::from_utf8_lossy(key).into_owned(),
                String::from_utf8_lossy(value).into_owned(),
            );
        } else if full {
            env.push((
                OsString::from_vec(key.to_vec()),
                OsString::from_vec(value.to_vec()),
            ));
        }
    }
    (labels, env)
}

/// The interpreter named on the `#!` line of a script, if it is one.
fn read_interpreter(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let mut head = [0u8; 256];
    // Opening a FIFO would wait for a writer, which may be stopped.
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let n = file.read(&mut head).ok()?;
    let line = head[..n].strip_prefix(b"#!")?;
    let line = &line[..line.iter().position(|&b| b == b'\n')?];
    let line = line.trim_ascii_start();
    let end = line
        .iter()
        .position(|&b| b == b' ' || b == b'\t')
        .unwrap_or(line.len());
    Some(line[..end].to_vec())
}

fn open_writes(flags: u64) -> bool {
    let flags = flags as libc::c_int;
    flags & libc::O_ACCMODE != libc::O_RDONLY || flags & (libc::O_CREAT | libc::O_TRUNC) != 0
}
