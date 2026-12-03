//! Runs a command under ptrace and records the files its processes touch.
//!
//! A seccomp filter makes the tracee stop only for the file-related system
//! calls listed in [`syscalls`]; every other system call runs at full
//! speed. At each stop we record the arguments, let the call run to
//! completion, and then record what it did if it succeeded.
//!
//! No privileges are needed: the child installs the filter itself after
//! setting `no_new_privs`, and waits for us to attach (`PTRACE_SEIZE`, which
//! unlike `PTRACE_TRACEME` lets stop signals work) before running the
//! command.

mod access;
mod record;
mod resolve;
mod syscalls;
mod tracee;

use crate::event::{Event, Interner};
use crate::paths::lexical_normalize;
use crate::signals;
use anyhow::{Context, Result, bail};
use std::collections::{HashMap, HashSet};
use std::ffi::{CString, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use syscalls::{Sys, build_filter};
use tracee::event_msg;

/// How long after the command exits to say which processes we're still
/// waiting for.
const STRAGGLER_TIME: Duration = Duration::from_secs(2);

/// How many tracee events to handle, while more keep coming, between checks
/// for a signal that asks us to stop.
const POLL_EVERY: u32 = 64;

/// A process's environment.
pub type Env = Vec<(OsString, OsString)>;

pub struct TraceOutput {
    pub events: Vec<Event>,
    /// The environment of each make (minus `TROUBLEMAKER_*`), for querying
    /// it for its rules, by process id.
    pub envs: HashMap<u64, Arc<Env>>,
    /// Raw wait status of the command.
    pub status: i32,
    /// Why the command couldn't be executed, if it couldn't.
    pub exec_error: Option<io::Error>,
}

struct Pending {
    sys: Sys,
    args: [u64; 6],
    /// For execve, the program path, resolved before the old image is gone.
    exec_path: Option<Named>,
    /// For execve of a `#!` script, its interpreter.
    interpreter: Option<Named>,
    /// For a call that writes a file by name, whether that file existed
    /// beforehand (None if it's outside the root).
    existed: Option<bool>,
    /// The size of a pointer in the tracee's ABI.
    pointer_size: usize,
}

struct Proc {
    id: u64,
    pending: Option<Pending>,
}

impl Proc {
    fn new(id: u64) -> Proc {
        Proc { id, pending: None }
    }
}

/// A path argument resolved the way the kernel would, up to its final
/// component.
#[derive(Clone)]
struct Named {
    /// The canonical parent directory joined with the final component as
    /// given, which may be a symlink.
    path: PathBuf,
    /// Symlinks under the root that resolving the parent went through.
    links: Vec<PathBuf>,
}

struct Tracer<'a> {
    root: &'a Path,
    /// The real path of our makefile snippet.
    snippet: PathBuf,
    /// The snippet's path as makes know it, with `/` after it: the prefix
    /// of the recipe records they send (see `crate::snippet`).
    records: Vec<u8>,
    /// The records already seen, from each make. Make 4.4 sends one again
    /// for each `$(shell)` in the recipe.
    seen_records: HashSet<(u64, Box<[u8]>)>,
    events: Vec<Event>,
    /// The environment of each make, by process id.
    make_envs: HashMap<u64, Arc<Env>>,
    /// One copy of each environment in `make_envs`. Makes often share one.
    envs: HashSet<Arc<Env>>,
    procs: HashMap<libc::pid_t, Proc>,
    next_id: u64,
    /// Spellings of the root, for cheaply rejecting paths outside it.
    prefixes: Vec<PathBuf>,
    /// Canonical forms of directories and the symlinks under the root that
    /// lead to them, cleared when symlinks or directories change.
    dir_cache: HashMap<PathBuf, (PathBuf, Vec<PathBuf>)>,
    interner: Interner,
    /// Directories that mkdir created during the build. Paths under them
    /// count as lookups of them.
    made_dirs: HashSet<PathBuf>,
    /// The (process, directory) lookups already recorded.
    dir_lookups: HashSet<(u64, PathBuf)>,
}

fn cstrings<'a>(items: impl Iterator<Item = &'a [u8]>) -> Result<Vec<CString>> {
    items
        .map(|b| CString::new(b).context("argument or environment contains a NUL byte"))
        .collect()
}

fn null_terminated(strings: &[CString]) -> Vec<*const libc::c_char> {
    strings
        .iter()
        .map(|s| s.as_ptr())
        .chain([ptr::null()])
        .collect()
}

/// Run `command` with environment `env` and trace it. `snippet` is the
/// makefile snippet that `env` gives every make. Accesses outside
/// `root` (which must be canonical) are not recorded. `aliases` are other
/// absolute spellings of the root, such as one through a symlink.
pub fn run(
    command: &[OsString],
    env: &[(OsString, OsString)],
    root: &Path,
    aliases: &[PathBuf],
    snippet: &Path,
    signals: &mut signals::Guard,
) -> Result<TraceOutput> {
    let filter = build_filter();
    let prog = libc::sock_fprog {
        len: u16::try_from(filter.len()).expect("the seccomp filter is short"),
        filter: filter.as_ptr().cast_mut(),
    };
    let argv = cstrings(command.iter().map(|a| a.as_bytes()))?;
    let env_bytes: Vec<Vec<u8>> = env
        .iter()
        .map(|(k, v)| [k.as_bytes(), b"=", v.as_bytes()].concat())
        .collect();
    let envp = cstrings(env_bytes.iter().map(Vec::as_slice))?;
    let argv_ptrs = null_terminated(&argv);
    let envp_ptrs = null_terminated(&envp);
    let child_signals = signals.child();
    // The child waits for end-of-file on this pipe, which tells it that
    // we've attached.
    let mut sync = [0; 2];
    // If the child can't exec the command, it writes errno to this pipe.
    let mut failed = [0; 2];
    if unsafe { libc::pipe2(sync.as_mut_ptr(), libc::O_CLOEXEC) } == -1
        || unsafe { libc::pipe2(failed.as_mut_ptr(), libc::O_CLOEXEC) } == -1
    {
        return Err(io::Error::last_os_error()).context("pipe");
    }

    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error()).context("fork");
    }
    if pid == 0 {
        unsafe {
            exec_child(
                &prog,
                argv_ptrs.as_ptr(),
                envp_ptrs.as_ptr(),
                sync,
                failed[1],
                &child_signals,
            )
        }
    }
    unsafe {
        libc::close(sync[0]);
        libc::close(failed[1]);
    }

    signals.command_started();
    let options = libc::PTRACE_O_TRACESYSGOOD
        | libc::PTRACE_O_TRACEFORK
        | libc::PTRACE_O_TRACEVFORK
        | libc::PTRACE_O_TRACECLONE
        | libc::PTRACE_O_TRACEEXEC
        | libc::PTRACE_O_TRACESECCOMP
        | libc::PTRACE_O_EXITKILL;
    let seized = unsafe {
        libc::ptrace(
            libc::PTRACE_SEIZE,
            pid,
            ptr::null_mut::<libc::c_void>(),
            options as usize as *mut libc::c_void,
        )
    };
    if seized == -1 {
        let err = io::Error::last_os_error();
        unsafe {
            libc::kill(pid, libc::SIGKILL);
            libc::waitpid(pid, ptr::null_mut(), 0);
        }
        return Err(err).context("ptrace(PTRACE_SEIZE)");
    }
    // Let the child go on.
    unsafe { libc::close(sync[1]) };

    let mut tracer = Tracer {
        root,
        snippet: fs::canonicalize(snippet).unwrap_or_else(|_| snippet.to_owned()),
        records: [snippet.as_os_str().as_bytes(), b"/"].concat(),
        seen_records: HashSet::new(),
        events: vec![Event::Spawn { pid: 1, parent: 0 }],
        make_envs: HashMap::new(),
        envs: HashSet::new(),
        procs: HashMap::from([(pid, Proc::new(1))]),
        next_id: 2,
        prefixes: std::iter::once(root.to_owned())
            .chain(aliases.iter().map(|a| lexical_normalize(a)))
            .collect(),
        dir_cache: HashMap::new(),
        interner: Interner::default(),
        made_dirs: HashSet::new(),
        dir_lookups: HashSet::new(),
    };
    let status = tracer.event_loop(pid, signals);
    // The child has exited (or exec'd, closing its end), so this doesn't
    // wait.
    let mut errno = [0u8; 4];
    let n = unsafe { libc::read(failed[0], errno.as_mut_ptr().cast(), errno.len()) };
    unsafe { libc::close(failed[0]) };
    let status = status?;
    tracer.events.push(Event::Exit { status });
    Ok(TraceOutput {
        events: tracer.events,
        envs: tracer.make_envs,
        status,
        exec_error: (n == 4).then(|| io::Error::from_raw_os_error(i32::from_ne_bytes(errno))),
    })
}

/// In the forked child: install the filter, wait for the tracer to attach,
/// and exec the command. Only async-signal-safe calls are allowed here.
unsafe fn exec_child(
    prog: &libc::sock_fprog,
    argv: *const *const libc::c_char,
    envp: *const *const libc::c_char,
    sync: [libc::c_int; 2],
    failed: libc::c_int,
    signals: &signals::ChildSignals,
) -> ! {
    fn die(msg: &[u8]) -> ! {
        unsafe {
            libc::write(2, msg.as_ptr().cast(), msg.len());
            libc::_exit(127)
        }
    }
    unsafe {
        if libc::prctl(
            libc::PR_SET_NO_NEW_PRIVS,
            1 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
        ) == -1
        {
            die(b"troublemaker: prctl(PR_SET_NO_NEW_PRIVS) failed\n");
        }
        if libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::c_ulong::from(libc::SECCOMP_MODE_FILTER),
            std::ptr::from_ref::<libc::sock_fprog>(prog) as libc::c_ulong,
        ) == -1
        {
            die(b"troublemaker: installing the seccomp filter failed\n");
        }
        // The Rust runtime ignores SIGPIPE, and the command would inherit
        // that. Restore the default, as std::process::Command does. (If
        // whoever ran us ignored it, that's lost before main runs, with
        // std::process::Command too.)
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        // Until the tracer attaches, the filter would fail the traced
        // system calls; read and close aren't among them.
        libc::close(sync[1]);
        let mut byte = 0u8;
        while libc::read(sync[0], (&raw mut byte).cast(), 1) == -1
            && *libc::__errno_location() == libc::EINTR
        {}
        // Our signal mask and dispositions are for the tracer.
        signals.restore();
        libc::execvpe(*argv, argv, envp);
        let errno = (*libc::__errno_location()).to_ne_bytes();
        libc::write(failed, errno.as_ptr().cast(), errno.len());
        libc::_exit(127)
    }
}

impl Tracer<'_> {
    fn event_loop(&mut self, root_pid: libc::pid_t, signals: &mut signals::Guard) -> Result<i32> {
        let mut root_status = None;
        // When to say which processes we're still waiting for.
        let mut stragglers_at: Option<Instant> = None;
        let mut since_poll = 0;
        loop {
            if let Some(message) = FAILURE.lock().unwrap().take() {
                bail!("{message}");
            }
            let mut status = 0;
            let pid = unsafe { libc::waitpid(-1, &raw mut status, libc::__WALL | libc::WNOHANG) };
            if pid < 0 {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    Some(libc::ECHILD) => break,
                    _ => return Err(err).context("waitpid"),
                }
            }
            if pid == 0 {
                // Once everything we traced has exited, stop, even if we
                // have other children (inherited from whoever exec'd us).
                // But a tracee killed while it forked leaves a child that's
                // traced without our knowing, until its first stop: take it
                // on now, so that signals reach it, and wait for it.
                if root_status.is_some() && self.procs.is_empty() {
                    for tid in tracees() {
                        self.register_orphan(tid);
                    }
                    if self.procs.is_empty() {
                        break;
                    }
                }
                // Nothing to do until the kernel sends SIGCHLD.
                let timeout = stragglers_at.map(|at| at.saturating_duration_since(Instant::now()));
                match signals.wait(timeout) {
                    signals::Wakeup::Child => {}
                    signals::Wakeup::Signal { sig, count } => self.forward(sig, count),
                    signals::Wakeup::Timeout => {
                        stragglers_at = None;
                        self.report_stragglers();
                    }
                }
                continue;
            }
            // Don't let a busy build keep us from noticing a signal.
            since_poll += 1;
            if since_poll == POLL_EVERY {
                since_poll = 0;
                if let Some((sig, count)) = signals.poll() {
                    self.forward(sig, count);
                }
            }
            if libc::WIFEXITED(status) || libc::WIFSIGNALED(status) {
                self.procs.remove(&pid);
                if pid == root_pid {
                    root_status = Some(status);
                    signals.command_exited();
                    if !self.procs.is_empty() {
                        // Say what we're waiting for if it takes a while.
                        stragglers_at = Some(Instant::now() + STRAGGLER_TIME);
                    }
                }
                continue;
            }
            if !libc::WIFSTOPPED(status) {
                continue;
            }
            let sig = libc::WSTOPSIG(status);
            let event = (status >> 16) & 0xffff;

            if !self.procs.contains_key(&pid) {
                // The first stop of a tracee whose parent's fork event
                // hasn't arrived, and might never (if the parent is killed
                // first). Don't wait for it.
                self.register_orphan(pid);
            }

            if sig == libc::SIGTRAP | 0x80 {
                self.on_syscall_stop(pid);
            } else if event == libc::PTRACE_EVENT_STOP {
                if matches!(
                    sig,
                    libc::SIGSTOP | libc::SIGTSTP | libc::SIGTTIN | libc::SIGTTOU
                ) {
                    // A group-stop: stay stopped until SIGCONT, but let us
                    // know when that comes.
                    unsafe {
                        libc::ptrace(
                            libc::PTRACE_LISTEN,
                            pid,
                            ptr::null_mut::<libc::c_void>(),
                            ptr::null_mut::<libc::c_void>(),
                        )
                    };
                } else {
                    // A new tracee's first stop, or the end of a group-stop.
                    self.resume(pid, 0);
                }
            } else if sig == libc::SIGTRAP && event != 0 {
                self.on_event(pid, event);
            } else {
                // A signal for the tracee: deliver it.
                self.resume(pid, sig);
            }
        }
        root_status.context("lost track of the command's exit status")
    }

    /// Pass a signal on to the build, the way a signal to its process group
    /// would reach it, or kill the build if this isn't the first of its kind.
    fn forward(&self, sig: libc::c_int, count: u32) {
        let sig = if count > 1 { libc::SIGKILL } else { sig };
        // Once for each process, not for each of its threads.
        let mut processes = HashSet::new();
        for &tid in self.procs.keys() {
            let pid = status_field(tid, "Tgid:").unwrap_or(tid);
            if processes.insert(pid) {
                unsafe { libc::kill(pid, sig) };
            }
        }
    }

    /// The command has exited, but processes it started are still running.
    fn report_stragglers(&self) {
        let mut pids: Vec<libc::pid_t> = self.procs.keys().copied().collect();
        if pids.is_empty() {
            return;
        }
        pids.sort_unstable();
        let described: Vec<String> = pids
            .iter()
            .take(5)
            .map(|pid| {
                let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
                format!("{pid} ({})", comm.trim())
            })
            .collect();
        let more = match pids.len() {
            n if n > 5 => format!(" and {} more", n - 5),
            _ => String::new(),
        };
        stderrln!(
            "troublemaker: the command has exited; waiting for processes it left running \
             (Ctrl-C stops them): {}{more}",
            described.join(", ")
        );
    }

    /// Continue a stopped tracee: to the end of its system call if we are
    /// waiting for one to complete, or until the next seccomp stop otherwise.
    fn resume(&self, pid: libc::pid_t, sig: libc::c_int) {
        let request = match self.procs.get(&pid) {
            Some(Proc {
                pending: Some(_), ..
            }) => libc::PTRACE_SYSCALL,
            _ => libc::PTRACE_CONT,
        };
        // Fails only if the tracee was killed meanwhile; waitpid will tell us.
        unsafe {
            libc::ptrace(
                request,
                pid,
                ptr::null_mut::<libc::c_void>(),
                sig as usize as *mut libc::c_void,
            )
        };
    }

    fn on_event(&mut self, pid: libc::pid_t, event: libc::c_int) {
        match event {
            libc::PTRACE_EVENT_FORK | libc::PTRACE_EVENT_VFORK | libc::PTRACE_EVENT_CLONE => {
                // The child may already be registered, if its first stop
                // came first.
                if let Some(child) = event_msg(pid)
                    && let child = child as libc::pid_t
                    && !self.procs.contains_key(&child)
                {
                    let id = self.next_id;
                    self.next_id += 1;
                    let parent = self.procs[&pid].id;
                    self.events.push(Event::Spawn { pid: id, parent });
                    self.procs.insert(child, Proc::new(id));
                }
                self.resume(pid, 0);
            }
            libc::PTRACE_EVENT_SECCOMP => self.on_seccomp(pid),
            libc::PTRACE_EVENT_EXEC => {
                // If a non-leader thread called execve, it now has the
                // leader's pid; carry its state over.
                if let Some(former) = event_msg(pid) {
                    let former = former as libc::pid_t;
                    if former != pid
                        && let Some(proc) = self.procs.remove(&former)
                    {
                        self.procs.insert(pid, proc);
                    }
                }
                self.resume(pid, 0);
            }
            _ => self.resume(pid, 0),
        }
    }

    /// Register a new tracee found by its first stop. The parent hasn't run
    /// since creating it (it's stopped for the fork event we haven't seen),
    /// so inheriting its labels now is as good as at the fork event.
    fn register_orphan(&mut self, pid: libc::pid_t) {
        // A new thread's creator is in its thread group; a new process's is
        // its parent (or, if that died, whoever adopted it).
        let parent = match status_field(pid, "Tgid:") {
            Some(tgid) if tgid != pid => Some(tgid),
            _ => status_field(pid, "PPid:"),
        };
        let parent = parent.and_then(|p| self.procs.get(&p)).map_or(0, |p| p.id);
        let id = self.next_id;
        self.next_id += 1;
        self.events.push(Event::Spawn { pid: id, parent });
        self.procs.insert(pid, Proc::new(id));
    }
}

/// A process id from the `/proc` status of the task `tid`, such as `Tgid:`.
fn status_field(tid: libc::pid_t, name: &str) -> Option<libc::pid_t> {
    fs::read_to_string(format!("/proc/{tid}/status"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix(name))?
        .trim()
        .parse()
        .ok()
}

/// The tasks (threads) traced by this thread, each process before its other
/// threads.
fn tracees() -> Vec<libc::pid_t> {
    // SAFETY: gettid is always sound.
    let us = unsafe { libc::gettid() }.to_string();
    let traced_by_us = |status: &Path| {
        fs::read_to_string(status).is_ok_and(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("TracerPid:"))
                .is_some_and(|tracer| tracer.trim() == us)
        })
    };
    let numbered = |dir: &Path| {
        fs::read_dir(dir).into_iter().flatten().filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            name.as_bytes()
                .iter()
                .all(u8::is_ascii_digit)
                .then(|| entry.path())
        })
    };
    let mut found = Vec::new();
    for process in numbered(Path::new("/proc")) {
        let mut tasks: Vec<libc::pid_t> = numbered(&process.join("task"))
            .filter(|task| traced_by_us(&task.join("status")))
            .filter_map(|task| task.file_name()?.to_str()?.parse().ok())
            .collect();
        // The thread group leader's tid is its process's pid.
        let pid = process.file_name().and_then(|n| n.to_str()?.parse().ok());
        tasks.sort_by_key(|&tid| (Some(tid) != pid, tid));
        found.extend(tasks);
    }
    found
}

/// Why tracing can't go on, if it can't.
static FAILURE: Mutex<Option<String>> = Mutex::new(None);

fn fail(message: String) {
    FAILURE.lock().unwrap().get_or_insert(message);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_tracees() {
        assert!(tracees().is_empty());
        // SAFETY: the child makes only async-signal-safe calls.
        let child = unsafe { libc::fork() };
        if child == 0 {
            loop {
                unsafe { libc::pause() };
            }
        }
        let seized = unsafe {
            libc::ptrace(
                libc::PTRACE_SEIZE,
                child,
                ptr::null_mut::<libc::c_void>(),
                ptr::null_mut::<libc::c_void>(),
            )
        };
        let found = tracees();
        unsafe {
            libc::kill(child, libc::SIGKILL);
            libc::waitpid(child, ptr::null_mut(), libc::__WALL);
        }
        assert_eq!(seized, 0);
        assert_eq!(found, [child]);
        assert!(tracees().is_empty());
    }
}
