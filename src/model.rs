//! The process tree, labels, and accesses, reconstructed from a trace.

use crate::event::{Database, Event, Exec, Labels, Op, Recipe};
use crate::makedb::{is_make_program, main_makefile};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Debug)]
pub(crate) struct Label {
    /// Empty for a make that a `$(shell ...)` ran while its parent make was
    /// reading its makefiles, before any recipe.
    pub(crate) target: String,
    pub(crate) curdir: String,
    /// Whether the make ran one recipe at a time (`-j1`). Unknown outside
    /// recipes.
    pub(crate) serial: Option<bool>,
}

pub(crate) struct Proc {
    pub(crate) parent: u64,
    /// The label snapshot currently in effect.
    pub(crate) snap: usize,
    /// Length of the parent's label stack when this process was created.
    pub(crate) spawn_parent_len: usize,
    pub(crate) is_make: bool,
    pub(crate) program: Rc<str>,
    /// Index of the last Exec event, for re-running make.
    pub(crate) last_exec: Option<usize>,
}

pub(crate) struct AccessRec {
    pub(crate) pid: u64,
    pub(crate) snap: usize,
    pub(crate) op: Op,
    pub(crate) path: Rc<str>,
    /// The program the process was running at the time.
    pub(crate) program: Rc<str>,
}

/// The process tree, labels, and accesses reconstructed from a trace.
pub struct Model {
    pub root: PathBuf,
    pub(crate) procs: HashMap<u64, Proc>,
    pub(crate) snaps: Vec<Vec<Label>>,
    /// For each snapshot, the level a make with those labels runs at.
    pub(crate) depths: Vec<usize>,
    pub(crate) accesses: Vec<AccessRec>,
    pub(crate) execs: Vec<(u64, usize)>,
    pub(crate) recipes: Vec<Recipe>,
    pub(crate) dbs: Vec<MakeRules>,
}

/// What `make -p` told us about one make process.
pub(crate) struct MakeRules {
    pub(crate) pid: u64,
    /// The goals on its command line, if any.
    pub(crate) goals: Vec<String>,
    pub(crate) database: Rc<Database>,
    /// Its main makefile, relative to its directory, if known.
    pub(crate) makefile: Option<String>,
}

impl MakeRules {
    /// The goals on its command line, or else its default goal.
    pub(crate) fn goals(&self) -> impl Iterator<Item = &str> {
        let default = self.database.default_goal.as_deref();
        let default = default.filter(|_| self.goals.is_empty());
        self.goals.iter().map(String::as_str).chain(default)
    }
}

/// The labels in a process's environment, and the level a make with that
/// environment runs at.
fn parse_labels(vars: &Labels) -> (Vec<Label>, usize) {
    let mut labels = Vec::new();
    for level in 0.. {
        let get = |name: &str| vars.get(&format!("TROUBLEMAKER_{level}_{name}"));
        let Some(target) = get("TARGET") else {
            break;
        };
        // Outside recipes (in a `$(shell ...)` while make reads its
        // makefiles), make 4.4 exports an empty target.
        labels.push(Label {
            target: clean_name(target),
            curdir: get("CURDIR").cloned().unwrap_or_default(),
            serial: get("JOBS")
                .filter(|j| !j.is_empty())
                .map(|j| j.split_whitespace().all(|w| w == "-j1")),
        });
    }
    while labels.last().is_some_and(|l| l.target.is_empty()) {
        labels.pop();
    }
    let depth = vars
        .get("TROUBLEMAKER_DEPTH")
        .map_or(labels.len(), |d| d.split_whitespace().count());
    (labels, depth)
}

pub(crate) fn clean_name(name: &str) -> String {
    let mut name = name;
    while let Some(rest) = name.strip_prefix("./") {
        name = rest;
    }
    name.to_owned()
}

impl Model {
    pub fn build(events: &[Event], root: &Path) -> Model {
        let mut model = Model {
            root: root.to_owned(),
            procs: HashMap::new(),
            snaps: vec![Vec::new()],
            depths: vec![0],
            accesses: Vec::with_capacity(
                events
                    .iter()
                    .filter(|e| matches!(e, Event::Access { .. }))
                    .count(),
            ),
            execs: Vec::new(),
            recipes: Vec::new(),
            dbs: Vec::new(),
        };
        // Most processes have the same labels as many others: the other
        // commands of the same recipe.
        let mut snap_ids: HashMap<&Labels, usize> = HashMap::new();
        let mut databases: HashMap<u32, &Rc<Database>> = HashMap::new();
        let unknown: Rc<str> = Rc::from("");
        for (index, event) in events.iter().enumerate() {
            match event {
                Event::Spawn { pid, parent } => {
                    let (snap, program) = model
                        .procs
                        .get(parent)
                        .map_or((0, unknown.clone()), |p| (p.snap, p.program.clone()));
                    model.procs.insert(
                        *pid,
                        Proc {
                            parent: *parent,
                            snap,
                            spawn_parent_len: model.snaps[snap].len(),
                            is_make: false,
                            program,
                            last_exec: None,
                        },
                    );
                }
                Event::Exec(exec) => {
                    let Exec {
                        pid,
                        path,
                        argv,
                        labels,
                        ..
                    } = &**exec;
                    model.relabel(&mut snap_ids, *pid, labels);
                    let Some(proc) = model.procs.get_mut(pid) else {
                        continue;
                    };
                    proc.program = Path::new(argv.first().unwrap_or(path))
                        .file_name()
                        .map_or(unknown.clone(), |n| Rc::from(n.to_string_lossy()));
                    proc.last_exec = Some(index);
                    if is_make_program(path) {
                        proc.is_make = true;
                    }
                    let snap = proc.snap;
                    model.execs.push((*pid, snap));
                }
                Event::Labels { pid, labels } => model.relabel(&mut snap_ids, *pid, labels),
                Event::Access { pid, op, path } => {
                    let (snap, program) = model
                        .procs
                        .get(pid)
                        .map_or((0, unknown.clone()), |p| (p.snap, p.program.clone()));
                    model.accesses.push(AccessRec {
                        pid: *pid,
                        snap,
                        op: *op,
                        path: path.clone(),
                        program,
                    });
                }
                Event::Make { pid } => {
                    if let Some(proc) = model.procs.get_mut(pid) {
                        proc.is_make = true;
                    }
                }
                Event::Recipe(recipe) => {
                    if let Some(proc) = model.procs.get_mut(&recipe.pid) {
                        proc.is_make = true;
                    }
                    model.recipes.push((**recipe).clone());
                }
                Event::Database { id, database } => {
                    databases.insert(*id, database);
                }
                Event::MakeDb(db) => {
                    if let Some(&database) = databases.get(&db.database) {
                        let argv = model
                            .procs
                            .get(&db.pid)
                            .and_then(|p| events.get(p.last_exec?))
                            .and_then(|event| match event {
                                Event::Exec(exec) => Some(&exec.argv[..]),
                                _ => None,
                            })
                            .unwrap_or_default();
                        model.dbs.push(MakeRules {
                            pid: db.pid,
                            goals: db.goals.clone(),
                            database: database.clone(),
                            makefile: main_makefile(argv, &database.makefiles),
                        });
                    }
                }
                Event::Header(_) | Event::Exit { .. } | Event::Resolved(_) => {}
            }
        }
        model
    }

    /// Give process `pid` the labels from its new environment. A process
    /// whose environment was scrubbed (env -i) keeps the ones it inherited.
    /// A process with more labels than its parent had is in a recipe of
    /// the parent, which is therefore a make.
    fn relabel<'e>(
        &mut self,
        snap_ids: &mut HashMap<&'e Labels, usize>,
        pid: u64,
        labels: &'e Labels,
    ) {
        let Some(proc) = self.procs.get_mut(&pid) else {
            return;
        };
        if !labels.is_empty() {
            proc.snap = *snap_ids.entry(labels).or_insert_with(|| {
                let (labels, depth) = parse_labels(labels);
                self.snaps.push(labels);
                self.depths.push(depth);
                self.snaps.len() - 1
            });
        }
        if self.snaps[proc.snap].len() > proc.spawn_parent_len {
            let parent = proc.parent;
            if let Some(parent) = self.procs.get_mut(&parent) {
                parent.is_make = true;
            }
        }
    }

    /// The make processes in the trace, with the index of their Exec event.
    pub fn make_processes(&self) -> Vec<(u64, usize)> {
        let mut makes: Vec<_> = self
            .procs
            .iter()
            .filter(|(_, p)| p.is_make)
            .filter_map(|(&pid, p)| Some((pid, p.last_exec?)))
            .collect();
        makes.sort_unstable();
        makes
    }
}
