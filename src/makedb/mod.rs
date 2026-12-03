//! Recover each make's full rule set with `make -p`.
//!
//! The environment variables we inject only describe targets whose recipes
//! ran. Targets without a recipe (`objs: a.o b.o`) still link the dependency
//! graph together, so after the build we ask each make process that took
//! part for its database.
//!
//! The query replaces the original goals with a do-nothing goal, so no
//! recipes for goals run: even with `-q`, make would still run recipe lines
//! starting with `+` for the goals, explicit or default. It passes the
//! original goals as `MAKECMDGOALS`, so makefiles that look at it define the
//! same rules.
//!
//! The query still does what any `make` does at startup: it parses the
//! makefiles, running their `$(shell ...)` calls, and updates any makefile
//! that is out of date, running its recipe even under `-q`. After the build,
//! that only happens for makefiles that every invocation of make updates.
//! Preventing it would take `-o` with each makefile's name exactly as make
//! knows it, which is only available from inside the original make.

mod args;
mod database;

use crate::event::Database;
use crate::signals;
use args::{MakeArgs, split_args};
use database::parse_database;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const NOOP_GOAL: &str = ".troublemaker-database-query";

/// Run the make at `exe` with the arguments and environment it originally
/// had, and return its database and the goals on its command line.
pub fn query(
    exe: &str,
    argv: &[String],
    cwd: &str,
    env: &[(OsString, OsString)],
    snippet: &Path,
) -> Option<(Database, Vec<String>)> {
    let MakeArgs {
        options,
        goals,
        makefiles,
        directories,
    } = split_args(argv.get(1..).unwrap_or_default());
    // A make in a directory, or with a makefile, that the build removed
    // (like configure's tests of make) has nothing left to check.
    let dir: PathBuf = std::iter::once(cwd).chain(directories).collect();
    if !Path::new(cwd).is_dir()
        || !dir.is_dir()
        || makefiles.iter().any(|f| *f != "-" && !dir.join(f).exists())
    {
        return None;
    }
    let mut command = Command::new(exe);
    command
        .args(options.iter().map(|o| &**o))
        .args([
            "-p",
            "-q",
            "--no-print-directory",
            // Phony, so that `-t` doesn't create it.
            &format!("--eval=.PHONY: {NOOP_GOAL}\n{NOOP_GOAL}: ;"),
            &format!("MAKECMDGOALS={}", goals.join(" ")),
            NOOP_GOAL,
        ])
        .current_dir(cwd)
        .env_clear()
        .stdin(Stdio::null());
    for (key, value) in env {
        if key == "LANGUAGE" || key == "LC_ALL" {
            // The database is parsed in English; see below.
        } else if key == "MAKEFILES" {
            // Leave out our own snippet.
            let kept: Vec<&str> = value
                .to_str()
                .unwrap_or_default()
                .split_whitespace()
                .filter(|f| Path::new(f) != snippet)
                .collect();
            command.env(key, kept.join(" "));
        } else if key == "MAKEFLAGS" {
            command.env(key, query_makeflags(value.to_str().unwrap_or_default()));
        } else {
            command.env(key, value);
        }
    }
    command.env("LC_ALL", "C");
    let directory = dir.display();
    let output = match signals::run_query(&mut command, &directory.to_string()) {
        Ok(output) => output,
        Err(err) => {
            stderrln!(
                "troublemaker: warning: could not run {exe} to read the rules of make in {directory}: {err}"
            );
            return None;
        }
    };
    // -q exits with 1 if the goal is out of date, which is fine; 2 is an
    // error. If we were interrupted, so was make, and we're about to stop.
    if !matches!(output.status.code(), Some(0 | 1)) && signals::received().is_none() {
        stderrln!(
            "troublemaker: warning: reading the rules of make in {directory} failed ({}); \
             dependencies of targets without recipes may be missing",
            output.status
        );
    }
    // Normally silent; let make report anything unexpected. A make that the
    // makefiles run with `$(shell $(MAKE) ...)` gets our -p too (make 4.4
    // passes it the flags), and prints its database wherever it was told.
    stderr!(
        "{}",
        without_databases(&String::from_utf8_lossy(&output.stderr))
    );
    let text = String::from_utf8_lossy(&output.stdout);
    if !text.contains("\n# Files\n") {
        if signals::received().is_none() {
            stderrln!(
                "troublemaker: warning: found no rules in the database of make in {directory}; \
                 dependencies of targets without recipes may be missing"
            );
        }
        return None;
    }
    let goals = goals.into_iter().map(str::to_owned).collect();
    Some((parse_database(&text), goals))
}

/// The main makefile of the make run with `argv`, as its `MAKEFILE_LIST`
/// (`makefiles`) names it: the first given with `-f`, or else the one it
/// found by itself. None if it read its makefile from standard input.
pub fn main_makefile(argv: &[String], makefiles: &[String]) -> Option<String> {
    match split_args(argv.get(1..).unwrap_or_default())
        .makefiles
        .first()
    {
        Some(&"-") => None,
        Some(given) => Some((*given).to_owned()),
        None => makefiles
            .iter()
            .find(|m| matches!(m.as_str(), "GNUmakefile" | "makefile" | "Makefile"))
            .cloned(),
    }
}

/// The directory that the make at `argv` in `cwd` ran in, after any `-C`.
/// Queries for makes in the same directory don't run at the same time:
/// each may update the same makefiles.
pub fn directory(argv: &[String], cwd: &str) -> PathBuf {
    let directories = split_args(argv.get(1..).unwrap_or_default()).directories;
    std::iter::once(cwd).chain(directories).collect()
}

/// The `MAKEFLAGS` for a query, from the one make had. The jobserver from
/// the original run is gone. `-B` would remake every makefile again. The
/// variable assignments after `--` are kept as they are.
fn query_makeflags(makeflags: &str) -> String {
    let mut words = Vec::new();
    let mut options = true;
    for (i, word) in makeflags.split(' ').enumerate() {
        if !options || word == "--" {
            options = false;
            words.push(word.to_owned());
        } else if !word.starts_with("--jobserver") && !word.starts_with("-j") {
            let mut word = word.to_owned();
            // The first word holds the single-letter flags, without a `-`,
            // unless someone set MAKEFLAGS to an assignment.
            if i == 0 && !word.starts_with('-') && !word.contains('=') {
                word.retain(|c| c != 'B');
            }
            words.push(word);
        }
    }
    words.join(" ")
}

/// Remove the databases that makes printed with `-p` from their output.
fn without_databases(text: &str) -> String {
    let mut out = String::new();
    let mut in_database = false;
    for line in text.split_inclusive('\n') {
        if line.starts_with("# GNU Make ") {
            in_database = true;
        } else if in_database && line.starts_with("# Finished Make data base") {
            in_database = false;
        } else if !in_database {
            out.push_str(line);
        }
    }
    out
}

/// The major and minor numbers of a make version such as `4.4.1`.
pub fn major_minor(version: &str) -> (u32, u32) {
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// Whether a program name looks like GNU make. The tracer recognizes a make
/// by its reading our snippet; this also catches one that can't, because
/// its environment was scrubbed.
pub fn is_make_program(path: &str) -> bool {
    matches!(
        Path::new(path).file_name().and_then(OsStr::to_str),
        Some("make" | "gmake")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_flags() {
        assert_eq!(
            query_makeflags("Bk -j8 --jobserver-auth=fifo:/tmp/x -- X=1"),
            "k -- X=1"
        );
        assert_eq!(query_makeflags(" -j1"), "");
        assert_eq!(query_makeflags("B"), "");
        assert_eq!(query_makeflags(" --eval=B"), " --eval=B");
        assert_eq!(query_makeflags("BAR=1"), "BAR=1");
        assert_eq!(query_makeflags("B -- X=a\\ -jB"), " -- X=a\\ -jB");
    }

    #[test]
    fn main_makefiles() {
        let strings = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let main = |argv: &[&str], list: &[&str]| main_makefile(&strings(argv), &strings(list));
        let list = ["/etc/extra.mk", "GNUmakefile", "rules.mk"];
        assert_eq!(
            main(&["make", "-j8"], &list).as_deref(),
            Some("GNUmakefile")
        );
        assert_eq!(
            main(&["make", "-f", "build.mk"], &["build.mk"]).as_deref(),
            Some("build.mk")
        );
        assert_eq!(
            main(&["make", "--file=a.mk", "-fb.mk"], &["a.mk", "b.mk"]).as_deref(),
            Some("a.mk")
        );
        assert_eq!(main(&["make", "-f", "-"], &[]), None);
        assert_eq!(main(&["make"], &["sub/Makefile"]), None);
    }

    #[test]
    fn removes_databases() {
        let stderr = "\
error 1
# GNU Make 4.4.1
# Files
x: y
# Finished Make data base on Thu Dec  3 12:00:00 2026
error 2
";
        assert_eq!(without_databases(stderr), "error 1\nerror 2\n");
    }
}
