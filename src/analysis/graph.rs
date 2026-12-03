//! Each make's dependency graph: its rules, as its recipe records and its
//! database give them.

use super::Instance;
use crate::event::Location;
use crate::makedb::major_minor;
use crate::model::{Model, clean_name};
use crate::paths::Resolver;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A make's dependency graph. Each name that appears as a target or a
/// prerequisite is a node, numbered in the order it was first seen.
#[derive(Default)]
pub(super) struct Graph {
    pub(super) curdir: Option<String>,
    /// The make's main makefile, relative to `curdir`, if known.
    pub(super) makefile: Option<String>,
    pub(super) ids: HashMap<String, u32>,
    pub(super) names: Vec<String>,
    /// Each node's file, filled in by `finish`.
    pub(super) paths: Vec<Option<PathBuf>>,
    /// The nodes for each file.
    pub(super) by_path: HashMap<PathBuf, Vec<u32>>,
    /// Each target's normal and order-only prerequisites.
    pub(super) rules: HashMap<u32, (HashSet<u32>, HashSet<u32>)>,
    /// The makefiles this make read. Make updates them before anything
    /// else, so they never race with recipes.
    pub(super) makefiles: HashSet<PathBuf>,
    /// The files this make knows how to build, and their targets.
    pub(super) targets: HashMap<PathBuf, u32>,
    /// Targets whose recipes ran, and the make's goals.
    pub(super) ran: HashSet<u32>,
    /// Targets whose recipes ran.
    pub(super) executed: HashSet<u32>,
    /// The make's goals: from its command line, or its default goal.
    pub(super) goals: HashSet<u32>,
    /// Targets whose rules have recipes of their own.
    pub(super) has_recipe: HashSet<u32>,
    /// Where those recipes are, when they're in the makefiles.
    pub(super) locations: HashMap<u32, Location>,
    /// The targets of pattern rules with recipes, such as `%.o`, except `%`.
    pub(super) patterns: Vec<String>,
    /// Targets whose prerequisites are known exactly as they were when
    /// their recipes ran.
    pub(super) exact: HashSet<u32>,
    /// For each target of a rule with several, the others (`Also makes`,
    /// or from a pattern rule). Make runs the rule's recipe once for all
    /// of them, after all of their prerequisites.
    pub(super) also_makes: HashMap<u32, Vec<u32>>,
    /// Each rule with `.WAIT` among its prerequisites: the target, and its
    /// prerequisites in the groups that the `.WAIT`s separate. Make starts
    /// none of a group until all the groups before it are done.
    pub(super) waits: Vec<(u32, Vec<Vec<u32>>)>,
    /// Whether this make runs one recipe at a time: `.NOTPARALLEL`, or `-j1`
    /// in a parallel build.
    pub(super) serial: bool,
    /// The makefiles and what they depend on. Make remakes these first.
    pub(super) remade: HashSet<u32>,
}

impl Graph {
    pub(super) fn id(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.ids.get(name) {
            return id;
        }
        let id = self.names.len() as u32;
        self.ids.insert(name.to_owned(), id);
        self.names.push(name.to_owned());
        id
    }

    fn add_rule(
        &mut self,
        target: u32,
        prereqs: impl IntoIterator<Item = impl AsRef<str>>,
        order_only: impl IntoIterator<Item = impl AsRef<str>>,
    ) {
        let mut ids = |names: &mut dyn Iterator<Item = String>| -> Vec<u32> {
            names
                .filter(|n| n != ".WAIT")
                .map(|n| self.id(&n))
                .collect()
        };
        let prereqs = ids(&mut prereqs.into_iter().map(|p| p.as_ref().to_owned()));
        let order_only = ids(&mut order_only.into_iter().map(|p| p.as_ref().to_owned()));
        let rule = self.rules.entry(target).or_default();
        rule.0.extend(prereqs);
        rule.1.extend(order_only);
    }

    /// Find each node's file, and the files this make builds.
    fn finish(&mut self, resolver: &mut Resolver) {
        let curdir = PathBuf::from(self.curdir.clone().unwrap_or_default());
        self.paths = self
            .names
            .iter()
            .map(|n| resolver.resolve(&curdir, n))
            .collect();
        for (id, path) in self.paths.iter().enumerate() {
            if let Some(path) = path {
                self.by_path
                    .entry(path.clone())
                    .or_default()
                    .push(id as u32);
            }
        }
        let phony = self
            .ids
            .get(".PHONY")
            .and_then(|id| self.rules.get(id))
            .map(|r| r.0.clone())
            .unwrap_or_default();
        // When several names are the same file, the first in sorted order
        // names its target.
        let mut targets: Vec<u32> = self.rules.keys().copied().collect();
        targets.sort_by_key(|&id| &self.names[id as usize]);
        for id in targets {
            if !is_special_target(&self.names[id as usize])
                && !phony.contains(&id)
                && let Some(path) = &self.paths[id as usize]
                && !self.makefiles.contains(path)
            {
                self.targets.entry(path.clone()).or_insert(id);
            }
        }
        // Make brings its makefiles up to date before anything else.
        let makefiles: Vec<u32> = self
            .makefiles
            .iter()
            .filter_map(|path| self.by_path.get(path))
            .flatten()
            .copied()
            .collect();
        self.remade = makefiles
            .iter()
            .flat_map(|&id| std::iter::once(id).chain(self.reach(id, true)))
            .collect();
    }

    /// The nodes reachable from `from`, sorted. The other targets of a
    /// rule count as reachable from each target, with their prerequisites.
    pub(super) fn reach(&self, from: u32, with_order_only: bool) -> Box<[u32]> {
        let mut seen = HashSet::new();
        let mut todo = vec![from];
        while let Some(id) = todo.pop() {
            todo.extend(
                self.siblings(id)
                    .chain(self.prereqs(id, with_order_only))
                    .filter(|&p| seen.insert(p)),
            );
        }
        let mut nodes: Box<[u32]> = seen.into_iter().collect();
        nodes.sort_unstable();
        nodes
    }

    /// The other targets of `id`'s rule.
    pub(super) fn siblings(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        self.also_makes.get(&id).into_iter().flatten().copied()
    }

    /// The prerequisites of `id`, and its order-only ones if
    /// `with_order_only`.
    pub(super) fn prereqs(&self, id: u32, with_order_only: bool) -> impl Iterator<Item = u32> + '_ {
        let (prereqs, order_only) = match self.rules.get(&id) {
            Some((prereqs, order_only)) => (Some(prereqs), Some(order_only)),
            None => (None, None),
        };
        let order_only = order_only.filter(|_| with_order_only);
        prereqs.into_iter().chain(order_only).flatten().copied()
    }

    /// Whether `nodes` (sorted) includes the file `path`.
    pub(super) fn has_file(&self, nodes: &[u32], path: &Path) -> bool {
        self.by_path
            .get(path)
            .is_some_and(|ids| ids.iter().any(|id| nodes.binary_search(id).is_ok()))
    }
}

/// Add to each make's graph what it knew about its targets, from its
/// recipe records and its database, and find the files that names refer to.
pub(super) fn add_rules(
    graphs: &mut HashMap<Instance, Graph>,
    model: &Model,
    resolver: &mut Resolver,
) {
    // What each make knew about the targets it ran.
    let mut stems = Vec::new();
    for recipe in &model.recipes {
        let instance = Instance::Make(recipe.pid);
        let graph = graphs.entry(instance.clone()).or_default();
        let target = graph.id(&clean_name(&recipe.target));
        graph.add_rule(
            target,
            recipe.prereqs.iter().map(|p| clean_name(p)),
            recipe.order_only.iter().map(|p| clean_name(p)),
        );
        graph.ran.insert(target);
        graph.executed.insert(target);
        graph.exact.insert(target);
        if !recipe.stem.is_empty() {
            stems.push((instance, target, recipe));
        }
    }
    for db in &model.dbs {
        let database = &db.database;
        let graph = graphs.entry(Instance::Make(db.pid)).or_default();
        if graph.curdir.is_none() {
            graph.curdir = database.curdir.clone();
        }
        if graph.makefile.is_none() {
            graph.makefile = db.makefile.clone();
        }
        graph.patterns.extend(
            database
                .patterns
                .iter()
                .flat_map(|p| &p.targets)
                .filter(|t| *t != "%")
                .cloned(),
        );
        for goal in db.goals() {
            let goal = graph.id(&clean_name(goal));
            graph.ran.insert(goal);
            graph.goals.insert(goal);
        }
        // Make 4.4 shows `.NOTPARALLEL: x` as .WAIT between x's
        // prerequisites; without prerequisites, or in older makes, it
        // applies to the whole make.
        let notparallel: HashSet<&str> = database
            .rules
            .iter()
            .filter(|rule| rule.target == ".NOTPARALLEL")
            .filter(|_| is_make_4_4(database.version.as_deref()))
            .flat_map(|rule| rule.prereqs.iter().map(String::as_str))
            .collect();
        for rule in &database.rules {
            let target = graph.id(&clean_name(&rule.target));
            if rule.recipe {
                graph.has_recipe.insert(target);
            }
            if let Some(location) = &rule.location {
                graph.locations.insert(target, location.clone());
            }
            // Recipes don't show .WAIT, so take it from the database
            // even for targets that ran. Make lists order-only prerequisites
            // after the others, which a .WAIT before them would order too,
            // but they may have come first, from another line (`all: a | c`
            // and `all: .WAIT b` show as `all: a .WAIT b | c`): order each
            // kind only among themselves. Except for `.NOTPARALLEL: all`,
            // which puts a .WAIT between every two of them, in any order.
            let lists = if notparallel.contains(rule.target.as_str()) {
                vec![[&rule.prereqs[..], &rule.order_only[..]].concat()]
            } else {
                vec![rule.prereqs.clone(), rule.order_only.clone()]
            };
            for words in lists {
                if words.iter().any(|w| w == ".WAIT") {
                    let words: Vec<String> = words.iter().map(|p| clean_name(p)).collect();
                    let groups = words
                        .split(|w| w == ".WAIT")
                        .map(|group| group.iter().map(|n| graph.id(n)).collect())
                        .collect();
                    graph.waits.push((target, groups));
                }
            }
            if rule.target == ".NOTPARALLEL"
                && (rule.prereqs.is_empty() || !is_make_4_4(database.version.as_deref()))
            {
                graph.serial = true;
            }
            if !rule.also_makes.is_empty() {
                let also_makes = rule
                    .also_makes
                    .iter()
                    .map(|t| graph.id(&clean_name(t)))
                    .collect();
                graph.also_makes.insert(target, also_makes);
            }
            // The database comes from after the build, when it may know
            // more (from generated `.d` files, say) than make knew while
            // the build ran. A recipe record says what it knew then.
            if graph.exact.contains(&target) {
                // But `$^` names an archive member `lib.a(m.o)` as `m.o`.
                let recorded = &graph.rules[&target].0;
                let members: Vec<String> = rule
                    .prereqs
                    .iter()
                    .map(|p| clean_name(p))
                    .filter(|p| {
                        archive_member(p)
                            .and_then(|m| graph.ids.get(m))
                            .is_some_and(|id| recorded.contains(id))
                    })
                    .collect();
                graph.add_rule(target, members, Vec::<String>::new());
                continue;
            }
            graph.add_rule(
                target,
                rule.prereqs.iter().map(|p| clean_name(p)),
                rule.order_only.iter().map(|p| clean_name(p)),
            );
        }
        let curdir = PathBuf::from(graph.curdir.clone().unwrap_or_default());
        graph.makefiles.extend(
            database
                .makefiles
                .iter()
                .filter_map(|m| resolver.resolve(&curdir, m)),
        );
    }
    // A target made by a pattern rule with several targets, such as
    // `%.tab.c %.tab.h: %.y`: the stem gives the others. The rule's
    // prerequisites must be among the recipe's, or another rule made it.
    for (instance, target, recipe) in stems {
        let Some(db) = model
            .dbs
            .iter()
            .find(|db| instance == Instance::Make(db.pid))
        else {
            continue;
        };
        let graph = graphs.get_mut(&instance).expect("added above");
        if graph.has_recipe.contains(&target) {
            continue;
        }
        let name = graph.names[target as usize].clone();
        // With VPATH, `$^` has the names make found the files by.
        let has_prereq = |name: &str| {
            recipe.prereqs.iter().any(|p| {
                let p = clean_name(p);
                p == name || p.ends_with(&format!("/{name}"))
            })
        };
        for pattern in db.database.patterns.iter().filter(|p| p.targets.len() > 1) {
            let Some(matched) = pattern
                .targets
                .iter()
                .position(|p| instantiate(p, &recipe.stem) == name)
            else {
                continue;
            };
            let names: Vec<String> = pattern
                .targets
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    if i == matched {
                        name.clone()
                    } else {
                        sibling(p, &recipe.stem)
                    }
                })
                .collect();
            if !pattern
                .prereqs
                .iter()
                .all(|p| has_prereq(&instantiate(p, &recipe.stem)))
            {
                continue;
            }
            let ids: Vec<u32> = names.iter().map(|n| graph.id(n)).collect();
            for &id in &ids {
                let others = graph.also_makes.entry(id).or_default();
                for &other in &ids {
                    if other != id && !others.contains(&other) {
                        others.push(other);
                    }
                }
            }
        }
    }
    for graph in graphs.values_mut() {
        graph.finish(resolver);
    }
}

/// The file that a pattern rule's target or prerequisite `pattern` gives
/// for stem `stem`, when the rule matched a target. Like make, put the
/// stem's directory in front of a pattern without one. (But see
/// `sibling`.)
fn instantiate(pattern: &str, stem: &str) -> String {
    if pattern.contains('/') {
        return clean_name(&pattern.replacen('%', stem, 1));
    }
    let (dir, base) = match stem.rfind('/') {
        Some(i) => stem.split_at(i + 1),
        None => ("", stem),
    };
    clean_name(&format!("{dir}{}", pattern.replacen('%', base, 1)))
}

/// The target that make expects a pattern rule's recipe to make along with
/// the one it matched: unlike `instantiate`, make puts the whole stem in
/// place of the `%`, so `lib%.so` with stem `sub/foo` is `libsub/foo.so`,
/// not `sub/libfoo.so`.
fn sibling(pattern: &str, stem: &str) -> String {
    clean_name(&pattern.replacen('%', stem, 1))
}

/// Whether a pattern rule's target `pattern` matches `name`. Like make,
/// match a pattern without a `/` against the name's last component.
pub(super) fn pattern_matches(pattern: &str, name: &str) -> bool {
    let name = if pattern.contains('/') {
        name
    } else {
        name.rsplit('/').next().unwrap_or(name)
    };
    let Some((prefix, suffix)) = pattern.split_once('%') else {
        return pattern == name;
    };
    name.len() > prefix.len() + suffix.len() && name.starts_with(prefix) && name.ends_with(suffix)
}

/// The member that an archive member target such as `lib.a(m.o)` names.
fn archive_member(name: &str) -> Option<&str> {
    let open = name.find('(')?;
    name[open + 1..].strip_suffix(')').filter(|m| !m.is_empty())
}

/// Whether a make version is 4.4 or later. (Unknown counts as later.)
fn is_make_4_4(version: Option<&str>) -> bool {
    version.is_none_or(|v| major_minor(v) >= (4, 4))
}

/// Whether `name` is one of GNU make's special built-in targets, like
/// `.PHONY`. Any other name, even one starting with a dot (`.config`,
/// `.deps/a.Po`), is a file.
pub(super) fn is_special_target(name: &str) -> bool {
    matches!(
        name,
        ".PHONY"
            | ".SUFFIXES"
            | ".DEFAULT"
            | ".PRECIOUS"
            | ".INTERMEDIATE"
            | ".NOTINTERMEDIATE"
            | ".SECONDARY"
            | ".SECONDEXPANSION"
            | ".DELETE_ON_ERROR"
            | ".IGNORE"
            | ".LOW_RESOLUTION_TIME"
            | ".SILENT"
            | ".EXPORT_ALL_VARIABLES"
            | ".NOTPARALLEL"
            | ".ONESHELL"
            | ".POSIX"
            | ".WAIT"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_targets() {
        assert!(is_special_target(".PHONY"));
        assert!(is_special_target(".DELETE_ON_ERROR"));
        for file in [
            ".config",
            ".foo.o.d",
            ".deps/a.Po",
            "../include/x.h",
            ".ENV",
            ".",
        ] {
            assert!(!is_special_target(file), "{file}");
        }
    }
}
