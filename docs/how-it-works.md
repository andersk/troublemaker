# How troublemaker works

## Tracing

The build runs under `ptrace`, with a seccomp filter, so processes stop only for
file-related system calls (`open`, `stat`, `rename`, `unlink`, `mkdir`,
`execve`, …), including those of 32-bit programs. A build typically takes
1.1–1.6 times as long. Accesses outside the root aren’t recorded, nor are
directories, except those created with `mkdir`. Symlinks are recorded, including
symlinks to directories.

## Attribution

A makefile snippet, given to every make through the `MAKEFILES` environment
variable, has make export each recipe’s target (`$@`), directory and `-j` option
into the recipe’s environment, as `TROUBLEMAKER_<level>_*`. Every process in the
recipe inherits them, so each file access can be traced back to a target at
every level of recursive make. The snippet counts the levels itself, so builds
that reset `MAKELEVEL` still work.

## The dependency graph

For each recipe that ran, the snippet has make send its prerequisites (`$^`,
`$|` and `.EXTRA_PREREQS`), as they were when the recipe started. They’re in the
name of a file that `$(wildcard ...)` looks for, which the tracer reads.

For the other targets, after the build, troublemaker asks each make for its
database with `make -p -q` and a goal that does nothing. Queries for makes in
different directories run in parallel. The database alone would be wrong for
targets that ran: by then, make may know dependencies from generated `.d` files
that it didn’t know during the build.

## Analysis

Two accesses to the same file are compared at the first level of recursive make
where their targets differ, using the dependency graph of that make.

## Replay

A saved trace includes what the analysis needed from the filesystem (where names
in makefiles lead through symlinks), so `--replay` gives the same results after
the files are gone.

## Signals

- **Ctrl-C** reaches the build directly. The build stops, and troublemaker
  reports what it did up to then.
- **SIGTERM or SIGHUP** sent to troublemaker is passed on to the build.
  troublemaker then dies of the same signal, without reporting.
- A second signal kills the build.
- If a signal kills the build, troublemaker reports and then dies of the same
  signal, so that a shell script running it stops as it would without
  troublemaker.
- When the command exits but leaves processes running, troublemaker waits for
  them, and says so after a few seconds. Ctrl-C then stops them.
