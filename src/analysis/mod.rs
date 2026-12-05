//! Decide, from a trace, which file accesses the makefiles fail to order.
//!
//! Every process carries a *label stack*: one (make invocation, target)
//! pair per level of recursive make, taken from the `TROUBLEMAKER_<level>_*`
//! variables that our injected makefile exports into each recipe. Two
//! accesses to the same file conflict if at least one of them modifies it.
//! For a conflicting pair, find the first level where their stacks differ.
//! If they are in different targets of the same make there, that make must
//! order them: one target must depend on the other (or on the file itself),
//! directly or transitively. If it doesn't, the build has a race.
//!
//! A make invocation is identified by the make process itself: the nearest
//! ancestor whose children have longer label stacks than it does.

mod graph;

use crate::event::Op;
use crate::model::Model;
use crate::paths::{Resolver, display, lexical_normalize};
use crate::report::{
    AccessInfo, OtherSpelling, Race, RaceFile, RaceKind, RecipeLocation, Report, Step,
    UndeclaredInputs,
};
use globset::GlobSet;
use graph::{Graph, pattern_matches};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map, hash_map};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub struct Options {
    pub undeclared_inputs: bool,
    pub ignore: GlobSet,
}

/// One make invocation: the trace pid of the make process, or, if we
/// couldn't find it, the directory it ran in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Instance {
    Make(u64),
    Dir(String),
}

/// Everything a target transitively depends on, as sorted node ids.
#[derive(Default)]
struct Closure {
    /// Reachable through normal and order-only prerequisites.
    names: Box<[u32]>,
    /// Reachable through normal prerequisites only.
    inputs: Box<[u32]>,
    /// The target itself and the other targets of the same rule, whose
    /// files its rule produces.
    outputs: Vec<u32>,
}

type Stack = Vec<(Instance, String)>;

/// What the `.WAIT`s in one rule order. Make finishes the prerequisites
/// before each `.WAIT`, and what they need, before it starts those after
/// it, and what they need, except for what the goals need otherwise.
struct Wait {
    /// For each node that the rule's prerequisites need, directly or not:
    /// the first group of them that needs it, which make finishes it for by
    /// the `.WAIT` after that group; and how many `.WAIT`s make waits for
    /// before it may start the node.
    order: HashMap<u32, (usize, usize)>,
}

impl Wait {
    /// What the `.WAIT`s in `target`'s rule order, given its prerequisites
    /// in the `groups` that they separate.
    ///
    /// A node waits for each `.WAIT` before the first group that needs it,
    /// unless the goals need it other than through the groups after the
    /// first `.WAIT`. (Other than through the groups after a later `.WAIT`
    /// adds only what a group before that `.WAIT` needs, which doesn't wait
    /// for it anyway.)
    fn new(graph: &Graph, target: u32, groups: &[Vec<u32>]) -> Wait {
        let mut first = HashMap::new();
        for (i, group) in groups.iter().enumerate() {
            let mut todo = group.clone();
            while let Some(id) = todo.pop() {
                if let hash_map::Entry::Vacant(entry) = first.entry(id) {
                    entry.insert(i);
                    todo.extend(graph.siblings(id).chain(graph.prereqs(id, true)));
                }
            }
        }
        let after_first: HashSet<u32> = groups.iter().skip(1).flatten().copied().collect();
        let mut free = HashSet::new();
        let mut todo: Vec<u32> = graph.goals.iter().copied().collect();
        while let Some(id) = todo.pop() {
            if free.insert(id) {
                let prereqs = graph
                    .prereqs(id, true)
                    .filter(|p| id != target || !after_first.contains(p));
                todo.extend(prereqs.chain(graph.siblings(id)));
            }
        }
        let order = first
            .into_iter()
            .map(|(id, group)| {
                let waits_for = if free.contains(&id) { 0 } else { group };
                (id, (group, waits_for))
            })
            .collect();
        Wait { order }
    }

    /// Whether make finishes `x` before it starts `y`.
    fn orders(&self, x: u32, y: u32) -> bool {
        match (self.order.get(&x), self.order.get(&y)) {
            (Some(&(finished_by, _)), Some(&(_, waits_for))) => finished_by < waits_for,
            _ => false,
        }
    }
}

struct Analyzer<'a> {
    model: &'a Model,
    instances: HashMap<(u64, usize), Instance>,
    graphs: HashMap<Instance, Graph>,
    closures: HashMap<(Instance, u32), Rc<Closure>>,
    needed: HashMap<Instance, HashSet<u32>>,
    waits: HashMap<Instance, Rc<[Wait]>>,
    stack_ids: HashMap<Stack, usize>,
    stacks: Vec<Stack>,
    stack_of: HashMap<(u64, usize), usize>,
}

impl<'a> Analyzer<'a> {
    fn new(model: &'a Model, resolver: &mut Resolver) -> Self {
        let mut analyzer = Analyzer {
            model,
            instances: HashMap::new(),
            graphs: HashMap::new(),
            closures: HashMap::new(),
            needed: HashMap::new(),
            waits: HashMap::new(),
            stack_ids: HashMap::new(),
            stacks: Vec::new(),
            stack_of: HashMap::new(),
        };
        let pairs: BTreeSet<(u64, usize)> = model
            .execs
            .iter()
            .copied()
            .chain(model.accesses.iter().map(|a| (a.pid, a.snap)))
            .collect();
        for (pid, snap) in pairs {
            let labels = &model.snaps[snap];
            for (level, label) in labels.iter().enumerate() {
                let instance = analyzer.instance(pid, level, &label.curdir);
                let graph = analyzer.graphs.entry(instance).or_default();
                graph.curdir.get_or_insert_with(|| label.curdir.clone());
                let target = graph.id(&label.target);
                graph.ran.insert(target);
                graph.executed.insert(target);
                // A make run with `-j1` inside a parallel one: the makefiles
                // chose to run it one recipe at a time. (Whoever ran the
                // outermost make may only have wanted to see its output in
                // order, and its races are still reported.)
                if label.serial == Some(true)
                    && labels[..level].iter().any(|l| l.serial == Some(false))
                {
                    graph.serial = true;
                }
            }
        }
        graph::add_rules(&mut analyzer.graphs, model, resolver);
        analyzer
    }

    /// The make invocation that ran the level-`level` recipe containing `pid`.
    fn instance(&mut self, pid: u64, level: usize, curdir: &str) -> Instance {
        if let Some(instance) = self.instances.get(&(pid, level)) {
            return instance.clone();
        }
        let procs = &self.model.procs;
        let mut ancestor = procs.get(&pid).map_or(0, |p| p.parent);
        let mut found = Instance::Dir(curdir.to_owned());
        while let Some(proc) = procs.get(&ancestor) {
            if proc.is_make && self.model.depths[proc.snap] == level {
                found = Instance::Make(ancestor);
                break;
            }
            if ancestor == proc.parent {
                break;
            }
            ancestor = proc.parent;
        }
        self.instances.insert((pid, level), found.clone());
        found
    }

    /// Whether a process is part of a recipe, as opposed to a make process
    /// or something a make ran with `$(shell ...)`. A recipe's processes
    /// have one more label than the make that runs them.
    fn in_recipe(&self, pid: u64, snap: usize) -> bool {
        let procs = &self.model.procs;
        let Some(proc) = procs.get(&pid) else {
            return true;
        };
        if proc.is_make {
            return false;
        }
        let len = self.model.snaps[snap].len();
        let mut ancestor = proc.parent;
        while let Some(proc) = procs.get(&ancestor) {
            if proc.is_make {
                return self.model.depths[proc.snap] < len;
            }
            if ancestor == proc.parent {
                break;
            }
            ancestor = proc.parent;
        }
        true
    }

    fn stack(&mut self, pid: u64, snap: usize) -> usize {
        if let Some(&id) = self.stack_of.get(&(pid, snap)) {
            return id;
        }
        let labels = &self.model.snaps[snap];
        let mut stack = Vec::with_capacity(labels.len());
        for (level, label) in labels.iter().enumerate() {
            let instance = self.instance(pid, level, &label.curdir);
            stack.push((instance, label.target.clone()));
        }
        let next = self.stacks.len();
        let id = *self.stack_ids.entry(stack.clone()).or_insert(next);
        if id == next {
            self.stacks.push(stack);
        }
        self.stack_of.insert((pid, snap), id);
        id
    }

    fn curdir(&self, instance: &Instance) -> String {
        match (
            self.graphs.get(instance).and_then(|g| g.curdir.clone()),
            instance,
        ) {
            (Some(dir), _) => dir,
            (None, Instance::Dir(dir)) => dir.clone(),
            (None, Instance::Make(_)) => String::new(),
        }
    }

    /// The main makefile of `instance`, relative to the root, if known.
    fn makefile(&self, instance: &Instance) -> Option<String> {
        let makefile = self.graphs.get(instance)?.makefile.as_ref()?;
        Some(display(&self.path(instance, makefile)?, &self.model.root))
    }

    /// Where the recipe for `target` in `instance` is, relative to the
    /// root, if it's in the makefiles.
    fn recipe(&self, instance: &Instance, target: &str) -> Option<RecipeLocation> {
        let graph = self.graphs.get(instance)?;
        let location = graph.locations.get(graph.ids.get(target)?)?;
        Some(RecipeLocation {
            file: display(&self.path(instance, &location.file)?, &self.model.root),
            line: location.line,
        })
    }

    /// The absolute path of a makefile that `instance` names, if it has one
    /// (`make CURDIR=rel` doesn't).
    fn path(&self, instance: &Instance, file: &str) -> Option<String> {
        let path = Path::new(&self.curdir(instance)).join(file);
        path.is_absolute()
            .then(|| lexical_normalize(&path).to_string_lossy().into_owned())
    }

    fn closure(&mut self, instance: &Instance, target: &str) -> Rc<Closure> {
        let Some(graph) = self.graphs.get(instance) else {
            return Rc::default();
        };
        let Some(&id) = graph.ids.get(target) else {
            return Rc::default();
        };
        self.closures
            .entry((instance.clone(), id))
            .or_insert_with(|| {
                Rc::new(Closure {
                    names: graph.reach(id, true),
                    inputs: graph.reach(id, false),
                    outputs: std::iter::once(id)
                        .chain(graph.also_makes.get(&id).into_iter().flatten().copied())
                        .collect(),
                })
            })
            .clone()
    }

    /// If the two stacks' accesses to `path` are unordered, the level at
    /// which they diverge.
    fn unordered(&mut self, a: usize, b: usize) -> Option<usize> {
        let (sa, sb) = (self.stacks[a].clone(), self.stacks[b].clone());
        for (level, ((ia, ta), (ib, tb))) in sa.iter().zip(&sb).enumerate() {
            if ia != ib {
                // Different makes run in sequence by one recipe.
                return None;
            }
            if ta != tb {
                // An empty target is a make run while this one read its
                // makefiles, before any recipe.
                let ordered = ta.is_empty() || tb.is_empty() || self.ordered(ia, ta, tb);
                return (!ordered).then_some(level);
            }
        }
        // One is nested inside the other's recipe.
        None
    }

    /// Whether make runs `b`'s access after `a`'s: `b`'s target depends on
    /// `a`'s where they diverge. Accesses in nested recipes, or in makes
    /// that one recipe runs in sequence, count as ordered, as in
    /// `unordered`.
    fn after(&mut self, b: usize, a: usize) -> bool {
        let (sa, sb) = (self.stacks[a].clone(), self.stacks[b].clone());
        for ((ia, ta), (ib, tb)) in sa.iter().zip(&sb) {
            if ia != ib {
                return true;
            }
            if ta != tb {
                if ta.is_empty() || tb.is_empty() {
                    return ta.is_empty();
                }
                let closure = self.closure(ib, tb);
                let depends = self
                    .graphs
                    .get(ib)
                    .and_then(|graph| graph.ids.get(ta))
                    .is_some_and(|id| closure.names.binary_search(id).is_ok());
                return depends || self.sequenced(ib, ta, tb);
            }
        }
        true
    }

    /// Whether this build needed `target`: it ran or is a goal, or
    /// something that is depends on it. Other targets' rules may exist
    /// without ever being meant to run, like replacement headers that
    /// configure didn't select.
    fn is_needed(&mut self, instance: &Instance, target: u32) -> bool {
        if !self.needed.contains_key(instance) {
            let mut needed = HashSet::new();
            if let Some(graph) = self.graphs.get(instance) {
                let mut todo: Vec<u32> = graph.ran.iter().copied().collect();
                while let Some(id) = todo.pop() {
                    if needed.insert(id)
                        && let Some((prereqs, order_only)) = graph.rules.get(&id)
                    {
                        todo.extend(prereqs.iter().chain(order_only));
                    }
                }
            }
            self.needed.insert(instance.clone(), needed);
        }
        self.needed[instance].contains(&target)
    }

    /// Whether make guarantees that targets `a` and `b` don't run at the
    /// same time and always run in the same order: one depends on the other
    /// (or on another target of its rule), or something else sequences
    /// them. Make only knows a file by the name it's given, so depending on
    /// `/abs/bar` doesn't order a target after the rule for `bar`.
    fn ordered(&mut self, instance: &Instance, a: &str, b: &str) -> bool {
        let (ca, cb) = (self.closure(instance, a), self.closure(instance, b));
        let Some(graph) = self.graphs.get(instance) else {
            return false;
        };
        let reaches = |c: &Closure, name: &str| {
            graph
                .ids
                .get(name)
                .is_some_and(|id| c.names.binary_search(id).is_ok())
        };
        reaches(&ca, b)
            || reaches(&cb, a)
            || self.sequenced(instance, a, b)
            || self.sequenced(instance, b, a)
    }

    /// If `a` depends, directly or not, on a name for the file of `b` (or of
    /// another target of its rule) other than the names of those targets:
    /// that name, and the name of the target.
    fn other_spelling(
        &mut self,
        instance: &Instance,
        a: &str,
        b: &str,
    ) -> Option<(String, String)> {
        let (ca, cb) = (self.closure(instance, a), self.closure(instance, b));
        let graph = self.graphs.get(instance)?;
        cb.outputs.iter().find_map(|&out| {
            let path = graph.paths[out as usize].as_ref()?;
            let other =
                graph.by_path.get(path)?.iter().find(|&&id| {
                    !cb.outputs.contains(&id) && ca.names.binary_search(&id).is_ok()
                })?;
            Some((
                graph.names[*other as usize].clone(),
                graph.names[out as usize].clone(),
            ))
        })
    }

    /// Whether make finishes `x` before starting `y` for a reason other
    /// than dependencies: `x` is a makefile (or something one depends on)
    /// and `y` isn't, a `.WAIT` separates them, or `.NOTPARALLEL` runs
    /// recipes one at a time (in an order that doesn't depend on timing).
    fn sequenced(&mut self, instance: &Instance, x: &str, y: &str) -> bool {
        let Some(graph) = self.graphs.get(instance) else {
            return false;
        };
        let (Some(&x), Some(&y)) = (graph.ids.get(x), graph.ids.get(y)) else {
            return false;
        };
        if graph.serial || (graph.remade.contains(&x) && !graph.remade.contains(&y)) {
            return true;
        }
        let waits = self.waits(instance);
        waits.iter().any(|wait| wait.orders(x, y))
    }

    /// What each needed `.WAIT` in `instance` orders.
    fn waits(&mut self, instance: &Instance) -> Rc<[Wait]> {
        if let Some(waits) = self.waits.get(instance) {
            return waits.clone();
        }
        let graph_waits = self.graphs[instance].waits.clone();
        let mut waits = Vec::new();
        for (target, groups) in graph_waits {
            if self.is_needed(instance, target) {
                waits.push(Wait::new(&self.graphs[instance], target, &groups));
            }
        }
        let waits: Rc<[Wait]> = waits.into();
        self.waits.insert(instance.clone(), waits.clone());
        waits
    }

    /// Whether make has a recipe that didn't run but could update `target`:
    /// its own, a pattern rule's that could match, or one of its
    /// prerequisites' (as with `config.h: stamp-h`, where the recipe for
    /// `stamp-h` writes `config.h`). Rules without any, like the `foo.h:`
    /// lines that `gcc -MP` writes, only add prerequisites. Recipes that
    /// ran, but didn't write the file (`lib: FORCE ; $(MAKE) -C lib`, where
    /// `lib` is a directory), are compared with the reader as they ran.
    fn could_build(&mut self, instance: &Instance, target: u32) -> bool {
        let Some(graph) = self.graphs.get(instance) else {
            return false;
        };
        let name = graph.names[target as usize].clone();
        let closure = self.closure(instance, &name);
        let graph = &self.graphs[instance];
        std::iter::once(&target)
            .chain(closure.inputs.iter())
            .any(|&id| {
                !graph.executed.contains(&id)
                    && (graph.has_recipe.contains(&id)
                        || graph
                            .patterns
                            .iter()
                            .any(|p| pattern_matches(p, &graph.names[id as usize])))
            })
    }

    /// Whether `target` declares `path` as a prerequisite, directly or not.
    fn declares_input(&mut self, instance: &Instance, target: &str, path: &Path) -> bool {
        let closure = self.closure(instance, target);
        self.graphs
            .get(instance)
            .is_some_and(|graph| graph.has_file(&closure.inputs, path))
    }

    fn access_info(&self, stack: usize, level: usize, op: Op, program: &str) -> AccessInfo {
        let stack = &self.stacks[stack];
        let via = stack[level + 1..]
            .iter()
            .map(|(instance, target)| Step {
                directory: display(&self.curdir(instance), &self.model.root),
                makefile: self.makefile(instance),
                recipe: self.recipe(instance, target),
                target: target.clone(),
            })
            .collect();
        AccessInfo {
            target: stack[level].1.clone(),
            op,
            via,
            program: program.to_owned(),
            ran: true,
        }
    }
}

/// Find the races in `model`. `resolver` finds the files that names in
/// makefiles refer to.
pub fn analyze(model: &Model, options: &Options, resolver: &mut Resolver) -> Report {
    let mut analyzer = Analyzer::new(model, resolver);
    let root = &model.root;
    let ignored = |path: &str| {
        let rel = Path::new(path)
            .strip_prefix(root)
            .unwrap_or(Path::new(path));
        options.ignore.is_match(rel) || options.ignore.is_match(path)
    };

    // Distinct (stack, read-or-modify) accesses for each file.
    // The last field says whether the access came from a recipe, rather
    // than from make itself or a `$(shell ...)` it ran while parsing.
    let mut by_path: BTreeMap<&str, Vec<(usize, Op, &str, bool)>> = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut generated = HashSet::new();
    // Whether each file existed before the build, judging by the first
    // access to it (make itself stats most targets before building them).
    let mut existed_before = HashMap::new();
    // The directories each stack ran mkdir on. It needs no other target to
    // create them.
    let mut ensured: HashMap<&str, BTreeSet<usize>> = HashMap::new();
    // The directories each stack found with stat, and those it looked for
    // and didn't find (with the process that looked).
    let mut found: HashMap<&str, BTreeSet<usize>> = HashMap::new();
    let mut missed: HashMap<&str, BTreeSet<(usize, u64)>> = HashMap::new();
    // The processes that ran mkdir on each directory.
    let mut made_by: HashMap<&str, HashSet<u64>> = HashMap::new();
    for access in &model.accesses {
        existed_before.entry(&*access.path).or_insert(matches!(
            access.op,
            Op::Read | Op::Write | Op::Remove | Op::MkdirExists | Op::DirExists
        ));
        if access.op.modifies() {
            generated.insert(&*access.path);
        }
        if model.snaps[access.snap].is_empty() || ignored(&access.path) {
            continue;
        }
        let stack = analyzer.stack(access.pid, access.snap);
        if access.op.makes_dir() {
            ensured.entry(&*access.path).or_default().insert(stack);
            made_by.entry(&*access.path).or_default().insert(access.pid);
        }
        match access.op {
            Op::DirExists => found.entry(&*access.path).or_default().insert(stack),
            Op::Probe => missed
                .entry(&*access.path)
                .or_default()
                .insert((stack, access.pid)),
            _ => false,
        };
        let in_recipe = analyzer.in_recipe(access.pid, access.snap);
        if seen.insert((&*access.path, stack, access.op.modifies(), in_recipe)) {
            by_path.entry(&access.path).or_default().push((
                stack,
                access.op,
                &access.program,
                in_recipe,
            ));
        }
    }

    // A directory's creator that looked for it first (`test -d .libs ||
    // mkdir .libs`) shows the idiom its makefile uses: then the targets
    // that found it with stat would have created it too. A mkdir that
    // looks before creating (uutils's does) doesn't count.
    for (&path, stacks) in &found {
        let looked_first = |&(stack, pid): &(usize, u64)| {
            ensured.get(path).is_some_and(|e| e.contains(&stack))
                && !made_by.get(path).is_some_and(|m| m.contains(&pid))
        };
        if missed.get(path).is_some_and(|m| m.iter().any(looked_first))
            && let Some(ensurers) = ensured.get_mut(path)
        {
            ensurers.extend(stacks);
        }
    }

    // Races, grouped by the pair of targets.
    type RaceKey = (String, String, String);
    let mut races: BTreeMap<RaceKey, (Instance, BTreeMap<String, RaceFile>)> = BTreeMap::new();
    for (&path, entries) in &by_path {
        for (i, &(sm, om, pm, _)) in entries.iter().enumerate() {
            if !om.modifies() {
                continue;
            }
            for (j, &(so, oo, po, _)) in entries.iter().enumerate() {
                if i == j
                    || (oo.modifies() && j < i)
                    || sm == so
                    || !oo.conflicts_with(om)
                    || (!oo.modifies() && ensured.get(path).is_some_and(|e| e.contains(&so)))
                {
                    continue;
                }
                let Some(level) = analyzer.unordered(sm, so) else {
                    continue;
                };
                // A directory needs to exist, not to have been made by any
                // one target: coming after any target that made sure it
                // exists is enough.
                if om == Op::Mkdir
                    && !oo.modifies()
                    && let Some(ensurers) = ensured.get(path)
                    && ensurers.iter().any(|&e| e != sm && analyzer.after(so, e))
                {
                    continue;
                }
                let first = analyzer.access_info(sm, level, om, pm);
                let second = analyzer.access_info(so, level, oo, po);
                let instance = analyzer.stacks[sm][level].0.clone();
                let directory = display(&analyzer.curdir(&instance), root);
                let (t1, t2) = if first.target <= second.target {
                    (first.target.clone(), second.target.clone())
                } else {
                    (second.target.clone(), first.target.clone())
                };
                let file = RaceFile {
                    path: display(path, root),
                    existed_before: existed_before[path],
                    accesses: [first, second],
                };
                let files = &mut races
                    .entry((directory, t1, t2))
                    .or_insert_with(|| (instance, BTreeMap::new()))
                    .1;
                // If both targets modify the file, say so, rather than
                // that one reads what the other writes.
                match files.entry(file.path.clone()) {
                    btree_map::Entry::Vacant(entry) => {
                        entry.insert(file);
                    }
                    btree_map::Entry::Occupied(mut entry) => {
                        if oo.modifies() && !entry.get().accesses[1].op.modifies() {
                            entry.insert(file);
                        }
                    }
                }
            }
        }
    }
    // Recipes that read a file their own make knows how to build, without
    // depending on it. This catches races whose writer never ran.
    for (&path, entries) in &by_path {
        let path_buf = PathBuf::from(path);
        for &(stack, op, program, in_recipe) in entries {
            if op.modifies() || !in_recipe || ensured.get(path).is_some_and(|e| e.contains(&stack))
            {
                continue;
            }
            let level = analyzer.stacks[stack].len() - 1;
            let (instance, reader) = analyzer.stacks[stack][level].clone();
            // The targets of this make that wrote the file. If none did,
            // but something outside it did (such as an earlier make in the
            // same directory), this make found the file up to date, and the
            // reader must be ordered after that writer, which the pairs
            // above check.
            let writers: Vec<String> = entries
                .iter()
                .filter(|&&(_, op, _, _)| op.modifies())
                .filter_map(|&(w, _, _, _)| match analyzer.stacks[w].get(level) {
                    Some((i, target)) if *i == instance => Some(target.clone()),
                    _ => None,
                })
                .collect();
            if generated.contains(path) && writers.is_empty() {
                continue;
            }
            // Nor can the rule run if an outer make brought the file up to
            // date before starting this one: automake's `all: config.h`
            // before `$(MAKE) all-recursive`.
            let outer = analyzer.stacks[stack][..level].to_vec();
            if outer
                .iter()
                .any(|(i, target)| analyzer.declares_input(i, target, &path_buf))
            {
                continue;
            }
            let Some((id, producer)) = analyzer
                .graphs
                .get(&instance)
                .and_then(|g| Some((*g.targets.get(&path_buf)?, &g.names)))
                .map(|(id, names)| (id, names[id as usize].clone()))
            else {
                continue;
            };
            // If the producer did run, the pairs above checked it. A recipe
            // may look at its own outputs, including the other targets of
            // its rule.
            // Nor if a target that the producer depends on wrote the file
            // (`gen.h: stamp`), which the pairs above checked too.
            let producer_closure = analyzer.closure(&instance, &producer);
            let made_by_prerequisite = writers.iter().any(|writer| {
                analyzer.graphs[&instance]
                    .ids
                    .get(writer)
                    .is_some_and(|w| producer_closure.names.binary_search(w).is_ok())
            });
            if analyzer.closure(&instance, &reader).outputs.contains(&id)
                || writers.contains(&producer)
                || made_by_prerequisite
                || !analyzer.is_needed(&instance, id)
                || !analyzer.could_build(&instance, id)
                || analyzer.ordered(&instance, &reader, &producer)
            {
                continue;
            }
            let read = analyzer.access_info(stack, level, op, program);
            let produce = AccessInfo {
                target: producer.clone(),
                op: Op::Write,
                via: Vec::new(),
                program: String::new(),
                ran: false,
            };
            let directory = display(&analyzer.curdir(&instance), root);
            let (t1, t2) = if reader <= producer {
                (reader, producer)
            } else {
                (producer, reader)
            };
            races
                .entry((directory, t1, t2))
                .or_insert_with(|| (instance, BTreeMap::new()))
                .1
                .entry(display(path, root))
                .or_insert_with(|| RaceFile {
                    path: display(path, root),
                    existed_before: existed_before[path],
                    accesses: [produce, read],
                });
        }
    }

    let races = races
        .into_iter()
        .map(|((directory, t1, t2), (instance, files))| {
            let files: Vec<RaceFile> = files.into_values().collect();
            let kinds: HashSet<RaceKind> = files.iter().map(RaceFile::kind).collect();
            let kind = match kinds.into_iter().collect::<Vec<_>>().as_slice() {
                [kind] => kind.clone(),
                _ => RaceKind::Unordered,
            };
            let other_spelling = [(&t1, &t2), (&t2, &t1)].into_iter().find_map(|(a, b)| {
                let (prerequisite, same_as) = analyzer.other_spelling(&instance, a, b)?;
                Some(OtherSpelling {
                    target: a.clone(),
                    prerequisite,
                    same_as,
                })
            });
            Race {
                makefile: analyzer.makefile(&instance),
                recipes: [&t1, &t2].map(|t| analyzer.recipe(&instance, t)),
                directory,
                targets: [t1, t2],
                kind,
                files,
                other_spelling,
            }
        })
        .collect();

    // Source files read without being declared as prerequisites.
    let mut undeclared: BTreeMap<(String, String), (Instance, BTreeSet<String>)> = BTreeMap::new();
    if options.undeclared_inputs {
        for (&path, entries) in &by_path {
            if generated.contains(path) {
                continue;
            }
            let path_buf = PathBuf::from(path);
            for &(stack, op, _, in_recipe) in entries {
                if op != Op::Read || !in_recipe {
                    continue;
                }
                let (instance, target) = analyzer.stacks[stack].last().unwrap().clone();
                let curdir = analyzer.curdir(&instance);
                if resolver.resolve(Path::new(&curdir), &target).as_ref() == Some(&path_buf) {
                    continue; // looking at its own target
                }
                if !analyzer.declares_input(&instance, &target, &path_buf) {
                    let directory = display(&curdir, root);
                    undeclared
                        .entry((directory, target))
                        .or_insert_with(|| (instance.clone(), BTreeSet::new()))
                        .1
                        .insert(display(path, root));
                }
            }
        }
    }
    let undeclared_inputs = undeclared
        .into_iter()
        .map(
            |((directory, target), (instance, files))| UndeclaredInputs {
                directory,
                makefile: analyzer.makefile(&instance),
                recipe: analyzer.recipe(&instance, &target),
                target,
                files: files.into_iter().collect(),
            },
        )
        .collect();

    Report {
        races,
        undeclared_inputs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `.WAIT`s order `x` before `y`, by the definition: for each
    /// `.WAIT`, what's before it and what's after it.
    fn orders_by_definition(
        graph: &Graph,
        target: u32,
        groups: &[Vec<u32>],
        x: u32,
        y: u32,
    ) -> bool {
        let with_deps = |ids: &[u32]| -> HashSet<u32> {
            ids.iter()
                .flat_map(|&id| std::iter::once(id).chain(graph.reach(id, true)))
                .collect()
        };
        (1..groups.len()).any(|split| {
            let before = groups[..split].concat();
            let after = groups[split..].concat();
            let mut free = HashSet::new();
            let mut todo: Vec<u32> = graph.goals.iter().copied().collect();
            while let Some(id) = todo.pop() {
                if free.insert(id) {
                    let prereqs = graph
                        .prereqs(id, true)
                        .filter(|p| !(id == target && after.contains(p)));
                    todo.extend(prereqs.chain(graph.siblings(id)));
                }
            }
            let before = with_deps(&before);
            let after = with_deps(&after);
            before.contains(&x) && !before.contains(&y) && after.contains(&y) && !free.contains(&y)
        })
    }

    /// One walk through the graph finds what the `.WAIT`s order, in random
    /// graphs (with cycles, order-only prerequisites, and rules with
    /// several targets).
    #[test]
    fn waits_match_definition() {
        let mut seed = 1u64;
        let mut random = |n: u32| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) % u64::from(n)) as u32
        };
        for _ in 0..500 {
            let nodes = 2 + random(10);
            let mut graph = Graph::default();
            for id in 0..nodes {
                graph.id(&id.to_string());
            }
            for _ in 0..random(25) {
                let (a, b) = (random(nodes), random(nodes));
                match random(6) {
                    0 => graph.also_makes.entry(a).or_default().push(b),
                    1 => {
                        graph.rules.entry(a).or_default().1.insert(b);
                    }
                    _ => {
                        graph.rules.entry(a).or_default().0.insert(b);
                    }
                }
            }
            for _ in 0..random(3) {
                graph.goals.insert(random(nodes));
            }
            let target = random(nodes);
            let groups: Vec<Vec<u32>> = (0..2 + random(3))
                .map(|_| (0..random(4)).map(|_| random(nodes)).collect())
                .collect();
            if random(4) != 0 {
                let rule = graph.rules.entry(target).or_default();
                rule.0.extend(groups.iter().flatten());
            }
            let wait = Wait::new(&graph, target, &groups);
            for x in 0..nodes {
                for y in 0..nodes {
                    assert_eq!(
                        wait.orders(x, y),
                        orders_by_definition(&graph, target, &groups, x, y),
                        "{x} before {y}: target {target}, groups {groups:?}, rules {:?}, \
                         siblings {:?}, goals {:?}",
                        graph.rules,
                        graph.also_makes,
                        graph.goals,
                    );
                }
            }
        }
    }
}
