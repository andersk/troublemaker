//! What troublemaker found, and how it's shown.

use crate::event::Op;
use serde::Serialize;
use std::fmt::Write;

/// The version of the JSON report's format, which changes whenever the
/// format does (in any way, until troublemaker 1.0).
pub const JSON_VERSION: u32 = 1;

/// The JSON report: the report, with what's needed to read it.
#[derive(Serialize)]
pub struct Json<'a> {
    pub version: u32,
    /// The root that paths are relative to.
    pub root: String,
    #[serde(flatten)]
    pub report: &'a Report,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub races: Vec<Race>,
    pub undeclared_inputs: Vec<UndeclaredInputs>,
}

impl Report {
    pub fn is_empty(&self) -> bool {
        self.races.is_empty() && self.undeclared_inputs.is_empty()
    }
}

/// Two targets that touch the same files but aren't ordered.
#[derive(Debug, Serialize)]
pub struct Race {
    /// The directory of the make that should order the targets.
    pub directory: String,
    /// Its main makefile, if known.
    pub makefile: Option<String>,
    pub targets: [String; 2],
    /// Where the targets' recipes are, when they're in the makefiles.
    pub recipes: [Option<RecipeLocation>; 2],
    /// What's wrong, when all the files agree on it.
    #[serde(flatten)]
    pub kind: RaceKind,
    pub files: Vec<RaceFile>,
    /// When one target depends on the other's file by another name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_spelling: Option<OtherSpelling>,
}

/// `target` depends, directly or not, on `prerequisite`, which names the
/// same file as `same_as`, a target of the other's rule. Make knows a file
/// only by the name it's given, so this doesn't order them.
#[derive(Debug, Serialize)]
pub struct OtherSpelling {
    pub target: String,
    pub prerequisite: String,
    pub same_as: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RaceKind {
    /// `target` reads files that `depends_on` creates during the build.
    MissingDependency { target: String, depends_on: String },
    /// `writer` modifies files that existed before the build and that
    /// `reader` reads. Probably `writer` shouldn't modify them at all.
    ModifiesExisting { writer: String, reader: String },
    /// Both write the same files, or the files disagree.
    Unordered,
}

#[derive(Debug, Serialize)]
pub struct RaceFile {
    pub path: String,
    /// Whether the file existed before the build started.
    pub existed_before: bool,
    /// The first access modifies the file; the second reads or modifies it.
    pub accesses: [AccessInfo; 2],
}

impl RaceFile {
    pub(crate) fn kind(&self) -> RaceKind {
        let [modify, other] = &self.accesses;
        if other.op.modifies() {
            RaceKind::Unordered
        } else if !modify.ran || (!self.existed_before && modify.op != Op::Remove) {
            RaceKind::MissingDependency {
                target: other.target.clone(),
                depends_on: modify.target.clone(),
            }
        } else if self.existed_before {
            RaceKind::ModifiesExisting {
                writer: modify.target.clone(),
                reader: other.target.clone(),
            }
        } else {
            RaceKind::Unordered
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AccessInfo {
    pub target: String,
    pub op: Op,
    /// When the access happened in recursive makes below `target`, the
    /// target each of them was running, outermost first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub via: Vec<Step>,
    pub program: String,
    /// False when the access didn't happen, but would have if the target
    /// had run: the file is the target's own output, and its rule didn't
    /// run (it was up to date, or the build stopped before it).
    pub ran: bool,
}

/// Where a recipe is: a makefile, relative to the root, and the line the
/// recipe starts on.
#[derive(Debug, Serialize)]
pub struct RecipeLocation {
    pub file: String,
    pub line: u32,
}

/// A target of a recursive make.
#[derive(Debug, Serialize)]
pub struct Step {
    pub directory: String,
    pub makefile: Option<String>,
    pub target: String,
    pub recipe: Option<RecipeLocation>,
}

/// Source files a target's recipe read without declaring them.
#[derive(Debug, Serialize)]
pub struct UndeclaredInputs {
    pub directory: String,
    pub makefile: Option<String>,
    pub target: String,
    pub recipe: Option<RecipeLocation>,
    pub files: Vec<String>,
}

/// Where a target is: its make's main makefile, with the line its recipe
/// starts on if it's there (`Makefile:12`). Then, if the make ran in
/// another directory than its makefile's (as with `make -f
/// scripts/Makefile.build`), that directory, and if the recipe is in
/// another file (included, say), where. Without a main makefile, the make's
/// directory.
fn location(directory: &str, makefile: Option<&str>, recipe: Option<&RecipeLocation>) -> String {
    let mut notes = Vec::new();
    let mut location = match makefile {
        Some(makefile) => {
            let makefile_directory = match std::path::Path::new(makefile).parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent.to_string_lossy(),
                _ => ".".into(),
            };
            if makefile_directory != directory {
                notes.push(format!("in directory {directory}"));
            }
            makefile.to_owned()
        }
        None if directory.ends_with('/') => directory.to_owned(),
        None => format!("{directory}/"),
    };
    match recipe {
        Some(recipe) if Some(recipe.file.as_str()) == makefile => {
            write!(location, ":{}", recipe.line).unwrap();
        }
        Some(recipe) => notes.push(format!("recipe at {}:{}", recipe.file, recipe.line)),
        None => {}
    }
    if !notes.is_empty() {
        write!(location, " ({})", notes.join("; ")).unwrap();
    }
    location
}

fn describe(access: &AccessInfo) -> String {
    if !access.ran {
        return format!("built by `{}`, which didn't run", access.target);
    }
    let mut s = format!("{} by `{}`", access.op.verb(), access.target);
    for step in &access.via {
        // Which make it was. Only the report's first line gives a recipe's
        // line, for the target to change.
        let location = location(&step.directory, step.makefile.as_deref(), None);
        write!(s, " → `{}` in {location}", step.target).unwrap();
    }
    if !access.program.is_empty() {
        write!(s, " [{}]", access.program).unwrap();
    }
    s
}

/// Format the report for people.
pub fn human(report: &Report) -> String {
    let mut out = String::new();
    for race in &report.races {
        let [a, b] = &race.targets;
        let summary = match &race.kind {
            RaceKind::MissingDependency { target, depends_on } => {
                format!("`{target}` fails to depend on `{depends_on}`")
            }
            RaceKind::ModifiesExisting { writer, reader } => {
                format!(
                    "`{writer}` modifies a file that `{reader}` reads, and neither depends on the other"
                )
            }
            RaceKind::Unordered => format!("neither `{a}` nor `{b}` depends on the other"),
        };
        // Where the first target named is.
        let first = match &race.kind {
            RaceKind::MissingDependency { target: first, .. }
            | RaceKind::ModifiesExisting { writer: first, .. } => first,
            RaceKind::Unordered => a,
        };
        let recipe = race.recipes[usize::from(first != a)].as_ref();
        let location = location(&race.directory, race.makefile.as_deref(), recipe);
        writeln!(out, "troublemaker: {location}: race: {summary}").unwrap();
        for file in &race.files {
            let [first, second] = &file.accesses;
            let existed = if file.existed_before
                && !matches!(race.kind, RaceKind::MissingDependency { .. })
            {
                " (existed before the build)"
            } else {
                ""
            };
            writeln!(
                out,
                "    {}{existed}: {}; {}",
                file.path,
                describe(first),
                describe(second)
            )
            .unwrap();
        }
        if let Some(other) = &race.other_spelling {
            writeln!(
                out,
                "    note: `{}` depends on `{}`, the same file as `{}`, but make treats them as different targets",
                other.target, other.prerequisite, other.same_as
            )
            .unwrap();
        }
    }
    for input in &report.undeclared_inputs {
        writeln!(
            out,
            "troublemaker: {}: undeclared input: `{}` reads files that are not among its prerequisites",
            location(
                &input.directory,
                input.makefile.as_deref(),
                input.recipe.as_ref()
            ),
            input.target
        )
        .unwrap();
        for file in &input.files {
            writeln!(out, "    {file}").unwrap();
        }
    }
    let races = report.races.len();
    let inputs = report.undeclared_inputs.len();
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    if races + inputs == 0 {
        writeln!(out, "troublemaker: no problems found").unwrap();
    } else {
        let mut parts = Vec::new();
        if races > 0 {
            parts.push(plural(races, "race"));
        }
        if inputs > 0 {
            parts.push(plural(inputs, "target") + " with undeclared inputs");
        }
        writeln!(out, "troublemaker: found {}", parts.join(" and ")).unwrap();
    }
    out
}
