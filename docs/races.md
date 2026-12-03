# What counts as a race

A race is a pair of targets in the same make where one modifies a file and the
other reads or modifies it, and make doesn’t order them.

**Modifying** a file means creating, writing, truncating, renaming, removing or
touching it, or changing its mode or owner.

**Reading** a file includes:

- looking for it and not finding it, if another target creates it;
- reading through a symlink, which reads the link (and any links on the way to
  it) as well as the file it points to;
- running a `#!` script, which reads its interpreter.

## When make orders two targets

- One depends on the other, directly or transitively, or on another target of
  the other’s rule.
- A `.WAIT` separates them.
- Their make runs one recipe at a time: `.NOTPARALLEL`, or a sub-make run with
  `-j1` in a parallel build.
- One is an included makefile, or something one depends on, which make remakes
  before anything else.

Make knows a file only by the name it’s given. Depending on `$(CURDIR)/config.h`
doesn’t order a target after the rule for `config.h`; the report points this out
when it happens:

```
troublemaker: Makefile:3: race: `main.o` fails to depend on `config.h`
    config.h: created by `config.h` [sh]; read by `main.o` [cc1]
    note: `main.o` depends on `/src/hello/config.h`, the same file as `config.h`, but make treats them as different targets
```

Likewise, for `util/libjson.a`, the other target of the pattern rule
`lib%.a lib%.so` is `libutil/json.so`, not `util/libjson.so`. Archive members
(`libutil.a(json.o)`) are targets of their own.

## Directories

Directories aren’t files to troublemaker, except those that recipes create with
`mkdir`. Using a path through such a directory reads it, so a target that writes
into `obj/` must depend on the target that creates `obj` (usually as an
order-only prerequisite, `| obj`), or on another target that makes sure it
exists. A target doesn’t need to if it runs `mkdir -p obj` itself, or if it only
finds `obj` with `stat` and the target that created it checked first
(`test -d obj || mkdir obj`, as libtool does).

## Rules that didn’t run

A recipe that reads a file its own make knows how to build, without depending on
it, is a race even if that file’s rule didn’t run (because the build stopped
first, or the file was up to date). These aren’t reported:

- files that an outer make brought up to date before starting this one
  (automake’s `all: config.h` before `$(MAKE) all-recursive`);
- files that only something outside this make wrote, such as an earlier make in
  the same directory;
- rules that nothing in the build needs, like replacement headers that
  `configure` didn’t select;
- rules with no recipe that could build the file (`util.h:`, as `gcc -MP`
  writes).

## Undeclared inputs

With `--undeclared-inputs`, troublemaker also reports source files that a recipe
reads without declaring them as prerequisites, directly or transitively. They
don’t cause races, but changing such a file won’t rebuild the target.

## JSON report

`--json FILE` writes the same report as JSON:

- `version`: the version of the format. The format may change in any way until
  troublemaker 1.0, and `version` changes whenever it does.
- `root`: the root, which the paths in the report are relative to.
- `races`: each race’s `makefile` (if known) and `directory` (which the target
  names are relative to), `targets`, where their `recipes` are (a `file` and
  `line`, if known), `kind` (`missing_dependency`, `modifies_existing` or
  `unordered`), `files`, and `other_spelling`, if any.
- `undeclared_inputs`: empty without `--undeclared-inputs`.

To pipe the report to another program, name a file descriptor, as in
`troublemaker --json /dev/fd/3 -- make 3>&1 >&2 | jq`, or in bash,
`--json >(jq)`.
