/// Like `stderr!`, but carry on if writing fails (when standard error is a
/// pipe that nobody reads any more, say) instead of panicking: a message
/// must never stop troublemaker, or the build it's tracing.
macro_rules! stderr {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = write!(std::io::stderr(), $($arg)*);
    }};
}

/// Like `stderrln!`, but carry on if writing fails; see `stderr!`.
macro_rules! stderrln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
compile_error!("troublemaker currently supports only x86_64 Linux");

mod analysis;
mod event;
mod makedb;
mod model;
mod paths;
mod report;
mod signals;
mod tracer;

use analysis::Options;
use anyhow::{Context, Result, bail};
use clap::Parser;
use event::{Database, Event, Exec, Header, Interner, MakeDb, Resolved, TRACE_VERSION};
use globset::{Glob, GlobSetBuilder};
use model::Model;
use paths::Resolver;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Read by every make, at every level of recursion, through MAKEFILES. It
/// exports each recipe's target (`$@`) and directory into the recipe's
/// environment, as `TROUBLEMAKER_<level>_*`, and tells the tracer the
/// recipe's prerequisites.
///
/// - The level is counted by `TROUBLEMAKER_DEPTH`, not MAKELEVEL, which
///   builds sometimes reset.
/// - Its variables are `override`, and the helpers aren't exported, so that
///   `make -e` with `.EXPORT_ALL_VARIABLES` can't disturb them. (Not
///   `MAKEFILE_LIST`: make 4.3 couldn't add the next makefile to it.)
/// - Outside recipes (such as `$(shell)` in make 4.4, which also gets
///   exported variables), the values are empty, without the warnings that
///   `--warn-undefined-variables` would give for `$@`.
/// - Make expands the target's variable when it starts the recipe. That
///   expansion also looks for a file named `<snippet>/<record>`, where the
///   record holds `$@`, `$*`, `$^` and `$|`, percent-encoded so that it's
///   one word with no wildcards in it, each followed by a newline (so that
///   nothing at the end, like a `/`, gets lost). The tracer reads the
///   record from the `lstat` call. The snippet is a file, so the lookup
///   fails quietly. The prerequisites could go in the environment instead,
///   but they can be longer than an environment string may be, and every
///   process in the recipe would carry them.
/// - `$^` leaves out `.EXTRA_PREREQS`, so the record adds them.
/// - Makes that use their own copy of `glob` (with musl, say) crash on a
///   name of a few megabytes, so lists over 2000 words aren't sent. The
///   make database covers those targets.
/// - Make 4.4 also expands exported variables for `$(shell ...)`, where
///   `$@` and `$^` may not be a recipe's: during secondary expansion of a
///   target's prerequisites, `$^` has only some of them. No record is sent
///   from `$(shell ...)`, which `TROUBLEMAKER_PROBE` detects: there, a
///   variable that refers to itself while it's being expanded gets its
///   value from the environment (none) instead of an error, and so `call`
///   can't recurse.
/// - `TROUBLEMAKER_<level>_JOBS` is the make's `-j` option (`-j1` if it
///   has none), which makes show in `MAKEFLAGS`, normalized.
/// - For an archive member, the target is `lib.a(m.o)`, as make names it,
///   rather than `$@`, which is `lib.a`.
/// - The snippet removes itself from `MAKEFILE_LIST`, which makefiles use to
///   find themselves.
fn snippet(path: &str) -> String {
    format!(
        "\
override TROUBLEMAKER_OUTER := $(if $(filter-out undefined,$(origin TROUBLEMAKER_DEPTH)),$(TROUBLEMAKER_DEPTH))
override TROUBLEMAKER_LEVEL := $(words $(TROUBLEMAKER_OUTER))
override TROUBLEMAKER_DEPTH := $(TROUBLEMAKER_OUTER) x
export TROUBLEMAKER_DEPTH
override TROUBLEMAKER_IN_RECIPE = $(filter automatic,$(origin @))
override TROUBLEMAKER_SNIPPET := {path}
override TROUBLEMAKER_EMPTY :=
override TROUBLEMAKER_SPACE := $(TROUBLEMAKER_EMPTY) $(TROUBLEMAKER_EMPTY)
override TROUBLEMAKER_ENCODE = $(subst $(TROUBLEMAKER_SPACE),%20,$(subst \\,%5C,$(subst [,%5B,$(subst ?,%3F,$(subst *,%2A,$(subst %,%25,$1))))))
override TROUBLEMAKER_NAME = $@$(if $%,($%))
override TROUBLEMAKER_PROBE = $(if $1,x,$(call TROUBLEMAKER_PROBE,x))
override TROUBLEMAKER_PREREQS = $^ $(if $(filter undefined,$(origin .EXTRA_PREREQS)),,$(.EXTRA_PREREQS))
override TROUBLEMAKER_RECIPE = $(if $(call TROUBLEMAKER_PROBE,),$(if $(word 2001,$(TROUBLEMAKER_PREREQS))$(word 2001,$|),,$(wildcard $(TROUBLEMAKER_SNIPPET)/$(call TROUBLEMAKER_ENCODE,$(TROUBLEMAKER_NAME))%0A$(call TROUBLEMAKER_ENCODE,$*)%0A$(call TROUBLEMAKER_ENCODE,$(TROUBLEMAKER_PREREQS))%0A$(call TROUBLEMAKER_ENCODE,$|)%0A)))
unexport TROUBLEMAKER_OUTER TROUBLEMAKER_LEVEL TROUBLEMAKER_IN_RECIPE TROUBLEMAKER_SNIPPET \
  TROUBLEMAKER_EMPTY TROUBLEMAKER_SPACE TROUBLEMAKER_ENCODE TROUBLEMAKER_NAME TROUBLEMAKER_PROBE \
  TROUBLEMAKER_PREREQS TROUBLEMAKER_RECIPE
$(eval override export TROUBLEMAKER_$(TROUBLEMAKER_LEVEL)_TARGET = \
  $$(if $$(TROUBLEMAKER_IN_RECIPE),$$(TROUBLEMAKER_RECIPE)$$(TROUBLEMAKER_NAME)))
$(eval override export TROUBLEMAKER_$(TROUBLEMAKER_LEVEL)_CURDIR := $$(CURDIR))
$(eval override export TROUBLEMAKER_$(TROUBLEMAKER_LEVEL)_JOBS = \
  $$(if $$(TROUBLEMAKER_IN_RECIPE),$$(or $$(filter -j%,$$(MAKEFLAGS)),-j1)))
MAKEFILE_LIST := $(filter-out $(lastword $(MAKEFILE_LIST)),$(MAKEFILE_LIST))
"
    )
}

/// Find missing dependencies in GNU make builds.
///
/// Runs a build command, traces which files each recipe reads and writes,
/// and reports pairs of targets that touch the same file without one
/// depending on the other. Such targets can run in either order, or at the
/// same time, under `make -j`. Run it on a clean build so that every recipe
/// runs.
///
/// Exit status: the build's own status if it failed (or, if a signal killed
/// it, troublemaker dies of the same signal), otherwise 124 if problems were
/// found and 0 if not; 125 if troublemaker itself failed, and 126 or 127 if
/// the command couldn't be run.
#[derive(Parser)]
#[command(version, after_help = "Example: troublemaker -- make -j8")]
struct Cli {
    /// Also report source files that a recipe reads without declaring them
    /// as prerequisites (directly or transitively).
    #[arg(long)]
    undeclared_inputs: bool,

    /// Only consider files under this directory [default: the current directory]
    #[arg(long, value_name = "DIR", conflicts_with = "replay")]
    root: Option<PathBuf>,

    /// Ignore files matching this glob, relative to the root (repeatable)
    #[arg(long, value_name = "GLOB")]
    ignore: Vec<String>,

    /// Also write the report as JSON to FILE
    #[arg(long, value_name = "FILE")]
    json: Option<PathBuf>,

    /// Save the trace to FILE, to analyze again later with --replay
    #[arg(long, value_name = "FILE", conflicts_with = "replay")]
    save_trace: Option<PathBuf>,

    /// Analyze a trace saved with --save-trace instead of running a build
    #[arg(long, value_name = "FILE")]
    replay: Option<PathBuf>,

    /// The build command, such as `make -j8`
    #[arg(
        trailing_var_arg = true,
        required_unless_present = "replay",
        conflicts_with = "replay",
        value_name = "COMMAND"
    )]
    command: Vec<OsString>,
}

/// The exit status when problems were found.
const PROBLEMS_FOUND: u8 = 124;
/// The exit status when troublemaker itself failed.
const FAILED: u8 = 125;

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            return ExitCode::from(if err.exit_code() == 0 { 0 } else { FAILED });
        }
    };
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            stderrln!("troublemaker: {err:#}");
            // As `env` and `timeout` exit.
            ExitCode::from(match err.downcast_ref::<CannotRun>() {
                Some(CannotRun { error, .. }) if error.kind() == std::io::ErrorKind::NotFound => {
                    127
                }
                Some(_) => 126,
                None => FAILED,
            })
        }
    }
}

/// The command couldn't be run.
#[derive(Debug)]
struct CannotRun {
    command: OsString,
    error: std::io::Error,
}

impl std::fmt::Display for CannotRun {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "cannot run {}: {}", self.command.display(), self.error)
    }
}

impl std::error::Error for CannotRun {}

fn run(cli: Cli) -> Result<ExitCode> {
    let mut globs = GlobSetBuilder::new();
    for pattern in &cli.ignore {
        globs.add(Glob::new(pattern).with_context(|| format!("bad --ignore pattern {pattern:?}"))?);
    }
    let options = Options {
        undeclared_inputs: cli.undeclared_inputs,
        ignore: globs.build()?,
    };
    let replayed = cli.replay.as_deref().map(load_trace).transpose()?;
    let live = match replayed {
        Some(_) => None,
        None => Some(root(cli.root.clone())?),
    };
    let json = cli.json.as_deref().map(create).transpose()?;
    let saved_trace = cli.save_trace.as_deref().map(create).transpose()?;
    // Whether writing an output failed. That shouldn't keep the others from
    // being written.
    let mut failed = false;

    let (events, root, build_status, mut resolver) = match (replayed, live) {
        (Some((events, root, resolver)), _) => (events, root, None, resolver),
        (None, Some((root, alias))) => {
            let (events, status) = trace(&cli.command, &root, alias.as_slice())?;
            if let Some((path, file)) = &saved_trace {
                failed |= failure(write_to(path, file, |out| write_events(out, &events)));
            }
            (events, root, Some(status), Resolver::live())
        }
        (None, None) => unreachable!("the root is found unless replaying"),
    };

    warn_outside_root(&events, &root);
    warn_old_make(&events);

    let model = Model::build(&events, &root);
    drop(events);
    let report = analysis::analyze(&model, &options, &mut resolver);
    if let Some((path, file)) = &saved_trace
        && !failed
    {
        // What the analysis found out from the filesystem.
        let resolved: Vec<Event> = resolver
            .known()
            .iter()
            .map(|(dir, real)| {
                Event::Resolved(Box::new(Resolved {
                    dir: dir.to_string_lossy().into_owned(),
                    real: real.to_string_lossy().into_owned(),
                }))
            })
            .collect();
        failed |= failure(write_to(path, file, |out| write_events(out, &resolved)));
    }

    stderr!("{}", report::human(&report));
    if build_status.is_some_and(|s| !(libc::WIFEXITED(s) && libc::WEXITSTATUS(s) == 0)) {
        stderrln!(
            "troublemaker: note: the build failed, so recipes that didn't run weren't checked; \
             `make -k` keeps going after errors"
        );
    }
    if let Some((path, file)) = &json {
        let report = report::Json {
            version: report::JSON_VERSION,
            root: root.to_string_lossy().into_owned(),
            report: &report,
        };
        failed |= failure(write_to(path, file, |out| {
            serde_json::to_writer_pretty(&mut *out, &report)?;
            out.write_all(b"\n")
        }));
    }

    if let Some(status) = build_status {
        if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) != 0 {
            return Ok(ExitCode::from(libc::WEXITSTATUS(status) as u8));
        }
        if libc::WIFSIGNALED(status) {
            // Dying skips the flush that exiting does.
            std::io::stdout().flush()?;
            signals::die(libc::WTERMSIG(status));
        }
    }
    Ok(ExitCode::from(if failed {
        FAILED
    } else if report.is_empty() {
        0
    } else {
        PROBLEMS_FOUND
    }))
}

/// Create a file named on the command line for us to write, before the
/// build, so that a bad name is found then.
fn create(path: &Path) -> Result<(&Path, File)> {
    let file = File::create(path).with_context(|| format!("cannot write {}", path.display()))?;
    Ok((path, file))
}

/// Write to a file named on the command line.
fn write_to(
    path: &Path,
    file: &File,
    write: impl FnOnce(&mut BufWriter<&File>) -> std::io::Result<()>,
) -> Result<()> {
    let mut out = BufWriter::new(file);
    write(&mut out)
        .and_then(|()| out.flush())
        .with_context(|| format!("writing {}", path.display()))
}

/// The canonical root, from `--root` (or the current directory), and the
/// root as the user spelled it, in case it's reached through a symlink.
fn root(spelled: Option<PathBuf>) -> Result<(PathBuf, Option<PathBuf>)> {
    let spelled = spelled.unwrap_or_else(|| PathBuf::from("."));
    let root = std::fs::canonicalize(&spelled)
        .with_context(|| format!("cannot use {} as the root", spelled.display()))?;
    let alias = if spelled.is_absolute() {
        Some(spelled)
    } else {
        std::env::var_os("PWD")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|cwd| cwd.join(spelled))
    };
    Ok((root, alias))
}

/// Report an error writing an output, if there was one, and return whether
/// there was.
fn failure(result: Result<()>) -> bool {
    match result {
        Ok(()) => false,
        Err(err) => {
            stderrln!("troublemaker: {err:#}");
            true
        }
    }
}

/// Run the build under the tracer, then query each make for its rules.
fn trace(command: &[OsString], root: &Path, aliases: &[PathBuf]) -> Result<(Vec<Event>, i32)> {
    // From before the snippet exists, so that a signal can't leave it
    // behind. (It's removed before the signals are unblocked, too, since
    // it's dropped first.)
    let mut signals = signals::Guard::new();
    // MAKEFILES is a list of words, which make expands: whitespace or `$`
    // in the snippet's path would keep make from finding it.
    let mut dir = std::env::temp_dir();
    if !dir.is_absolute()
        || !dir.to_str().is_some_and(|d| {
            d.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._+-,@".contains(&b))
        })
    {
        dir = PathBuf::from("/tmp");
    }
    let mut file = tempfile::Builder::new()
        .prefix("troublemaker-")
        .suffix(".mk")
        .tempfile_in(&dir)
        .with_context(|| format!("creating the makefile snippet in {}", dir.display()))?;
    let snippet_path = file.path().to_owned();
    let text = snippet(snippet_path.to_str().expect("checked above"));
    file.write_all(text.as_bytes())?;

    let mut env: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(k, _)| {
            let k = k.to_string_lossy();
            // Start counting levels from zero even when run inside make.
            k != "MAKEFILES" && k != "MAKELEVEL" && !k.starts_with("TROUBLEMAKER_")
        })
        .collect();
    let mut makefiles = snippet_path.clone().into_os_string();
    if let Some(existing) = std::env::var_os("MAKEFILES") {
        makefiles.push(" ");
        makefiles.push(existing);
    }
    env.push(("MAKEFILES".into(), makefiles));

    let mut output = tracer::run(command, &env, root, aliases, &snippet_path, &mut signals)?;
    if let Some(error) = output.exec_error.take() {
        let command = command[0].clone();
        return Err(CannotRun { command, error }.into());
    }
    let watcher = signals.command_done();
    // If we were asked to stop, the build has stopped; stop too.
    let stop_if_signaled = || {
        if let Some((sig, _)) = signals::received() {
            // Dying skips destructors.
            let _ = std::fs::remove_file(&snippet_path);
            signals::die(sig);
        }
    };
    stop_if_signaled();
    let mut events = vec![Event::Header(Box::new(Header {
        version: TRACE_VERSION,
        root: root.to_string_lossy().into_owned(),
        command: command
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect(),
    }))];
    events.extend(output.events);
    if !events.iter().any(|e| matches!(e, Event::Make { .. })) {
        stderrln!(
            "troublemaker: warning: no make read troublemaker's makefile snippet, so file \
             accesses can't be attributed to targets; the command should run GNU make, \
             without clearing MAKEFILES from the environment"
        );
    }

    // Ask each make for its rules, several at a time, but one at a time in
    // each directory.
    let model = Model::build(&events, root);
    let makes: Vec<_> = model
        .make_processes()
        .into_iter()
        .filter_map(|(pid, index)| match &events[index] {
            Event::Exec(exec) => {
                let Exec {
                    path, argv, cwd, ..
                } = &**exec;
                Some((pid, path, argv, cwd, output.envs.get(&pid)?))
            }
            _ => None,
        })
        .collect();
    let mut by_dir: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    for (i, &(_, _, argv, cwd, _)) in makes.iter().enumerate() {
        by_dir
            .entry(makedb::directory(argv, cwd))
            .or_default()
            .push(i);
    }
    // The longest first, so that it doesn't hold everything up at the end.
    let mut dirs: Vec<Vec<usize>> = by_dir.into_values().collect();
    dirs.sort_by_key(|makes| (std::cmp::Reverse(makes.len()), makes[0]));
    let next = AtomicUsize::new(0);
    let hasher = RandomState::new();
    let unique: Mutex<Databases> = Mutex::default();
    let work = || {
        let mut found = Vec::new();
        while let Some(dir) = dirs.get(next.fetch_add(1, Ordering::Relaxed)) {
            for &i in dir {
                if signals::received().is_some() {
                    return found;
                }
                let (_, path, argv, cwd, env) = makes[i];
                if let Some((database, goals)) = makedb::query(path, argv, cwd, env, &snippet_path)
                {
                    let hash = hasher.hash_one(&database);
                    let index = unique.lock().unwrap().add(database, hash);
                    found.push((i, goals, index));
                }
            }
        }
        found
    };
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut found: Vec<(usize, Vec<String>, usize)> = if dirs.len() <= 1 {
        // Each thread gets its own malloc arena, which a big database
        // would leave grown.
        work()
    } else {
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..workers.min(dirs.len()))
                .map(|_| scope.spawn(work))
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap())
                .collect()
        })
    };
    drop(watcher);
    stop_if_signaled();
    found.sort_by_key(|&(i, _, _)| i);
    let databases = unique.into_inner().unwrap().list.into_iter();
    let databases: Vec<Event> = databases
        .enumerate()
        .map(|(id, database)| Event::Database {
            id: id as u32,
            database: Rc::new(database),
        })
        .chain(found.into_iter().map(|(i, goals, index)| {
            Event::MakeDb(Box::new(MakeDb {
                pid: makes[i].0,
                goals,
                database: index as u32,
            }))
        }))
        .collect();
    events.extend(databases);
    Ok((events, output.status))
}

/// Makes often run the same makefiles, for different goals, so many of
/// their databases are the same: keep one copy of each.
#[derive(Default)]
struct Databases {
    list: Vec<Database>,
    /// Indexes into `list`, by hash.
    by_hash: HashMap<u64, Vec<usize>>,
}

impl Databases {
    /// Add `database`, whose hash is `hash`, unless it's already here, and
    /// return its index.
    fn add(&mut self, database: Database, hash: u64) -> usize {
        let same = self.by_hash.entry(hash).or_default();
        if let Some(&index) = same.iter().find(|&&i| self.list[i] == database) {
            return index;
        }
        self.list.push(database);
        same.push(self.list.len() - 1);
        self.list.len() - 1
    }
}

/// The oldest GNU make that troublemaker works with.
const OLDEST_MAKE: (u32, u32) = (4, 3);

/// Warn if a make in the build is older than we support.
fn warn_old_make(events: &[Event]) {
    let old: BTreeSet<&str> = events
        .iter()
        .filter_map(|event| match event {
            Event::Database { database, .. } => database.version.as_deref(),
            _ => None,
        })
        .filter(|version| makedb::major_minor(version) < OLDEST_MAKE)
        .collect();
    for version in old {
        stderrln!(
            "troublemaker: warning: GNU make {version} is too old; troublemaker needs {}.{} \
             or later, and its results may be wrong",
            OLDEST_MAKE.0,
            OLDEST_MAKE.1
        );
    }
}

/// Accesses outside the root aren't recorded, so a make (at any level) that
/// ran its recipes elsewhere wasn't checked. Say so rather than report
/// nothing.
fn warn_outside_root(events: &[Event], root: &Path) {
    let outside: BTreeSet<&str> = events
        .iter()
        .filter_map(|event| match event {
            Event::Exec(exec) => Some(exec.labels.iter()),
            _ => None,
        })
        .flatten()
        .filter(|(key, _)| key.starts_with("TROUBLEMAKER_") && key.ends_with("_CURDIR"))
        .map(|(_, dir)| dir.as_str())
        .filter(|dir| !Path::new(dir).starts_with(root))
        .collect();
    for dir in outside {
        stderrln!(
            "troublemaker: warning: make ran in {dir}, outside the root {}, so its files \
             weren't checked; use --root to include them",
            root.display()
        );
    }
}

/// Write `events` to a trace.
fn write_events(out: &mut impl Write, events: &[Event]) -> std::io::Result<()> {
    for event in events {
        serde_json::to_writer(&mut *out, event)?;
        out.write_all(b"\n")?;
    }
    Ok(())
}

fn load_trace(path: &Path) -> Result<(Vec<Event>, PathBuf, Resolver)> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut events = Vec::new();
    let mut interner = Interner::default();
    let mut resolved = BTreeMap::new();
    for (n, line) in BufReader::new(file).lines().enumerate() {
        let line = line?;
        let event: Event = serde_json::from_str(&line)
            .with_context(|| format!("{}:{}: invalid trace event", path.display(), n + 1))?;
        match event {
            Event::Resolved(r) => {
                resolved.insert(PathBuf::from(r.dir), PathBuf::from(r.real));
            }
            event => events.push(interner.event(event)),
        }
    }
    let Some(Event::Header(header)) = events.first() else {
        bail!("{} is not a troublemaker trace", path.display());
    };
    let Header { version, root, .. } = &**header;
    if *version != TRACE_VERSION {
        bail!(
            "{} has trace version {version}, expected {TRACE_VERSION}",
            path.display()
        );
    }
    let root = PathBuf::from(root);
    Ok((events, root, Resolver::replay(resolved)))
}
