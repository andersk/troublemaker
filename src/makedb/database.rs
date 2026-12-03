//! Parsing make's database, as `make -p` prints it.

use crate::event::{Database, Location, Pattern, Rule};

/// Parse the output of `make -p`: the `CURDIR` and `MAKEFILE_LIST`
/// variables, the pattern rules with recipes in the "# Implicit Rules"
/// section, and the rules in the "# Files" section, skipping entries marked
/// "# Not a target:". It must be in English (the C locale).
///
/// Only the last database counts: before it may come the output of
/// recipes that remade makefiles, which may include other makes' databases.
pub fn parse_database(text: &str) -> Database {
    let text = match text.rfind("\n# GNU Make ") {
        Some(i) => &text[i + 1..],
        None => text,
    };
    let variable = |name: &str| {
        let prefix = format!("{name} := ");
        text.lines()
            .find_map(|line| line.strip_prefix(prefix.as_str()))
            .map(str::to_owned)
    };
    let mut database = Database {
        curdir: variable("CURDIR"),
        makefiles: variable("MAKEFILE_LIST")
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
        default_goal: variable(".DEFAULT_GOAL"),
        version: text
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("# GNU Make "))
            .map(str::to_owned),
        rules: Vec::new(),
        patterns: Vec::new(),
    };
    let Some(start) = text.find("\n# Files\n") else {
        return database;
    };
    let files = &text[start + "\n# Files\n".len()..];
    let files = files
        .split("\n# files hash-table stats")
        .next()
        .unwrap_or_default();
    // Prerequisites for secondary expansion are printed unexpanded.
    let second_expansion =
        files.starts_with(".SECONDEXPANSION:") || files.contains("\n.SECONDEXPANSION:");
    if let Some(implicit) = text[..start].find("\n# Implicit Rules\n") {
        for entry in text[implicit..start].split("\n\n") {
            let mut lines = entry
                .lines()
                .filter(|l| !(l.is_empty() || l.starts_with('#') || l.starts_with('\t')));
            if let Some(rule) = lines.next().and_then(|l| parse_rule(l, second_expansion))
                && entry.contains("\n#  recipe to execute")
            {
                database.patterns.push(Pattern {
                    targets: rule.target.split_whitespace().map(unescape).collect(),
                    prereqs: rule.prereqs,
                });
            }
        }
    }
    for entry in files.split("\n\n") {
        let mut not_a_target = false;
        let mut lines = entry.lines();
        for line in lines.by_ref() {
            if line == "# Not a target:" {
                not_a_target = true;
            } else if !(line.is_empty() || line.starts_with('#') || line.starts_with('\t')) {
                // Target-specific variables come before the rule line.
                let Some(mut rule) = parse_rule(line, second_expansion) else {
                    continue;
                };
                if !not_a_target {
                    // Comments and the recipe after the rule line describe it.
                    for line in lines.by_ref() {
                        if let Some(also) = line.strip_prefix("#  Also makes: ") {
                            rule.also_makes = also
                                .split_whitespace()
                                .map(unescape)
                                .filter(|t| *t != rule.target)
                                .collect();
                        } else if let Some(from) = line.strip_prefix("#  recipe to execute") {
                            rule.recipe = true;
                            rule.location = recipe_location(from);
                        }
                    }
                    database.rules.push(rule);
                }
                break;
            }
        }
    }
    database
}

fn parse_rule(line: &str, second_expansion: bool) -> Option<Rule> {
    let bytes = line.as_bytes();
    let colon =
        (0..bytes.len()).find(|&i| bytes[i] == b':' && (i == 0 || bytes[i - 1] != b'\\'))?;
    let target = unescape(line[..colon].trim());
    let rest = line[colon + 1..]
        .strip_prefix(':')
        .unwrap_or(&line[colon + 1..]);
    if target.is_empty()
        || [" = ", " := ", " ::= ", " :::= ", " += ", " ?= ", " != "]
            .iter()
            .any(|op| rest.contains(op))
    {
        return None;
    }
    // Only a recipe record says what prerequisites for secondary expansion
    // expanded to.
    let rest = if second_expansion {
        without_references(rest)
    } else {
        rest.to_owned()
    };
    let (normal, order) = rest.split_once('|').unwrap_or((&rest, ""));
    let words = |s: &str| s.split_whitespace().map(unescape).collect();
    Some(Rule {
        target,
        prereqs: words(normal),
        order_only: words(order),
        also_makes: Vec::new(),
        recipe: false,
        location: None,
    })
}

/// Where a recipe is, from what follows `#  recipe to execute`, such as
/// ` (from 'Makefile', line 3):`.
fn recipe_location(from: &str) -> Option<Location> {
    let from = from.strip_prefix(" (from '")?.strip_suffix("):")?;
    let (file, line) = from.rsplit_once("', line ")?;
    Some(Location {
        file: file.to_owned(),
        line: line.parse().ok()?,
    })
}

/// Remove variable and function references (`$(...)`, `${...}`, `$x`),
/// and turn `$$` into `$`.
fn without_references(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        let close = match chars.next() {
            Some('$') => {
                out.push('$');
                continue;
            }
            Some('(') => ')',
            Some('{') => '}',
            _ => continue,
        };
        let open = if close == ')' { '(' } else { '{' };
        let mut depth = 1;
        for c in chars.by_ref() {
            if c == open {
                depth += 1;
            } else if c == close {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        // Keep the words on either side apart.
        out.push(' ');
    }
    out
}

fn unescape(s: &str) -> String {
    s.replace("\\:", ":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_database() {
        // Output of a recipe that remade a makefile comes first.
        let db = "\
make[1]: Entering directory '/src/proj/sub'
# GNU Make 4.4.1
CURDIR := /src/proj/sub
# Files
# Finished Make data base on Thu Dec  3 12:00:00 2026

# GNU Make 4.4.1
CURDIR := /src/proj
MAKEFILE_LIST :=  /tmp/troublemaker-x.mk Makefile .deps/a.Po
.DEFAULT_GOAL := prog

# Implicit Rules

%.o: %.c
#  recipe to execute (built-in):
\t$(COMPILE.c) $(OUTPUT_OPTION) $<

%.tab.c %.tab.h: %.y
#  recipe to execute (from 'Makefile', line 9):
\tbison -d $<

# 2 implicit rules, 0 (0.0%) terminal.

# Files

# Not a target:
.c.o:
\t$(COMPILE.c) $(OUTPUT_OPTION) $<

prog: objs | dirs
#  recipe to execute (from 'Makefile', line 3):
\tcat a.o b.o > prog

objs: FLAGS := -x
# makefile (from 'Makefile', line 2)
objs: CFLAGS += -g
objs: a.o b.o

x:
#  Also makes: y x
\ttouch x y

a\\:b:: c

lib.a: x.o $(shell echo y.o) z.o Foo$$Bar.class | ${D}

.SECONDEXPANSION:

# files hash-table stats:
# Load=8/1024=1%
";
        let Database {
            curdir,
            makefiles,
            default_goal,
            version,
            rules,
            patterns,
        } = parse_database(db);
        let pattern = |t: &[&str], p: &[&str]| Pattern {
            targets: t.iter().map(|s| s.to_string()).collect(),
            prereqs: p.iter().map(|s| s.to_string()).collect(),
        };
        assert_eq!(
            patterns,
            [
                pattern(&["%.o"], &["%.c"]),
                pattern(&["%.tab.c", "%.tab.h"], &["%.y"])
            ]
        );
        assert_eq!(version.as_deref(), Some("4.4.1"));
        assert_eq!(default_goal.as_deref(), Some("prog"));
        assert_eq!(curdir.as_deref(), Some("/src/proj"));
        assert_eq!(
            makefiles,
            ["/tmp/troublemaker-x.mk", "Makefile", ".deps/a.Po"]
        );
        let rule = |t: &str, p: &[&str], o: &[&str]| Rule {
            target: t.into(),
            prereqs: p.iter().map(|s| s.to_string()).collect(),
            order_only: o.iter().map(|s| s.to_string()).collect(),
            also_makes: Vec::new(),
            recipe: false,
            location: None,
        };
        assert_eq!(
            rules,
            [
                Rule {
                    recipe: true,
                    location: Some(Location {
                        file: "Makefile".into(),
                        line: 3
                    }),
                    ..rule("prog", &["objs"], &["dirs"])
                },
                rule("objs", &["a.o", "b.o"], &[]),
                Rule {
                    also_makes: vec!["y".into()],
                    ..rule("x", &[], &[])
                },
                rule("a:b", &["c"], &[]),
                rule("lib.a", &["x.o", "z.o", "Foo$Bar.class"], &[]),
                rule(".SECONDEXPANSION", &[], &[]),
            ]
        );
    }

    /// Without `.SECONDEXPANSION`, a `$` is part of a name.
    #[test]
    fn dollar_in_name() {
        let db = "# GNU Make 4.4.1\n\n# Files\n\nclasses: Foo$Bar.class a.o\n\n";
        assert_eq!(
            parse_database(db).rules[0].prereqs,
            ["Foo$Bar.class", "a.o"]
        );
    }
}
