//! The trace format: a sequence of events recorded while the build runs.
//!
//! A trace is self-contained, so it can be saved with `--save-trace` and
//! analyzed again later with `--replay`.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

pub const TRACE_VERSION: u32 = 1;

/// How a recipe touched a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    /// Opened for reading, executed, or checked with stat/access/readlink.
    /// For a directory created during the build, used in a path.
    Read,
    /// Looked up but not found.
    Probe,
    /// Not found while looking up something inside it, as a directory. Only
    /// creating a directory, or a symlink that may lead to one, could have
    /// changed that.
    ProbeDir,
    /// Created by opening, renaming, or linking onto a name that didn't
    /// exist, or by mknod.
    Create,
    /// A symlink created with symlink.
    Symlink,
    /// Opened for writing, truncated, renamed onto, or touched, when it
    /// already existed, or its mode or owner changed.
    Write,
    /// Unlinked, renamed away, or (for a directory) removed.
    Remove,
    /// A directory created with mkdir.
    Mkdir,
    /// Passed to mkdir, which found an existing directory. Recipes do this
    /// (`mkdir -p`) to make sure that a directory exists, whether or not
    /// another recipe has created it.
    MkdirExists,
    /// Found to be an existing directory by stat. Recipes do this to decide
    /// whether to create it (`test -d .libs || mkdir .libs`, in libtool),
    /// but also for other reasons (`cd obj`).
    DirExists,
}

impl Op {
    pub fn modifies(self) -> bool {
        matches!(
            self,
            Op::Create | Op::Symlink | Op::Write | Op::Remove | Op::Mkdir
        )
    }

    /// Whether an access with this op depends on whether a `modify` access
    /// came first.
    pub fn conflicts_with(self, modify: Op) -> bool {
        match self {
            Op::ProbeDir => matches!(modify, Op::Mkdir | Op::Symlink | Op::Remove),
            Op::MkdirExists => false,
            _ => true,
        }
    }

    /// Whether this makes sure that a directory exists.
    pub fn makes_dir(self) -> bool {
        matches!(self, Op::Mkdir | Op::MkdirExists)
    }

    pub fn verb(self) -> &'static str {
        match self {
            Op::Read => "read",
            Op::Probe => "looked for (not found)",
            Op::ProbeDir => "looked in (not found)",
            Op::Create | Op::Symlink | Op::Mkdir => "created",
            Op::Write => "written",
            Op::Remove => "removed",
            Op::MkdirExists | Op::DirExists => "found existing",
        }
    }
}

/// One rule from a make database (`make -p`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rule {
    pub target: String,
    pub prereqs: Vec<String>,
    pub order_only: Vec<String>,
    /// The other targets of the same rule (grouped or pattern rules).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also_makes: Vec<String>,
    /// Whether the rule has a recipe of its own, rather than one that make
    /// would find with an implicit rule.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recipe: bool,
    /// Where its recipe is, if it has one in the makefiles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
}

/// A line in a makefile.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Location {
    /// The makefile, as make names it.
    pub file: String,
    pub line: u32,
}

/// A pattern rule with a recipe, such as `%.tab.c %.tab.h: %.y`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Pattern {
    /// Its targets. One run of its recipe makes all of them.
    pub targets: Vec<String>,
    /// Its normal prerequisites.
    pub prereqs: Vec<String>,
}

/// What `make -p` told us about a make. Many makes often share one: the
/// same makefile run again for different goals.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Database {
    pub curdir: Option<String>,
    /// `MAKEFILE_LIST`: the makefiles it read.
    pub makefiles: Vec<String>,
    /// `.DEFAULT_GOAL`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_goal: Option<String>,
    /// Its version, such as `4.4.1`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub rules: Vec<Rule>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub patterns: Vec<Pattern>,
}

/// Process ids in a trace are assigned by the tracer and never reused, unlike
/// kernel pids. The command itself is process 1; its parent is process 0.
///
/// Accesses make up nearly all of a trace, so the other kinds of event are
/// boxed to keep them from making every event bigger.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Header(Box<Header>),
    /// A new process or thread was created.
    Spawn {
        pid: u64,
        parent: u64,
    },
    Exec(Box<Exec>),
    /// The process tried to execve a program that wasn't found, with these
    /// labels in the environment it gave it. What it looked for belongs to
    /// that program.
    Labels {
        pid: u64,
        labels: Rc<Labels>,
    },
    /// A file under the root was accessed. Directories are not recorded.
    Access {
        pid: u64,
        op: Op,
        path: Rc<str>,
    },
    /// The process read our makefile snippet, so it's a make.
    Make {
        pid: u64,
    },
    Recipe(Box<Recipe>),
    /// A make database, which `make_db` events that come after it refer
    /// to by `id`. Each one appears once.
    Database {
        id: u32,
        #[serde(flatten)]
        database: Rc<Database>,
    },
    MakeDb(Box<MakeDb>),
    /// The command finished with this raw wait status.
    Exit {
        status: i32,
    },
    Resolved(Box<Resolved>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Header {
    pub version: u32,
    pub root: String,
    pub command: Vec<String>,
}

/// The `TROUBLEMAKER_*` variables from a process's environment.
pub type Labels = BTreeMap<String, String>;

/// A process called execve successfully.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Exec {
    pub pid: u64,
    pub path: String,
    pub argv: Vec<String>,
    pub cwd: String,
    pub labels: Rc<Labels>,
}

/// The make process `pid` started a recipe, with these prerequisites
/// (`$^` and `$|`) as it knew them then.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Recipe {
    pub pid: u64,
    pub target: String,
    /// `$*`: for a pattern rule, the part of the target that `%` matched.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stem: String,
    pub prereqs: Vec<String>,
    pub order_only: Vec<String>,
}

/// The rules of the make process `pid`, from `make -p`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MakeDb {
    pub pid: u64,
    /// The goals on its command line, if any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub goals: Vec<String>,
    /// The `id` of its `database` event.
    pub database: u32,
}

/// A directory named in a makefile, and its real path, which differs (it's
/// reached through a symlink). Saved after the other events, for
/// [`crate::paths::Resolver::replay`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Resolved {
    pub dir: String,
    pub real: String,
}

/// Shares one copy of each path and label set, which recur in many events.
#[derive(Default)]
pub struct Interner {
    paths: HashSet<Rc<str>>,
    labels: HashSet<Rc<Labels>>,
}

impl Interner {
    pub fn path(&mut self, path: &str) -> Rc<str> {
        if let Some(shared) = self.paths.get(path) {
            return shared.clone();
        }
        let shared: Rc<str> = path.into();
        self.paths.insert(shared.clone());
        shared
    }

    pub fn labels(&mut self, labels: Labels) -> Rc<Labels> {
        if let Some(shared) = self.labels.get(&labels) {
            return shared.clone();
        }
        let shared = Rc::new(labels);
        self.labels.insert(shared.clone());
        shared
    }

    /// Share the strings of an event read from a saved trace.
    pub fn event(&mut self, event: Event) -> Event {
        match event {
            Event::Access { pid, op, path } => Event::Access {
                pid,
                op,
                path: self.path(&path),
            },
            Event::Exec(mut exec) => {
                exec.labels = self.labels(Rc::unwrap_or_clone(exec.labels));
                Event::Exec(exec)
            }
            Event::Labels { pid, labels } => Event::Labels {
                pid,
                labels: self.labels(Rc::unwrap_or_clone(labels)),
            },
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Boxing the rare events keeps the common ones small.
    #[test]
    fn events_are_small() {
        assert!(size_of::<Event>() <= 32, "{}", size_of::<Event>());
    }

    /// The format of a saved trace, which boxing doesn't change.
    #[test]
    fn trace_format() {
        let events = [
            r#"{"event":"spawn","pid":2,"parent":1}"#,
            r#"{"event":"exec","pid":2,"path":"/bin/sh","argv":["sh"],"cwd":"/src","labels":{"TROUBLEMAKER_0_TARGET":"a"}}"#,
            r#"{"event":"access","pid":2,"op":"read","path":"/src/a.c"}"#,
            r#"{"event":"make","pid":1}"#,
            r#"{"event":"labels","pid":2,"labels":{"TROUBLEMAKER_0_TARGET":"b"}}"#,
            r#"{"event":"recipe","pid":1,"target":"a.o","stem":"a","prereqs":["a.c","x,y"],"order_only":["obj"]}"#,
            r#"{"event":"database","id":0,"curdir":"/src","makefiles":[],"default_goal":"all","rules":[{"target":"a","prereqs":["a.c"],"order_only":[],"recipe":true}],"patterns":[{"targets":["%.c","%.h"],"prereqs":["%.y"]}]}"#,
            r#"{"event":"make_db","pid":1,"goals":["a"],"database":0}"#,
            r#"{"event":"exit","status":0}"#,
            r#"{"event":"resolved","dir":"/src/lnk","real":"/src/real"}"#,
        ];
        for json in events {
            let event: Event = serde_json::from_str(json).unwrap();
            assert_eq!(serde_json::to_string(&event).unwrap(), json);
        }
    }
}
