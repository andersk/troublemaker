//! Make's command line: what the query passes on (options and variable
//! assignments, without `-B`), the goals it leaves out, and the makefiles
//! and directories it checks for first.

use std::borrow::Cow;

/// A make command line, split up by [`split_args`].
pub struct MakeArgs<'a> {
    /// Options and variable assignments, except `-B`.
    pub options: Vec<Cow<'a, str>>,
    pub goals: Vec<&'a str>,
    /// The makefiles given with `-f`, relative to `directories`.
    pub makefiles: Vec<&'a str>,
    /// The directories given with `-C`, each relative to the one before.
    pub directories: Vec<&'a str>,
}

/// How one of make's options takes an argument when it's not attached
/// (`--file x`, not `--file=x`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Arg {
    No,
    /// Always the next word.
    Required,
    /// The next word, if it's all digits (`-j 8`).
    Jobs,
    /// The next word, if it starts with a digit or `.` (`-l 2.5`).
    Load,
}

impl Arg {
    /// Whether the option takes `next`, the word after it, as its argument,
    /// as make decides (`positive_int` and `floating` in its main.c).
    fn takes(self, next: &str) -> bool {
        match self {
            Arg::No => false,
            Arg::Required => true,
            Arg::Jobs => next.bytes().all(|b| b.is_ascii_digit()),
            Arg::Load => next.starts_with(|c: char| c.is_ascii_digit() || c == '.'),
        }
    }
}

/// Make's long options (GNU make 4.3 and 4.4), and their arguments.
const LONG_OPTIONS: &[(&str, Arg)] = &[
    ("always-make", Arg::No),
    ("assume-new", Arg::Required),
    ("assume-old", Arg::Required),
    ("check-symlink-times", Arg::No),
    ("debug", Arg::No),
    ("directory", Arg::Required),
    ("dry-run", Arg::No),
    ("environment-overrides", Arg::No),
    ("eval", Arg::Required),
    ("file", Arg::Required),
    ("help", Arg::No),
    ("ignore-errors", Arg::No),
    ("include-dir", Arg::Required),
    ("jobs", Arg::Jobs),
    ("jobserver-auth", Arg::Required),
    ("jobserver-fds", Arg::Required),
    ("jobserver-style", Arg::Required),
    ("just-print", Arg::No),
    ("keep-going", Arg::No),
    ("load-average", Arg::Load),
    ("makefile", Arg::Required),
    ("max-load", Arg::Load),
    ("new-file", Arg::Required),
    ("no-builtin-rules", Arg::No),
    ("no-builtin-variables", Arg::No),
    ("no-keep-going", Arg::No),
    ("no-print-directory", Arg::No),
    ("no-silent", Arg::No),
    ("old-file", Arg::Required),
    ("output-sync", Arg::No),
    ("print-data-base", Arg::No),
    ("print-directory", Arg::No),
    ("question", Arg::No),
    ("quiet", Arg::No),
    ("recon", Arg::No),
    ("shuffle", Arg::No),
    ("silent", Arg::No),
    ("stop", Arg::No),
    ("temp-stdin", Arg::Required),
    ("touch", Arg::No),
    ("trace", Arg::No),
    ("version", Arg::No),
    ("warn-undefined-variables", Arg::No),
    ("what-if", Arg::Required),
];

/// How the long option `name` (without `--`) takes an argument. Like
/// getopt, accept any unambiguous abbreviation.
fn long_option(name: &str) -> Arg {
    if let Some(&(_, arg)) = LONG_OPTIONS.iter().find(|(n, _)| *n == name) {
        return arg;
    }
    let mut matches = LONG_OPTIONS
        .iter()
        .filter(|(n, _)| n.starts_with(name))
        .map(|&(_, arg)| arg);
    match matches.next() {
        // Ambiguous abbreviations are an error for make itself, unless
        // they all mean the same thing here.
        Some(arg) if matches.all(|a| a == arg) => arg,
        _ => Arg::No,
    }
}

/// The full name of the long option `name` (without `--` or `=value`),
/// which may be abbreviated.
fn long_name(name: &str) -> Option<&'static str> {
    if let Some(&(n, _)) = LONG_OPTIONS.iter().find(|(n, _)| *n == name) {
        return Some(n);
    }
    let mut matches = LONG_OPTIONS.iter().filter(|(n, _)| n.starts_with(name));
    match (matches.next(), matches.next()) {
        (Some(&(n, _)), None) => Some(n),
        _ => None,
    }
}

/// Split a make command line (without `argv[0]`).
pub fn split_args(args: &[String]) -> MakeArgs<'_> {
    let mut goals = Vec::new();
    // Options that take their argument as the following word.
    const SHORT_WITH_ARG: &str = "CfIoWE";
    let mut kept = Vec::new();
    let mut makefiles = Vec::new();
    let mut directories = Vec::new();
    let mut i = 0;
    let mut after_dashdash = false;
    while i < args.len() {
        let arg = args[i].as_str();
        i += 1;
        if after_dashdash || !arg.starts_with('-') || arg == "-" {
            if arg.contains('=') {
                kept.push(arg.into()); // variable assignment
            } else {
                goals.push(arg);
            }
            continue;
        }
        if arg == "--" {
            after_dashdash = true;
            continue;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            let name = long_name(name);
            if name == Some("always-make") {
                continue;
            }
            kept.push(arg.into());
            // An argument in the next word: required for some options,
            // optional (and numeric) for --jobs and --load-average.
            let takes_next = !long.contains('=')
                && args
                    .get(i)
                    .is_some_and(|next| long_option(long).takes(next));
            let value = if takes_next {
                kept.push(args[i].as_str().into());
                i += 1;
                Some(args[i - 1].as_str())
            } else {
                value
            };
            match name {
                Some("file" | "makefile") => makefiles.extend(value),
                Some("directory") => directories.extend(value),
                _ => {}
            }
            continue;
        }
        // A cluster of short options such as `-sj8` or `-Cdir`, without
        // any `B` before an option's argument.
        let flags = &arg[1..];
        let mut cluster = String::from("-");
        let mut next = None;
        for (pos, c) in flags.char_indices() {
            let rest = &flags[pos + c.len_utf8()..];
            if c == 'B' {
                continue;
            }
            cluster.push(c);
            let kind = match c {
                'j' => Arg::Jobs,
                'l' => Arg::Load,
                c if SHORT_WITH_ARG.contains(c) => Arg::Required,
                _ => Arg::No,
            };
            if kind != Arg::No {
                cluster.push_str(rest);
                let wanted = args.get(i).is_some_and(|next| kind.takes(next));
                if rest.is_empty() && wanted {
                    next = Some(args[i].as_str());
                    i += 1;
                }
                let value = if rest.is_empty() { next } else { Some(rest) };
                match c {
                    'f' => makefiles.extend(value),
                    'C' => directories.extend(value),
                    _ => {}
                }
                break;
            }
        }
        if cluster == arg {
            kept.push(arg.into());
        } else if cluster != "-" {
            kept.push(cluster.into());
        }
        kept.extend(next.map(Cow::from));
    }
    MakeArgs {
        options: kept,
        goals,
        makefiles,
        directories,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_goals() {
        let args: Vec<String> = [
            "-Bsj",
            "8",
            "-B",
            "--always",
            "-C",
            "sub",
            "all",
            "CC=gcc",
            "-f",
            "x.mk",
            "--eval=a: b",
            "--makef",
            "y.mk",
            "--load",
            "2",
            "--no-print",
            "install",
            "-kBCB",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let MakeArgs {
            options,
            goals,
            makefiles,
            directories,
        } = split_args(&args);
        assert_eq!(makefiles, ["x.mk", "y.mk"]);
        assert_eq!(directories, ["sub", "B"]);
        assert_eq!(
            options,
            [
                "-sj",
                "8",
                "-C",
                "sub",
                "CC=gcc",
                "-f",
                "x.mk",
                "--eval=a: b",
                "--makef",
                "y.mk",
                "--load",
                "2",
                "--no-print",
                "-kCB",
            ]
        );
        assert_eq!(goals, ["all", "install"]);
    }

    /// `-j` takes the next word if it's all digits, `-l` if it starts with
    /// a digit or `.`, as in make.
    #[test]
    fn numeric_arguments() {
        let split = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            let MakeArgs { options, goals, .. } = split_args(&args);
            let options: Vec<String> = options.iter().map(|o| o.to_string()).collect();
            let goals: Vec<String> = goals.iter().map(|g| g.to_string()).collect();
            (options, goals)
        };
        let strings = |s: &[&str]| -> Vec<String> { s.iter().map(|s| s.to_string()).collect() };
        for (args, options, goals) in [
            (&["-l", "2.5", "all"][..], &["-l", "2.5"][..], &["all"][..]),
            (&["-sl", ".5", "all"], &["-sl", ".5"], &["all"]),
            (&["--load-average", "2.5"], &["--load-average", "2.5"], &[]),
            (&["--max-load", "3", "x"], &["--max-load", "3"], &["x"]),
            (&["-l", "all"], &["-l"], &["all"]),
            (&["-j", "8", "all"], &["-j", "8"], &["all"]),
            (&["-j", "2.5"], &["-j"], &["2.5"]),
            (&["--jobs", "all"], &["--jobs"], &["all"]),
        ] {
            assert_eq!(split(args), (strings(options), strings(goals)), "{args:?}");
        }
    }
}
