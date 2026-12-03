//! Signals that ask troublemaker to stop.
//!
//! While the build runs, Ctrl-C (SIGINT, SIGQUIT) goes to the whole
//! foreground process group, so the build gets it directly; troublemaker
//! ignores it and goes on to report what the build did. Once the command
//! itself has exited, though, troublemaker may be waiting for processes it
//! left running, which Ctrl-C may not reach (a daemon in its own session):
//! from then on, troublemaker passes SIGINT and SIGQUIT on to them, and a
//! second one kills them.
//!
//! SIGTERM and SIGHUP may be meant for troublemaker alone (from `kill`, or
//! a CI runner canceling a job), so they're passed on to the build. Once
//! the build has stopped, troublemaker removes its temporary files and dies
//! of the same signal, without reporting. A second signal kills the build
//! outright.
//!
//! These signals are blocked from before troublemaker starts the command,
//! along with SIGCHLD, which the kernel sends whenever a tracee stops or
//! exits. The tracer waits for all of them at once with `sigtimedwait`, so
//! a signal can't slip in between checking for one and waiting for a
//! tracee.
//!
//! After the build, while make is asked for its rules, any of these signals
//! stops troublemaker the same way: a thread waits for them and passes them
//! on to the queries that are running.
//!
//! Signals that were already ignored when we started (under `nohup`, say)
//! stay ignored.

use std::ptr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// The signal that most recently asked us to stop, or 0.
static RECEIVED: AtomicI32 = AtomicI32::new(0);
/// How many such signals have arrived.
static COUNT: AtomicU32 = AtomicU32::new(0);
/// How many interrupts have arrived since the command exited.
static INTERRUPTS: AtomicU32 = AtomicU32::new(0);
/// The queries running now, which signals that stop us are passed on to.
/// Signals are counted while it's locked.
static QUERIES: Mutex<Vec<Query>> = Mutex::new(Vec::new());

/// How long a query can take before we say that we're waiting for it.
const SLOW_QUERY: Duration = Duration::from_secs(10);

/// A query that's running.
struct Query {
    /// Its pid, which leads its own process group.
    pid: u32,
    started: Instant,
    /// The directory of the make whose rules it reads.
    dir: String,
    /// Whether we've said that we're waiting for it.
    reported: bool,
}

const TERMINATING: [libc::c_int; 2] = [libc::SIGTERM, libc::SIGHUP];
const INTERRUPTING: [libc::c_int; 2] = [libc::SIGINT, libc::SIGQUIT];

/// Note that `sig` asked us to stop, and return how many signals have.
fn note(sig: libc::c_int) -> u32 {
    RECEIVED.store(sig, Ordering::SeqCst);
    COUNT.fetch_add(1, Ordering::SeqCst) + 1
}

/// What [`Guard::wait`] woke up for.
pub enum Wakeup {
    /// A tracee may have stopped or exited (or nothing happened).
    Child,
    /// This signal should be passed on to the build. It's the `count`th of
    /// its kind: SIGTERM and SIGHUP, which also stop troublemaker, or
    /// interrupts once the command has exited.
    Signal { sig: libc::c_int, count: u32 },
    /// The timeout passed.
    Timeout,
}

/// Installs our dispositions and signal mask, and restores the old ones
/// when dropped.
pub struct Guard {
    saved: Vec<(libc::c_int, libc::sigaction)>,
    /// The signal mask we started with.
    mask: libc::sigset_t,
    /// What the tracer waits for: SIGCHLD and `stops`, and `interrupts`
    /// once the command has exited.
    waited: libc::sigset_t,
    /// The terminating signals that aren't ignored.
    stops: libc::sigset_t,
    /// The interrupting signals that aren't ignored.
    interrupts: libc::sigset_t,
}

/// What the command gets back before it execs.
pub struct ChildSignals {
    saved: Vec<(libc::c_int, libc::sigaction)>,
    mask: libc::sigset_t,
}

/// Passes signals that stop us on to the queries, until dropped.
pub struct Watcher {
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Guard {
    /// Block SIGTERM, SIGHUP and SIGCHLD for [`Guard::wait`]. Call before
    /// creating anything that a signal should clean up, starting the
    /// command, or starting any thread.
    pub fn new() -> Guard {
        let empty = || {
            // SAFETY: plain data, filled in by sigemptyset.
            let mut set: libc::sigset_t = unsafe { std::mem::zeroed() };
            // SAFETY: the pointer is valid.
            unsafe { libc::sigemptyset(&raw mut set) };
            set
        };
        let mut guard = Guard {
            saved: Vec::new(),
            mask: empty(),
            waited: empty(),
            stops: empty(),
            interrupts: empty(),
        };
        // SAFETY: the pointers are valid.
        unsafe { libc::sigaddset(&raw mut guard.waited, libc::SIGCHLD) };
        for sig in TERMINATING {
            if !guard.ignored(sig) {
                // SAFETY: the pointers are valid.
                unsafe {
                    libc::sigaddset(&raw mut guard.waited, sig);
                    libc::sigaddset(&raw mut guard.stops, sig);
                }
            }
        }
        for sig in INTERRUPTING {
            if !guard.ignored(sig) {
                // SAFETY: the pointer is valid.
                unsafe { libc::sigaddset(&raw mut guard.interrupts, sig) };
            }
        }
        // If SIGCHLD were ignored, the kernel would reap tracees that exit
        // without telling us.
        guard.force(libc::SIGCHLD, libc::SIG_DFL);
        // SAFETY: the pointers are valid.
        unsafe {
            libc::pthread_sigmask(
                libc::SIG_BLOCK,
                &raw const guard.waited,
                &raw mut guard.mask,
            )
        };
        guard
    }

    /// What the command should get back before it execs: the dispositions
    /// and mask we started with.
    pub fn child(&self) -> ChildSignals {
        ChildSignals {
            saved: self.saved.clone(),
            mask: self.mask,
        }
    }

    /// The command has started (with our dispositions): leave SIGINT and
    /// SIGQUIT to it.
    pub fn command_started(&mut self) {
        for sig in INTERRUPTING {
            if !self.ignored(sig) {
                self.force(sig, libc::SIG_IGN);
            }
        }
    }

    /// The command has exited, but processes it started may still be
    /// running: pass interrupts on to them from now on.
    pub fn command_exited(&mut self) {
        // SAFETY: the pointers are valid.
        unsafe {
            libc::pthread_sigmask(libc::SIG_BLOCK, &raw const self.interrupts, ptr::null_mut())
        };
        add_all(&mut self.waited, &self.interrupts);
        // Blocked, they wait for us whatever their disposition. Restore it,
        // for the queries we'll start, which would inherit SIG_IGN.
        for sig in INTERRUPTING {
            let original = self.save(sig);
            // SAFETY: restoring what sigaction gave us.
            unsafe { libc::sigaction(sig, &raw const original, ptr::null_mut()) };
        }
    }

    /// Wait until a tracee may have stopped or exited, a signal should be
    /// passed on to the build, or `timeout` passes.
    pub fn wait(&self, timeout: Option<Duration>) -> Wakeup {
        self.take(&self.waited, timeout)
    }

    /// A signal to pass on to the build, if one is waiting: for checking now
    /// and then while tracees keep us busy.
    pub fn poll(&self) -> Option<(libc::c_int, u32)> {
        let mut set = self.waited;
        // SAFETY: the pointer is valid.
        unsafe { libc::sigdelset(&raw mut set, libc::SIGCHLD) };
        match self.take(&set, Some(Duration::ZERO)) {
            Wakeup::Signal { sig, count } => Some((sig, count)),
            _ => None,
        }
    }

    /// Take one of the signals in `set` that's waiting, or wait for one
    /// until `timeout` passes (if any).
    fn take(&self, set: &libc::sigset_t, timeout: Option<Duration>) -> Wakeup {
        match take(set, timeout) {
            None => Wakeup::Timeout,
            // SAFETY: the pointers are valid.
            Some(sig) if unsafe { libc::sigismember(&raw const self.stops, sig) } == 1 => {
                Wakeup::Signal {
                    sig,
                    count: note(sig),
                }
            }
            Some(sig) if unsafe { libc::sigismember(&raw const self.interrupts, sig) } == 1 => {
                Wakeup::Signal {
                    sig,
                    count: INTERRUPTS.fetch_add(1, Ordering::SeqCst) + 1,
                }
            }
            // SIGCHLD, or an interrupted wait: look again.
            Some(_) => Wakeup::Child,
        }
    }

    /// The command has finished: now every one of these signals stops us,
    /// and is passed on to the queries that are running, until the
    /// `Watcher` is dropped.
    pub fn command_done(&mut self) -> Watcher {
        self.command_exited();
        let mut set = self.stops;
        add_all(&mut set, &self.interrupts);
        // SAFETY: the pointers are valid.
        unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &raw const set, ptr::null_mut()) };
        // Dropping the Watcher sends its thread SIGCHLD (blocked, like the
        // others) to wake it.
        let mut waited = set;
        // SAFETY: the pointer is valid.
        unsafe { libc::sigaddset(&raw mut waited, libc::SIGCHLD) };
        let done = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let done = done.clone();
            move || {
                while !done.load(Ordering::SeqCst) {
                    let sig = take(&waited, Some(Duration::from_millis(100)));
                    if sig == Some(libc::SIGCHLD) {
                        continue;
                    }
                    let mut queries = QUERIES.lock().unwrap();
                    if let Some(sig @ 1..) = sig {
                        let sig = if note(sig) > 1 { libc::SIGKILL } else { sig };
                        for query in queries.iter() {
                            // SAFETY: signalling a process group is always sound.
                            unsafe { libc::kill(-(query.pid as libc::pid_t), sig) };
                        }
                    } else if received().is_none() {
                        for query in queries.iter_mut() {
                            if !query.reported && query.started.elapsed() >= SLOW_QUERY {
                                query.reported = true;
                                stderrln!(
                                    "troublemaker: still waiting for make in {} to print its \
                                     rules (Ctrl-C stops it)",
                                    query.dir
                                );
                            }
                        }
                    }
                }
            }
        });
        Watcher {
            done,
            thread: Some(thread),
        }
    }

    /// Whether `sig` was ignored when we started.
    fn ignored(&mut self, sig: libc::c_int) -> bool {
        self.save(sig).sa_sigaction == libc::SIG_IGN
    }

    /// Set the disposition of `sig`.
    fn force(&mut self, sig: libc::c_int, disposition: libc::sighandler_t) {
        self.save(sig);
        // SAFETY: plain data, valid when zeroed.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = disposition;
        // SAFETY: the pointers are valid.
        unsafe {
            libc::sigemptyset(&raw mut action.sa_mask);
            libc::sigaction(sig, &raw const action, ptr::null_mut());
        }
    }

    /// Save the disposition `sig` had when we started, and return it.
    fn save(&mut self, sig: libc::c_int) -> libc::sigaction {
        if let Some(&(_, original)) = self.saved.iter().find(|&&(s, _)| s == sig) {
            return original;
        }
        // SAFETY: plain data, valid when zeroed.
        let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
        // SAFETY: the pointers are valid.
        unsafe { libc::sigaction(sig, ptr::null(), &raw mut old) };
        self.saved.push((sig, old));
        old
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: restoring what sigaction and pthread_sigmask gave us.
        unsafe {
            for (sig, old) in self.saved.drain(..).rev() {
                libc::sigaction(sig, &raw const old, ptr::null_mut());
            }
            libc::pthread_sigmask(libc::SIG_SETMASK, &raw const self.mask, ptr::null_mut());
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        use std::os::unix::thread::JoinHandleExt;
        self.done.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            // SAFETY: the thread hasn't been joined, so its id is valid.
            unsafe { libc::pthread_kill(thread.as_pthread_t(), libc::SIGCHLD) };
            let _ = thread.join();
        }
    }
}

impl ChildSignals {
    /// Restore the dispositions and mask we started with.
    ///
    /// # Safety
    ///
    /// Only async-signal-safe calls, for use between fork and exec.
    pub unsafe fn restore(&self) {
        unsafe {
            for (sig, old) in &self.saved {
                libc::sigaction(*sig, old, ptr::null_mut());
            }
            libc::sigprocmask(libc::SIG_SETMASK, &raw const self.mask, ptr::null_mut());
        }
    }
}

/// Add the signals in `from` (only ever ours) to `set`.
fn add_all(set: &mut libc::sigset_t, from: &libc::sigset_t) {
    for sig in TERMINATING.into_iter().chain(INTERRUPTING) {
        // SAFETY: the pointers are valid.
        unsafe {
            if libc::sigismember(from, sig) == 1 {
                libc::sigaddset(set, sig);
            }
        }
    }
}

/// Run a query for the rules of the make in `dir`, and wait for it: once a
/// signal has stopped us, it's passed on to the query too. The query runs
/// in a process group of its own, so that the signal reaches whatever it
/// started (as `$(shell ...)`). Its output goes to temporary files rather
/// than pipes, which something it left running could hold open.
pub fn run_query(
    command: &mut std::process::Command,
    dir: &str,
) -> std::io::Result<std::process::Output> {
    use std::io::{Read, Seek};
    use std::os::unix::process::CommandExt;
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    let mut child = command
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .process_group(0)
        .spawn()?;
    let pid = child.id();
    {
        let mut queries = QUERIES.lock().unwrap();
        if let Some((sig, _)) = received() {
            // SAFETY: signalling a process group is always sound.
            unsafe { libc::kill(-(pid as libc::pid_t), sig) };
        }
        queries.push(Query {
            pid,
            started: Instant::now(),
            dir: dir.to_owned(),
            reported: false,
        });
    }
    let status = child.wait();
    QUERIES.lock().unwrap().retain(|q| q.pid != pid);
    let read = |file: &mut std::fs::File| -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        file.rewind()?;
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    Ok(std::process::Output {
        status: status?,
        stdout: read(&mut stdout)?,
        stderr: read(&mut stderr)?,
    })
}

/// Take one of the signals in `set` that's waiting, or wait for one until
/// `timeout` passes (if any): None if it does, and 0 if the wait was
/// interrupted (by a stop and continue).
fn take(set: &libc::sigset_t, timeout: Option<Duration>) -> Option<libc::c_int> {
    let timeout = timeout.map(|t| libc::timespec {
        tv_sec: libc::time_t::try_from(t.as_secs()).unwrap_or(libc::time_t::MAX),
        tv_nsec: libc::c_long::from(t.subsec_nanos()),
    });
    // SAFETY: the pointers are valid or null.
    let sig = unsafe {
        libc::sigtimedwait(
            set,
            ptr::null_mut(),
            timeout.as_ref().map_or(ptr::null(), ptr::from_ref),
        )
    };
    match sig {
        -1 if std::io::Error::last_os_error().raw_os_error() == Some(libc::EAGAIN) => None,
        -1 => Some(0),
        sig => Some(sig),
    }
}

/// The signal that asked us to stop, if any, and how many have arrived.
pub fn received() -> Option<(libc::c_int, u32)> {
    let count = COUNT.load(Ordering::SeqCst);
    (count > 0).then(|| (RECEIVED.load(Ordering::SeqCst), count))
}

/// Die of `sig`, so that whoever ran us sees how we (or the command) ended:
/// a shell stops a script when a command dies of SIGINT, but not when one
/// exits with status 130. Don't dump core (even through a `core_pattern`
/// pipe, which ignores `RLIMIT_CORE`) for SIGQUIT: ours would be no use,
/// and the command dumped its own, if it was going to. Destructors don't
/// run, so clean up first.
pub fn die(sig: libc::c_int) -> ! {
    // SAFETY: making ourselves non-dumpable, resetting a disposition and
    // raising a signal are always sound.
    unsafe {
        libc::prctl(
            libc::PR_SET_DUMPABLE,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
        );
        libc::signal(sig, libc::SIG_DFL);
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&raw mut set);
        libc::sigaddset(&raw mut set, sig);
        libc::sigprocmask(libc::SIG_UNBLOCK, &raw const set, ptr::null_mut());
        libc::raise(sig);
    }
    std::process::exit(128 + sig)
}
