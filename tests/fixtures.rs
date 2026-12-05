//! Run troublemaker on the Makefiles in tests/fixtures and check the reports.
//! Each fixture is copied to a fresh directory and built at -j1 and -j4; the
//! results must not depend on the order recipes happened to run in.

use serde_json::Value;
use std::path::Path;
use std::process::Command;

struct Outcome {
    code: i32,
    races: Vec<(String, String, Vec<String>)>,
    /// Each race's kind, like `missing_dependency c -> a`.
    kinds: Vec<String>,
    undeclared: Vec<(String, Vec<String>)>,
    /// Each race's other spelling, like `x -> $(CURDIR)/bar = bar`.
    other_spellings: Vec<String>,
}

/// Copy a fixture. Its symlinks are listed in a file named `symlinks`
/// (`link target` on each line) rather than committed, since `cargo
/// package` would replace them with copies of what they point to.
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        let file_type = entry.file_type().unwrap();
        if entry.file_name() == "symlinks" {
            for line in std::fs::read_to_string(entry.path()).unwrap().lines() {
                let (link, target) = line.split_once(' ').unwrap();
                std::os::unix::fs::symlink(target, to.join(link)).unwrap();
            }
        } else if file_type.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(entry.path()).unwrap(), &dest).unwrap();
        } else if file_type.is_dir() {
            copy_dir(&entry.path(), &dest);
        } else {
            std::fs::copy(entry.path(), &dest).unwrap();
        }
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

fn run(fixture: &str, jobs: u32, extra: &[&str]) -> Outcome {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join(fixture);
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(fixture),
        &work,
    );
    let report = dir.path().join("report.json");
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .arg("--json")
        .arg(&report)
        .args(extra)
        .args(["--", "make", "-s", &format!("-j{jobs}")])
        .arg(format!(
            "TMPFILE={}",
            dir.path().join("outside.tmp").display()
        ))
        .current_dir(&work)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let json: Value = serde_json::from_str(
        &std::fs::read_to_string(&report)
            .unwrap_or_else(|_| panic!("no report for {fixture}:\n{stderr}")),
    )
    .unwrap();
    let races = json["races"]
        .as_array()
        .unwrap()
        .iter()
        .map(|race| {
            let targets = strings(&race["targets"]);
            let files = race["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["path"].as_str().unwrap().to_owned())
                .collect();
            (targets[0].clone(), targets[1].clone(), files)
        })
        .collect();
    let kinds = json["races"]
        .as_array()
        .unwrap()
        .iter()
        .map(|race| match race["kind"].as_str().unwrap() {
            "missing_dependency" => format!(
                "missing_dependency {} -> {}",
                race["target"].as_str().unwrap(),
                race["depends_on"].as_str().unwrap()
            ),
            "modifies_existing" => format!(
                "modifies_existing {} -> {}",
                race["writer"].as_str().unwrap(),
                race["reader"].as_str().unwrap()
            ),
            other => other.to_owned(),
        })
        .collect();
    let undeclared = json["undeclared_inputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| {
            (
                u["target"].as_str().unwrap().to_owned(),
                strings(&u["files"]),
            )
        })
        .collect();
    let other_spellings = json["races"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|race| {
            let other = race.get("other_spelling")?;
            let prerequisite = other["prerequisite"].as_str().unwrap();
            let prerequisite = Path::new(prerequisite)
                .strip_prefix(&work)
                .map_or(prerequisite.to_owned(), |p| {
                    format!("$(CURDIR)/{}", p.display())
                });
            Some(format!(
                "{} -> {prerequisite} = {}",
                other["target"].as_str().unwrap(),
                other["same_as"].as_str().unwrap()
            ))
        })
        .collect();
    Outcome {
        code: output.status.code().unwrap_or(-1),
        races,
        kinds,
        undeclared,
        other_spellings,
    }
}

fn race(a: &str, b: &str, files: &[&str]) -> (String, String, Vec<String>) {
    (
        a.into(),
        b.into(),
        files.iter().map(|f| f.to_string()).collect(),
    )
}

/// Check that the fixture reports exactly these races, at -j1 and -j4.
fn expect_races(fixture: &str, expected: &[(String, String, Vec<String>)]) {
    expect_races_of_kinds(fixture, expected, None);
}

/// Like `expect_races`, also checking each race's kind.
fn expect_races_of_kinds(
    fixture: &str,
    expected: &[(String, String, Vec<String>)],
    kinds: Option<&[&str]>,
) {
    for jobs in [1, 4] {
        let outcome = run(fixture, jobs, &[]);
        assert_eq!(outcome.races, expected, "{fixture} at -j{jobs}");
        if let Some(kinds) = kinds {
            assert_eq!(outcome.kinds, kinds, "{fixture} at -j{jobs}");
        }
        assert!(
            outcome.undeclared.is_empty(),
            "{fixture}: inputs reported without the flag"
        );
        assert!(
            outcome.other_spellings.is_empty(),
            "{fixture}: {:?}",
            outcome.other_spellings
        );
        if expected.is_empty() {
            assert_eq!(outcome.code, 0, "{fixture} at -j{jobs}");
        } else {
            // 124 if the build succeeded; make's 2 if the race broke it.
            assert!([124, 2].contains(&outcome.code), "{fixture} at -j{jobs}");
        }
    }
}

#[test]
fn undeclared_input() {
    expect_races_of_kinds(
        "undeclared_input",
        &[race("a", "c", &["a"])],
        Some(&["missing_dependency c -> a"]),
    );
}

#[test]
fn correct() {
    expect_races("correct", &[]);
}

#[test]
fn side_output() {
    expect_races_of_kinds(
        "side_output",
        &[race("x", "z", &["y"])],
        Some(&["missing_dependency z -> x"]),
    );
}

#[test]
fn write_after_read() {
    expect_races_of_kinds(
        "write_after_read",
        &[race("r", "w", &["config"])],
        Some(&["modifies_existing w -> r"]),
    );
}

#[test]
fn recursive_make() {
    expect_races_of_kinds(
        "recursive",
        &[race("s1", "s2", &["sub1/out1"])],
        Some(&["missing_dependency s2 -> s1"]),
    );
}

/// `make -e` with every variable exported mustn't confuse the levels.
#[test]
fn export_all_with_environment_overrides() {
    expect_races_of_kinds(
        "export_all",
        &[race("a", "c", &["sub/a"])],
        Some(&["missing_dependency c -> a"]),
    );
}

/// Long prerequisite lists mustn't make the environment too big.
#[test]
fn long_prerequisite_lists() {
    expect_races_of_kinds(
        "long_prereqs",
        &[race("all", "gen", &["gen.out"])],
        Some(&["missing_dependency all -> gen"]),
    );
}

#[test]
fn special_characters_in_prerequisites() {
    expect_races("special_names", &[]);
}

#[test]
fn recursive_make_ok() {
    expect_races("recursive_ok", &[]);
}

#[test]
fn recipe_execs_make() {
    expect_races("exec_make", &[race("s1", "s2", &["sub1/out1"])]);
}

#[test]
fn script() {
    expect_races("script", &[race("a", "c", &["a"])]);
}

#[test]
fn rename_into_place() {
    expect_races_of_kinds(
        "rename",
        &[race("a", "c", &["a"])],
        Some(&["missing_dependency c -> a"]),
    );
}

#[test]
fn files_outside_root_are_ignored() {
    expect_races("outside_root", &[]);
}

#[test]
fn targets_without_recipes() {
    expect_races("recipeless", &[]);
}

#[test]
fn rules_that_depend_on_goals() {
    let dir = tempfile::tempdir().unwrap();
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/goal_dependent"),
        dir.path(),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(["--", "make", "-s", "all"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("no problems found"), "{stderr}");
}

#[test]
fn database_query_runs_no_recipes() {
    let dir = tempfile::tempdir().unwrap();
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plus_line"),
        dir.path(),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(["--", "make", "-s", "all"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    let count = std::fs::read_to_string(dir.path().join("count")).unwrap();
    assert_eq!(count, "ran\n", "the recipe ran more than once");
}

#[test]
fn database_query_errors_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/query_error"),
        dir.path(),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(["--", "make", "-s"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("refusing to run under -q"), "{stderr}");
    assert!(stderr.contains("reading the rules of make in"), "{stderr}");
}

#[test]
fn depfile_known_only_afterwards() {
    expect_races_of_kinds(
        "depfile_header",
        &[race("gen.h", "main.o", &["gen.h"])],
        Some(&["missing_dependency main.o -> gen.h"]),
    );
}

#[test]
fn many_prerequisites() {
    expect_races("many_prereqs", &[]);
}

#[test]
fn snippet_is_transparent() {
    let dir = tempfile::tempdir().unwrap();
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/transparent_snippet"),
        dir.path(),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(["--", "make", "--warn-undefined-variables"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(!stderr.contains("undefined variable"), "{stderr}");
}

#[test]
fn declared_source_overwritten() {
    expect_races_of_kinds(
        "source_overwritten",
        &[race("r", "w", &["config"])],
        Some(&["modifies_existing w -> r"]),
    );
}

#[test]
fn symlink_created_during_build() {
    expect_races_of_kinds(
        "symlink",
        &[race("c", "lnk", &["lnk"])],
        Some(&["missing_dependency c -> lnk"]),
    );
    expect_races("symlink_declared", &[]);
}

#[test]
fn symlink_to_directory() {
    expect_races_of_kinds(
        "symlink_dir",
        &[race("c", "inc", &["inc"])],
        Some(&["missing_dependency c -> inc"]),
    );
}

#[test]
fn dotdot_after_symlink() {
    expect_races_of_kinds(
        "dotdot_symlink",
        &[race("a", "c", &["real/gen"])],
        Some(&["missing_dependency c -> a"]),
    );
}

#[test]
fn makelevel_reset() {
    expect_races_of_kinds(
        "makelevel_reset",
        &[race("rd", "s", &["shared.txt"])],
        Some(&["missing_dependency rd -> s"]),
    );
}

#[test]
fn process_killed_while_forking() {
    let dir = tempfile::tempdir().unwrap();
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fork_kill"),
        dir.path(),
    );
    let bin = env!("CARGO_BIN_EXE_troublemaker");
    let status = run_with_deadline(dir.path(), bin, &["--", "make", "-s"]);
    assert_eq!(status.code(), Some(0));
}

#[test]
fn grouped_targets() {
    expect_races("grouped", &[]);
    expect_races("grouped_siblings", &[]);
}

/// Make prints target-specific variables before the rule.
#[test]
fn target_specific_variables() {
    expect_races("target_variables", &[]);
}

#[test]
fn pattern_rule_with_several_targets() {
    expect_races("pattern_group", &[]);
    expect_races("pattern_group_reversed", &[]);
}

#[test]
fn directory_target_with_trailing_slash() {
    expect_races("trailing_slash", &[]);
}

#[test]
fn scrubbed_environment() {
    expect_races("env_scrub", &[race("a", "c", &["a"])]);
}

#[test]
fn directory_fd_that_is_not_a_directory() {
    expect_races("pipe_dirfd", &[]);
}

#[test]
fn shared_directories() {
    expect_races("shared_dir", &[]);
}

/// A target that writes into a directory another target creates must
/// depend on it, whichever runs first.
#[test]
fn missing_dependency_on_directory() {
    for fixture in ["dir_missing", "dir_missing_first"] {
        expect_races_of_kinds(
            fixture,
            &[race("obj", "obj/a.o", &["obj"])],
            Some(&["missing_dependency obj/a.o -> obj"]),
        );
    }
}

#[test]
fn order_only_dependency_on_directory() {
    expect_races("dir_order_only", &[]);
}

/// A program that make runs itself, without a shell, is read by the
/// target.
#[test]
fn program_run_without_a_shell() {
    expect_races_of_kinds(
        "direct_exec",
        &[race("out", "tool", &["tool"])],
        Some(&["missing_dependency out -> tool"]),
    );
}

/// The same for the interpreter of a script that make runs, when it
/// doesn't exist yet, so the exec fails.
#[test]
fn missing_interpreter_of_program_run_without_a_shell() {
    expect_races_of_kinds(
        "direct_exec_interpreter",
        &[race("c", "interp", &["interp"])],
        Some(&["missing_dependency c -> interp"]),
    );
}

/// The same when the exec fails because the interpreter is still being
/// written.
#[test]
fn busy_interpreter() {
    expect_races_of_kinds(
        "busy_interpreter",
        &[race("c", "interp", &["interp"])],
        Some(&["missing_dependency c -> interp"]),
    );
}

/// Running a `#!` script reads its interpreter.
#[test]
fn script_interpreter() {
    for fixture in ["interpreter", "interpreter_missing"] {
        expect_races_of_kinds(
            fixture,
            &[race("c", "interp", &["interp"])],
            Some(&["missing_dependency c -> interp"]),
        );
    }
}

/// Checking that a directory exists before creating it means not needing
/// whichever target created it.
#[test]
fn directory_checked_before_mkdir() {
    expect_races("libtool_objdir", &[]);
}

/// Looking at a directory doesn't make sure it exists, unless the
/// makefile's idiom is to create it when it's missing.
#[test]
fn directory_looked_at_but_not_made() {
    expect_races_of_kinds(
        "dir_cd",
        &[race("a", "obj", &["obj"])],
        Some(&["missing_dependency a -> obj"]),
    );
    expect_races_of_kinds(
        "dir_test",
        &[race("e", "obj", &["obj"]), race("obj", "r", &["obj"])],
        Some(&["missing_dependency e -> obj", "missing_dependency r -> obj"]),
    );
    expect_races_of_kinds(
        "dir_test_mkdir_looks",
        &[race("e", "obj", &["obj"]), race("obj", "r", &["obj"])],
        Some(&["missing_dependency e -> obj", "missing_dependency r -> obj"]),
    );
}

/// Depending on any target that makes sure a directory exists is enough.
#[test]
fn directory_ensured_by_a_dependency() {
    expect_races("dir_ensured_by_dependency", &[]);
}

/// Looking inside a missing directory doesn't conflict with creating a
/// file of that name.
#[test]
fn file_where_a_directory_was_looked_for() {
    expect_races("file_not_dir", &[]);
}

/// Make remakes included makefiles before anything else.
#[test]
fn included_makefile_remade_first() {
    expect_races("remade_makefile", &[]);
}

/// Targets that `.NOTPARALLEL` or `.WAIT` serializes don't race.
#[test]
fn serialized_targets() {
    expect_races("notparallel", &[]);
    expect_races("notparallel_targets", &[]);
    expect_races("notparallel_order_only", &[]);
    let version = Command::new("make").arg("--version").output().unwrap();
    if String::from_utf8_lossy(&version.stdout).starts_with("GNU Make 4.3") {
        eprintln!("skipped .WAIT: needs make 4.4");
        return;
    }
    expect_races("wait", &[]);
    expect_races("wait_order_only", &[race("gen", "other", &["gen"])]);
    expect_races_of_kinds(
        "wait_same_side",
        &[race("gen", "use", &["gen"])],
        Some(&["missing_dependency use -> gen"]),
    );
    // Something else asks for a target after the .WAIT without waiting.
    expect_races_of_kinds(
        "wait_bypassed",
        &[race("a", "c", &["shared"])],
        Some(&["missing_dependency c -> a"]),
    );
}

/// A file that an outer make brought up to date can't be rebuilt by an
/// inner one.
#[test]
fn file_updated_by_the_outer_make() {
    expect_races("outer_make_updates", &[]);
}

/// A header installed by an earlier, ordered make in the same directory is
/// up to date in the later one that reads it.
#[test]
fn header_installed_by_an_earlier_make() {
    expect_races("installed_header", &[]);
}

/// Targets whose names start with a dot are files too, unlike `.PHONY`.
#[test]
fn dotfile_target() {
    expect_races_of_kinds(
        "dotfile_target",
        &[race(".config", "c", &[".config"])],
        Some(&["missing_dependency c -> .config"]),
    );
}

#[test]
fn undeclared_source_needs_flag() {
    expect_races("undeclared_source", &[]);
    let outcome = run("undeclared_source", 1, &["--undeclared-inputs"]);
    assert_eq!(
        outcome.undeclared,
        [("prog".to_string(), vec!["util.h".to_string()])]
    );
    assert_eq!(outcome.code, 124);
}

#[test]
fn undeclared_inputs_flag_on_clean_builds() {
    for fixture in ["correct", "recipeless", "recursive_ok"] {
        let outcome = run(fixture, 4, &["--undeclared-inputs"]);
        assert!(
            outcome.undeclared.is_empty(),
            "{fixture}: {:?}",
            outcome.undeclared
        );
    }
    let outcome = run("script", 1, &["--undeclared-inputs"]);
    assert_eq!(
        outcome.undeclared,
        [("a".to_string(), vec!["gen.sh".to_string()])]
    );
}

#[test]
fn race_that_breaks_the_build() {
    // The writer never runs, but `gen.h` is a target `use` doesn't depend on.
    expect_races_of_kinds(
        "race_breaks_build",
        &[race("gen.h", "use", &["gen.h"])],
        Some(&["missing_dependency use -> gen.h"]),
    );
}

#[test]
fn two_targets_write_one_file() {
    expect_races_of_kinds(
        "double_write",
        &[race("x", "y", &["shared"])],
        Some(&["unordered"]),
    );
}

#[test]
fn unneeded_generated_header() {
    expect_races("unneeded_header", &[]);
}

#[test]
fn build_failure_status_is_kept() {
    let outcome = run("failing_build", 1, &[]);
    assert_eq!(outcome.code, 2);
}

#[test]
fn replay() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("w");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/recursive"),
        &work,
    );
    let trace = dir.path().join("trace.jsonl");
    let bin = env!("CARGO_BIN_EXE_troublemaker");
    let first = Command::new(bin)
        .arg("--save-trace")
        .arg(&trace)
        .args(["--", "make", "-s"])
        .current_dir(&work)
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(124));
    let replayed = Command::new(bin)
        .arg("--replay")
        .arg(&trace)
        .output()
        .unwrap();
    assert_eq!(replayed.status.code(), Some(124));
    assert_eq!(first.stderr, replayed.stderr);
}

/// Replaying a trace doesn't need the files: here, the symlink through
/// which the makefile names its prerequisite.
#[test]
fn replay_without_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("w");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/symlinked_prereq"),
        &work,
    );
    let trace = dir.path().join("trace.jsonl");
    let bin = env!("CARGO_BIN_EXE_troublemaker");
    let first = Command::new(bin)
        .args(["--undeclared-inputs", "--save-trace"])
        .arg(&trace)
        .args(["--", "make", "-s"])
        .current_dir(&work)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert_eq!(first.status.code(), Some(0), "{stderr}");
    std::fs::remove_file(work.join("lnk")).unwrap();
    let replayed = Command::new(bin)
        .arg("--undeclared-inputs")
        .arg("--replay")
        .arg(&trace)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&replayed.stderr),
        stderr,
        "replay differs"
    );
    assert_eq!(replayed.status.code(), Some(0));
}

/// Run troublemaker with `args` in an empty directory next to a copy of the
/// fixture, so the default root doesn't contain the project.
fn run_beside(fixture: &str, args: &[&str]) -> (i32, String) {
    let dir = tempfile::tempdir().unwrap();
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(fixture),
        &dir.path().join("project"),
    );
    std::fs::create_dir(dir.path().join("elsewhere")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(args)
        .current_dir(dir.path().join("elsewhere"))
        .output()
        .unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn warns_when_make_runs_outside_root() {
    for args in [
        &["--", "make", "-s", "-C", "../project"][..],
        &["--", "sh", "-c", "cd ../project && make -s"],
    ] {
        let (code, stderr) = run_beside("undeclared_input", args);
        assert_eq!(code, 0, "{stderr}");
        assert!(stderr.contains("outside the root"), "{stderr}");
        assert!(stderr.contains("use --root"), "{stderr}");
    }
}

#[test]
fn root_option() {
    let (code, stderr) = run_beside(
        "undeclared_input",
        &[
            "--root",
            "../project",
            "--",
            "make",
            "-s",
            "-C",
            "../project",
        ],
    );
    assert_eq!(code, 124, "{stderr}");
    assert!(stderr.contains("`c` fails to depend on `a`"), "{stderr}");
    assert!(!stderr.contains("outside the root"), "{stderr}");
}

/// The pid a recipe wrote to `file`, once it has.
fn wait_for_pid(file: &Path) -> libc::pid_t {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if let Ok(pid) = std::fs::read_to_string(file)
            .unwrap_or_default()
            .trim()
            .parse()
        {
            return pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no {}",
            file.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn sigterm_stops_the_build() {
    use std::os::unix::process::ExitStatusExt;
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("w");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sigterm"),
        &work,
    );
    let tmp = dir.path().join("tmp");
    std::fs::create_dir(&tmp).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(["--", "make", "-s", "-j2"])
        .current_dir(&work)
        .env("TMPDIR", &tmp)
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pids = [
        wait_for_pid(&work.join("a.pid")),
        wait_for_pid(&work.join("b.pid")),
    ];
    let alive = |pid| unsafe { libc::kill(pid, 0) } == 0;
    let term = || unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };

    // The signal is passed on to the build: `a` stops, and make waits for
    // `b`, which ignores it.
    term();
    wait_until("`a` didn't stop", || !alive(pids[0]));
    // A second signal kills the build.
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(alive(pids[1]));
    term();
    let mut status = None;
    wait_until("troublemaker didn't stop", || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    assert_eq!(status.unwrap().signal(), Some(libc::SIGTERM));
    wait_until("`b` didn't stop", || !alive(pids[1]));
    // The makefile snippet is gone.
    let left: Vec<_> = std::fs::read_dir(&tmp)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|name| name.to_string_lossy().starts_with("troublemaker-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// The command gets the signal dispositions we got, except that SIGPIPE,
/// which the Rust runtime ignores, is back to the default.
#[test]
fn command_keeps_signal_dispositions() {
    let ignored = |status: &str| {
        let line = status
            .lines()
            .find_map(|l| l.strip_prefix("SigIgn:"))
            .unwrap();
        u64::from_str_radix(line.trim(), 16).unwrap()
    };
    let ours = ignored(&std::fs::read_to_string("/proc/self/status").unwrap());
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(["--", "cat", "/proc/self/status"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let theirs = ignored(&String::from_utf8_lossy(&output.stdout));
    assert_eq!(theirs, ours & !(1 << (libc::SIGPIPE - 1)));
}

/// The command gets the signal mask we got, and SIGCHLD ignored if it was,
/// though troublemaker itself needs SIGCHLD: to trace the build, and to ask
/// make for its rules.
#[test]
fn command_keeps_signal_mask() {
    use std::os::unix::process::CommandExt;
    let field = |status: &str, name: &str| {
        let line = status.lines().find_map(|l| l.strip_prefix(name)).unwrap();
        u64::from_str_radix(line.trim(), 16).unwrap()
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Makefile"), "all: ;\n").unwrap();
    let run = |command: &[&str]| {
        let mut troublemaker = Command::new(env!("CARGO_BIN_EXE_troublemaker"));
        troublemaker.arg("--").args(command).current_dir(dir.path());
        // SAFETY: only async-signal-safe calls.
        unsafe {
            troublemaker.pre_exec(|| {
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&raw mut set);
                libc::sigaddset(&raw mut set, libc::SIGUSR1);
                libc::sigprocmask(libc::SIG_BLOCK, &raw const set, std::ptr::null_mut());
                libc::signal(libc::SIGCHLD, libc::SIG_IGN);
                Ok(())
            })
        };
        troublemaker.output().unwrap()
    };
    // Not through a shell: dash (Debian's sh) clears the mask, and make
    // resets it for its recipes.
    let output = run(&["cat", "/proc/self/status"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success());
    assert_eq!(field(&stdout, "SigBlk:"), 1 << (libc::SIGUSR1 - 1));
    assert_ne!(field(&stdout, "SigIgn:") & 1 << (libc::SIGCHLD - 1), 0);
    // Tracing make and asking it for its rules still work.
    let output = run(&["make", "-s"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(stderr, "troublemaker: no problems found\n");
}

/// With standard error a pipe that nobody reads, troublemaker still exits
/// with its usual status (not a panic's), and removes its snippet.
#[test]
fn stderr_nobody_reads() {
    use std::os::fd::{FromRawFd, OwnedFd};
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("w");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/undeclared_input"),
        &work,
    );
    let tmp = dir.path().join("tmp");
    std::fs::create_dir(&tmp).unwrap();
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
    // SAFETY: pipe2 just made these.
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    drop(read);
    let status = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(["--", "make", "-s"])
        .current_dir(&work)
        .env("TMPDIR", &tmp)
        .stderr(write)
        .status()
        .unwrap();
    // A race was found (and may have broken the build).
    assert!([124, 2].contains(&status.code().unwrap_or(-1)), "{status}");
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0);
}

/// A file changed through a descriptor after it was removed isn't recorded
/// under the name the kernel gives it then (`scratch.tmp (deleted)`).
#[test]
fn removed_file_through_descriptor() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("w");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/unlinked_fd"),
        &work,
    );
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(["--save-trace", "trace.jsonl", "--", "make", "-s"])
        .current_dir(&work)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    let trace = std::fs::read_to_string(work.join("trace.jsonl")).unwrap();
    assert!(trace.contains("scratch.tmp"), "{trace}");
    assert!(!trace.contains("(deleted)"), "{trace}");
}

/// When a signal kills the command, troublemaker reports, and then dies of
/// the same signal, without dumping core.
#[test]
fn dies_like_the_command() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    // The SIGSEGV doesn't dump the command's core either.
    let segv = "import ctypes, os, signal; ctypes.CDLL(None).prctl(4, 0, 0, 0, 0); \
                os.kill(os.getpid(), signal.SIGSEGV)";
    for (sig, script) in [
        (libc::SIGINT, vec!["sh", "-c", "kill -INT $$"]),
        (libc::SIGSEGV, vec!["python3", "-c", segv]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_troublemaker"));
        command
            .args(["--json", "/dev/stdout", "--"])
            .args(&script)
            .current_dir(dir.path());
        // SAFETY: only async-signal-safe calls. Allow core dumps, so that
        // not dumping one means something.
        unsafe {
            command.pre_exec(|| {
                let mut limit: libc::rlimit = std::mem::zeroed();
                libc::getrlimit(libc::RLIMIT_CORE, &raw mut limit);
                limit.rlim_cur = limit.rlim_max;
                libc::setrlimit(libc::RLIMIT_CORE, &raw const limit);
                Ok(())
            })
        };
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.signal(), Some(sig), "{stderr}");
        assert!(!output.status.core_dumped());
        assert!(stderr.contains("no problems found"), "{stderr}");
        // The report on standard output is complete.
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(json["races"].as_array().unwrap().is_empty());
    }
}

/// SIGTERM reaches processes that the command left running, when nothing
/// else is happening.
#[test]
fn sigterm_reaches_stragglers() {
    use std::os::unix::process::ExitStatusExt;
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(["--", "sh", "-c", "sleep 100 & echo $! > pid"])
        .current_dir(dir.path())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = wait_for_pid(&dir.path().join("pid"));
    // After the command exits, and the message about what we wait for.
    std::thread::sleep(std::time::Duration::from_millis(2500));
    assert!(child.try_wait().unwrap().is_none());
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let mut status = None;
    wait_until("troublemaker didn't stop", || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    assert_eq!(status.unwrap().signal(), Some(libc::SIGTERM));
    wait_until("`sleep` didn't stop", || unsafe { libc::kill(pid, 0) } != 0);
}

/// Once the command has exited, Ctrl-C reaches the processes it left
/// running, even in a session of their own; a second one kills them. Then
/// troublemaker reports, as for any interrupted build.
#[test]
fn interrupt_reaches_stragglers() {
    let dir = tempfile::tempdir().unwrap();
    use std::io::Read;
    let mut child = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args([
            "--",
            "sh",
            "-c",
            "setsid sh -c 'trap \"\" INT; exec sleep 100' & echo $! > pid",
        ])
        .current_dir(dir.path())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = wait_for_pid(&dir.path().join("pid"));
    let interrupt = || unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) };
    // After the command has exited.
    std::thread::sleep(std::time::Duration::from_millis(500));
    interrupt();
    // The first is passed on, and `sleep` ignores it.
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
    interrupt();
    let mut status = None;
    wait_until("troublemaker didn't stop", || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert_eq!(status.unwrap().code(), Some(0), "{stderr}");
    assert!(stderr.contains("no problems found"), "{stderr}");
    wait_until("`sleep` didn't stop", || unsafe { libc::kill(pid, 0) } != 0);
}

/// SIGTERM while make is asked for its rules stops the query, and what it
/// started, rather than waiting for it; and so does Ctrl-C (SIGINT to the
/// whole process group).
#[test]
fn signals_stop_the_queries() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    for (sig, group) in [(libc::SIGTERM, false), (libc::SIGINT, true)] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Makefile"),
            "# Once the build has made `built`, reading this takes a while:\n\
             # only the query does.\n\
             $(if $(wildcard built),$(shell sleep 20))\n\
             all:\n\
             \ttouch built\n",
        )
        .unwrap();
        let tmp = dir.path().join("tmp");
        std::fs::create_dir(&tmp).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
            .args(["--", "make", "-s"])
            .current_dir(dir.path())
            .env("TMPDIR", &tmp)
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        wait_until("the build didn't finish", || {
            dir.path().join("built").exists()
        });
        std::thread::sleep(std::time::Duration::from_millis(1000));
        let start = std::time::Instant::now();
        let pid = child.id() as libc::pid_t;
        unsafe { libc::kill(if group { -pid } else { pid }, sig) };
        let status = child.wait().unwrap();
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "{sig}"
        );
        assert_eq!(status.signal(), Some(sig));
        assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0);
    }
}

/// A process that stops itself stays stopped until it's continued, as it
/// would without troublemaker.
#[test]
fn stop_signals_stop_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args([
            "--",
            "sh",
            "-c",
            "echo $$ > pid; kill -STOP $$; echo > resumed",
        ])
        .current_dir(dir.path())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = wait_for_pid(&dir.path().join("pid"));
    let state = || {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        stat.rsplit(')')
            .next()
            .unwrap_or_default()
            .trim()
            .chars()
            .next()
    };
    wait_until("the process didn't stop", || {
        matches!(state(), Some('T' | 't'))
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(matches!(state(), Some('T' | 't')));
    assert!(!dir.path().join("resumed").exists());
    unsafe { libc::kill(pid, libc::SIGCONT) };
    let mut status = None;
    wait_until("troublemaker didn't finish", || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    assert_eq!(status.unwrap().code(), Some(0));
    assert!(dir.path().join("resumed").exists());
}

#[test]
fn says_what_it_waits_for() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(["--", "sh", "-c", "sleep 3 &"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("waiting for processes it left running (Ctrl-C stops them): ")
            && stderr.contains("(sleep)"),
        "{stderr}"
    );
}

/// A make is recognized whatever its program is called, even if it runs no
/// recipes, and asked for its rules.
#[test]
fn make_under_another_name() {
    let dir = tempfile::tempdir().unwrap();
    let make = Command::new("sh")
        .args(["-c", "command -v make"])
        .output()
        .unwrap();
    let make = String::from_utf8(make.stdout).unwrap();
    std::fs::copy(make.trim(), dir.path().join("mk")).unwrap();
    std::fs::write(dir.path().join("Makefile"), "all: ;\n").unwrap();
    let trace = dir.path().join("trace.jsonl");
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .arg("--save-trace")
        .arg(&trace)
        .args(["--", "./mk", "-s"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let trace = std::fs::read_to_string(&trace).unwrap();
    assert!(trace.contains(r#"{"event":"make_db","pid":1,"#), "{trace}");
}

/// System calls through the 32-bit ABI (`int $0x80`) are traced too.
#[test]
fn i386_system_calls() {
    // Skip where there's no C compiler, or the kernel lacks the ABI.
    let dir = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/abi32/abi.c");
    let program = dir.path().join("abi");
    let built = Command::new("cc")
        .args(["-O", "-no-pie", "-o"])
        .arg(&program)
        .arg(&source)
        .status();
    if !built.is_ok_and(|s| s.success()) {
        eprintln!("skipped: can't compile");
        return;
    }
    let supported = Command::new(&program)
        .args(["i386", "/dev/null"])
        .status()
        .unwrap();
    if supported.code() == Some(77) {
        eprintln!("skipped: no i386 system calls");
        return;
    }
    expect_races_of_kinds(
        "abi32",
        &[race("a", "c", &["a"])],
        Some(&["missing_dependency c -> a"]),
    );
}

/// Run troublemaker on a copy of `fixture`, through `wrapper` (a command
/// prefix) and with extra environment variables; return its exit code and
/// standard error.
fn run_wrapped(fixture: &str, wrapper: &[&str], env: &[(&str, &Path)]) -> (i32, String) {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("w");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(fixture),
        &work,
    );
    let bin = env!("CARGO_BIN_EXE_troublemaker");
    let (program, args) = match wrapper {
        [program, rest @ ..] => (*program, [rest, &[bin]].concat()),
        [] => (bin, vec![]),
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .args(["--", "make", "-s"])
        .current_dir(&work);
    for (key, value) in env {
        let value = dir.path().join(value);
        std::fs::create_dir_all(&value).unwrap();
        command.env(key, value);
    }
    let output = command.output().unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// MAKEFILES can't name a file whose path has a space.
#[test]
fn temporary_directory_with_a_space() {
    let (code, stderr) = run_wrapped("undeclared_input", &[], &[("TMPDIR", Path::new("t m p"))]);
    assert_eq!(code, 124, "{stderr}");
    assert!(stderr.contains("`c` fails to depend on `a`"), "{stderr}");
}

/// Container runtimes may deny `process_vm_readv`.
#[test]
fn without_process_vm_readv() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/deny_process_vm_readv.py");
    let (code, stderr) = run_wrapped(
        "undeclared_input",
        &["python3", script.to_str().unwrap()],
        &[],
    );
    assert_eq!(code, 124, "{stderr}");
    assert!(stderr.contains("`c` fails to depend on `a`"), "{stderr}");
}

/// Without make, nothing can be attributed; say so.
#[test]
fn warns_without_make() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(["--", "true"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no make read"), "{stderr}");
}

/// Run troublemaker with `args` in a fresh directory, failing if it takes
/// longer than 30 seconds.
fn run_with_deadline(dir: &Path, program: &str, args: &[&str]) -> std::process::ExitStatus {
    let mut child = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            panic!("{program} {args:?} hung");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn executing_a_fifo() {
    let dir = tempfile::tempdir().unwrap();
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fifo_exec"),
        dir.path(),
    );
    let bin = env!("CARGO_BIN_EXE_troublemaker");
    let status = run_with_deadline(dir.path(), bin, &["--", "make", "-s"]);
    assert_eq!(status.code(), Some(0));
}

/// Children that troublemaker inherited, and doesn't trace, aren't waited
/// for.
#[test]
fn inherited_children() {
    let dir = tempfile::tempdir().unwrap();
    let bin = env!("CARGO_BIN_EXE_troublemaker");
    let start = std::time::Instant::now();
    let script = format!("sleep 20 & exec {bin} -- true");
    let status = run_with_deadline(dir.path(), "sh", &["-c", &script]);
    assert!(status.success());
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
}

/// Copy a fixture and run troublemaker on it with extra environment
/// variables; return its standard error and the races it reported.
fn run_with_env(fixture: &str, env: &[(&str, &str)]) -> (String, Vec<Value>) {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join(fixture);
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(fixture),
        &work,
    );
    let report = dir.path().join("report.json");
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .arg("--json")
        .arg(&report)
        .args(["--", "make", "-s"])
        .envs(env.iter().copied())
        .current_dir(&work)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let json: Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
    (stderr, json["races"].as_array().unwrap().clone())
}

/// Make translates its database; troublemaker reads it in English.
#[test]
fn database_in_another_language() {
    let german = [("LANG", "en_US.UTF-8"), ("LANGUAGE", "de")];
    let help = Command::new("make")
        .arg("--help")
        .envs(german)
        .output()
        .unwrap();
    if !String::from_utf8_lossy(&help.stdout).contains("Optionen") {
        eprintln!("skipped: make has no German translation here");
        return;
    }
    let (stderr, races) = run_with_env("recipeless", &german);
    assert!(races.is_empty(), "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
}

/// A make run while the top one reads its makefiles: its races count, and
/// its database, printed again by the query, isn't shown.
#[test]
fn make_run_while_reading_makefiles() {
    expect_races_of_kinds(
        "shell_make",
        &[race("a", "c", &["gen/a"])],
        Some(&["missing_dependency c -> a"]),
    );
    let (stderr, _) = run_with_env("shell_make", &[]);
    assert!(!stderr.contains("# Files"), "{stderr}");
}

#[test]
fn extra_prerequisites() {
    expect_races("extra_prereqs", &[]);
}

/// With no `.SECONDEXPANSION`, a `$` in the database is part of a name.
#[test]
fn dollar_in_file_name() {
    expect_races("dollar_name", &[]);
}

/// Make 4.4 runs a `$(shell ...)` in prerequisites expanded a second time
/// as if in the target's recipe; that's not what the recipe had.
#[test]
fn shell_in_secondary_expansion() {
    expect_races("second_expansion_static", &[]);
}

/// A rule without a recipe, which nothing can build with, can't race.
#[test]
fn rule_without_recipe() {
    expect_races("rule_without_recipe", &[]);
}

/// A pattern rule with several targets made only what its own rule made.
#[test]
fn pattern_group_not_used() {
    expect_races_of_kinds(
        "pattern_not_used",
        &[race("lex.h", "main.o", &["lex.h"])],
        Some(&["missing_dependency main.o -> lex.h"]),
    );
}

/// Depending on a file by another name doesn't order a target after it.
#[test]
fn other_spelling_of_a_prerequisite() {
    for jobs in [1, 4] {
        let outcome = run("other_spelling", jobs, &[]);
        assert_eq!(
            outcome.races,
            [race("bar", "x", &["bar"]), race("bar", "y", &["bar"])]
        );
        assert_eq!(
            outcome.kinds,
            ["missing_dependency x -> bar", "missing_dependency y -> bar"]
        );
        // The report says why their prerequisites don't order them.
        assert_eq!(
            outcome.other_spellings,
            ["x -> $(CURDIR)/bar = bar", "y -> $(CURDIR)/bar = bar"]
        );
    }
}

/// A rule without a recipe of its own, which a prerequisite's recipe
/// updates (`config.h: stamp-h`), still makes the file.
#[test]
fn stamp_file() {
    expect_races_of_kinds(
        "stamp_header",
        &[race("config.h", "prog", &["config.h"])],
        Some(&["missing_dependency prog -> config.h"]),
    );
    expect_races_of_kinds(
        "stamp_ran",
        &[race("reader", "stamp", &["gen.h"])],
        Some(&["missing_dependency reader -> stamp"]),
    );
}

/// The database queries don't pass on `-B`, which would make them run a
/// makefile's rule again.
#[test]
fn always_make() {
    let mut logs = Vec::new();
    for traced in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        copy_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/always_make"),
            dir.path(),
        );
        let mut command = if traced {
            let mut c = Command::new(env!("CARGO_BIN_EXE_troublemaker"));
            c.args(["--", "make"]);
            c
        } else {
            Command::new("make")
        };
        let output = command
            .args(["-s", "-B", "-j2"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{stderr}");
        logs.push(std::fs::read_to_string(dir.path().join("log")).unwrap());
    }
    assert_eq!(logs[0], logs[1]);
}

/// Members of one archive, updated at once.
#[test]
fn archive_members() {
    expect_races(
        "archive_members",
        &[race("lib.a(a.o)", "lib.a(b.o)", &["lib.a"])],
    );
}

/// A sub-make that the makefile runs with `-j1` runs one recipe at a time,
/// but only in a parallel build does that mean the makefile chose it.
#[test]
fn serial_submake() {
    assert_eq!(run("serial_submake", 4, &[]).races, []);
    assert_eq!(
        run("serial_submake", 1, &[]).races,
        [race("x", "y", &["shared"])]
    );
}

/// Like make, the other target of a pattern rule for `sub/libfoo.a` is
/// `libsub/foo.so`, so make runs the recipe for `sub/libfoo.so` too, at the
/// same time.
#[test]
fn pattern_sibling_in_directory() {
    assert_eq!(
        run("pattern_sibling_dir", 4, &[]).races,
        [race(
            "sub/libfoo.a",
            "sub/libfoo.so",
            &["sub/libfoo.a", "sub/libfoo.so"]
        )]
    );
}

/// chmod modifies a file; mkfifo creates one.
#[test]
fn mode_change_and_fifo() {
    expect_races_of_kinds(
        "mode_change",
        &[
            race("f", "r", &["tool.sh"]),
            race("f", "w", &["tool.sh"]),
            race("p", "q", &["fifo"]),
            race("r", "w", &["tool.sh"]),
        ],
        Some(&[
            "modifies_existing f -> r",
            "unordered",
            "missing_dependency q -> p",
            "modifies_existing w -> r",
        ]),
    );
}

/// Makes whose makefile or directory is gone by the end of the build, like
/// configure's, aren't queried.
#[test]
fn configure_in_the_build() {
    let (stderr, races) = run_with_env("configure_make", &[]);
    assert!(races.is_empty(), "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
    assert!(!stderr.contains("No such file"), "{stderr}");
}

/// A saved trace has one copy of each distinct database.
#[test]
fn shared_database() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("w");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/shared_database"),
        &work,
    );
    let trace = dir.path().join("trace.jsonl");
    let bin = env!("CARGO_BIN_EXE_troublemaker");
    let first = Command::new(bin)
        .arg("--save-trace")
        .arg(&trace)
        .args(["--", "make", "-s"])
        .current_dir(&work)
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(0));
    let events: Vec<Value> = std::fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let count = |kind: &str| events.iter().filter(|e| e["event"] == kind).count();
    assert_eq!((count("make_db"), count("database")), (3, 2));
    let replayed = Command::new(bin)
        .arg("--replay")
        .arg(&trace)
        .output()
        .unwrap();
    assert_eq!(replayed.status.code(), Some(0));
    assert_eq!(first.stderr, replayed.stderr);
}

/// Run troublemaker with `args` in `dir`.
fn run_in(dir: &Path, args: &[&str]) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Run troublemaker on a copy of `fixture` with `args`.
fn run_on(fixture: &str, args: &[&str]) -> (i32, String) {
    let dir = tempfile::tempdir().unwrap();
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(fixture),
        dir.path(),
    );
    run_in(dir.path(), args)
}

/// Makes in one directory may update the same makefiles, so the queries for
/// their rules don't run at the same time.
#[test]
fn queries_in_one_directory() {
    let (code, stderr) = run_on("queries_same_directory", &["--", "make", "-s"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
}

/// A query doesn't wait for what it left running, which may hold its
/// output open.
#[test]
fn query_leaves_a_program_running() {
    let start = std::time::Instant::now();
    let (code, stderr) = run_on("query_leaves_helper", &["--", "make", "-s"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}

/// A target that ran, named like a directory it doesn't write, didn't race
/// with what looked at the directory.
#[test]
fn forced_target_named_like_a_directory() {
    expect_races("forced_directory", &[]);
}

/// A sub-make outside the root wasn't checked.
#[test]
fn warns_when_a_sub_make_runs_outside_root() {
    let dir = tempfile::tempdir().unwrap();
    for (name, makefile) in [
        ("project", "all:\n\t$(MAKE) -s -C ../dep\n"),
        ("dep", "all:\n\t@echo dep > out\n"),
    ] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
        std::fs::write(dir.path().join(name).join("Makefile"), makefile).unwrap();
    }
    let (code, stderr) = run_in(&dir.path().join("project"), &["--", "make", "-s"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("dep, outside the root"), "{stderr}");
}

/// Bad options are found before the build runs.
#[test]
fn bad_options_found_first() {
    for args in [
        &["--json", "missing/report.json"][..],
        &["--save-trace", "missing/trace"],
        &["--ignore", "["],
        &["--root", "missing"],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let args = [args, &["--", "touch", "ran"]].concat();
        let (code, stderr) = run_in(dir.path(), &args);
        assert_eq!(code, 125, "{args:?}: {stderr}");
        assert!(!dir.path().join("ran").exists(), "{args:?}");
    }
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["--bogus", "--", "true"][..],
        &["--root", ".", "--replay", "trace"],
        &[],
    ] {
        let (code, stderr) = run_in(dir.path(), args);
        assert_eq!(code, 125, "{args:?}: {stderr}");
    }
    assert_eq!(run_in(dir.path(), &["--help"]).0, 0);
    assert_eq!(run_in(dir.path(), &["--version"]).0, 0);
}

/// Failing to write one output doesn't keep troublemaker from writing the
/// others, but it does fail.
#[test]
fn failed_output() {
    let dir = tempfile::tempdir().unwrap();
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/undeclared_input"),
        dir.path(),
    );
    let (code, stderr) = run_in(
        dir.path(),
        &[
            "--save-trace",
            "/dev/full",
            "--json",
            "report.json",
            "--",
            "make",
            "-s",
        ],
    );
    assert_eq!(code, 125, "{stderr}");
    assert!(stderr.contains("writing /dev/full"), "{stderr}");
    assert!(stderr.contains("found 1 race"), "{stderr}");
    let json: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("report.json")).unwrap())
            .unwrap();
    assert_eq!(json["version"], 1);
    assert_eq!(
        json["root"].as_str().map(Path::new),
        Some(&*dir.path().canonicalize().unwrap())
    );
    assert_eq!(json["races"].as_array().unwrap().len(), 1);
}

/// A signal passed on to the build reaches each process once, not once for
/// each of its threads.
#[test]
fn signal_reaches_each_process_once() {
    use std::os::unix::process::ExitStatusExt;
    // Skip where there's no C compiler.
    let dir = tempfile::tempdir().unwrap();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/signal_threads/threads.c");
    let program = dir.path().join("threads");
    let built = Command::new("cc")
        .args(["-O", "-pthread", "-o"])
        .arg(&program)
        .arg(&source)
        .status();
    if !built.is_ok_and(|s| s.success()) {
        eprintln!("skipped: can't compile");
        return;
    }
    let child = Command::new(env!("CARGO_BIN_EXE_troublemaker"))
        .arg("--")
        .arg(&program)
        .current_dir(dir.path())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the program didn't start", || {
        dir.path().join("ready").exists()
    });
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.signal(), Some(libc::SIGTERM));
    let handled = std::fs::read_to_string(dir.path().join("handled")).unwrap();
    assert_eq!(handled, "x\n");
}

/// Renaming a symlink over another one changes where paths through it lead.
#[test]
fn symlink_renamed_over_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let trace = dir.path().join("trace");
    let script = "mkdir d1 d2; touch d1/x d2/x; ln -s d1 l; ln -s d2 l2; cat l/x; \
                  mv -T l2 l; rm l/x";
    let (_, stderr) = run_in(
        dir.path(),
        &[
            "--save-trace",
            trace.to_str().unwrap(),
            "--",
            "sh",
            "-c",
            script,
        ],
    );
    let root = dir.path().canonicalize().unwrap();
    let removed: Vec<String> = std::fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["op"] == "remove")
        .map(|event| event["path"].as_str().unwrap().to_owned())
        .collect();
    let expected = [root.join("l2"), root.join("d2/x")].map(|p| p.display().to_string());
    assert_eq!(removed, expected, "{stderr}");
}

/// A command that can't be run fails as it would with `env`, without a
/// report.
#[test]
fn command_that_cannot_run() {
    let dir = tempfile::tempdir().unwrap();
    for (command, code) in [("no-such-program", 127), ("/", 126)] {
        let (status, stderr) = run_in(dir.path(), &["--", command]);
        assert_eq!(status, code, "{stderr}");
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(
            stderr.starts_with(&format!("troublemaker: cannot run {command}: ")),
            "{stderr}"
        );
    }
}

/// The query for make's rules doesn't create its goal, even under `make -t`.
#[test]
fn touch_mode() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Makefile"), "out:\n\techo hi > out\n").unwrap();
    let (code, stderr) = run_in(dir.path(), &["--", "make", "-s", "-t"]);
    assert_eq!(code, 0, "{stderr}");
    let mut files: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    files.sort();
    assert_eq!(files, ["Makefile", "out"]);
}

/// The report says where each target's recipe is, or else names its make
/// by its main makefile.
#[test]
fn report_names_makefiles() {
    let (code, stderr) = run_on("recursive", &["--", "make", "-s"]);
    assert_eq!(code, 124, "{stderr}");
    assert!(
        stderr.contains("troublemaker: Makefile:5: race: `s2` fails to depend on `s1`"),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "sub1/out1: created by `s1` → `out1` in sub1/Makefile [sh]; \
             read by `s2` → `out2` in sub2/Makefile [cat]"
        ),
        "{stderr}"
    );
    // A make whose makefile is elsewhere, and a recipe in an included file.
    let (code, stderr) = run_on(
        "makefile_elsewhere",
        &["--undeclared-inputs", "--", "make", "-s"],
    );
    assert_eq!(code, 124, "{stderr}");
    assert!(
        stderr.contains(
            "troublemaker: scripts/Makefile.build (in directory .): race: \
             `drivers/foo/foo.o` fails to depend on `drivers/foo/gen.h`"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "troublemaker: scripts/Makefile.build (in directory .; recipe at drivers/foo/Kbuild:4): \
             undeclared input: `drivers/foo/bar.o` reads files"
        ),
        "{stderr}"
    );
}

/// Warnings about a make's rules name the directory it ran in, after `-C`.
#[test]
fn query_warning_names_the_directory() {
    let (code, stderr) = run_on("query_in_subdirectory", &["--", "make", "-s"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains("/sub failed"), "{stderr}");
}

/// A `CURDIR` that isn't absolute doesn't crash the report.
#[test]
fn relative_curdir() {
    let (code, stderr) = run_on("undeclared_input", &["--", "make", "-s", "CURDIR=rel"]);
    assert_eq!(code, 124, "{stderr}");
}
