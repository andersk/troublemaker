# troublemaker

[![CI](https://github.com/andersk/troublemaker/actions/workflows/ci.yml/badge.svg)](https://github.com/andersk/troublemaker/actions/workflows/ci.yml)

Find missing dependencies in GNU make builds.

troublemaker runs your build, records which files each recipe reads and writes,
and reports pairs of targets that touch the same file without one depending on
the other. Under `make -j`, such targets can run in either order, or at the same
time. troublemaker finds them from a single build, even a serial one that
happened to work, and doesn’t need root.

```console
$ troublemaker -- make -j8
troublemaker: Makefile:4: race: `main.o` fails to depend on `version.h`
    version.h: created by `version.h` [sh]; read by `main.o` [cc1]
troublemaker: found 1 race
```

## Installation

troublemaker runs on x86_64 Linux, with GNU make 4.3 or later. Each
[release](https://github.com/andersk/troublemaker/releases) has a binary, for
glibc 2.34 or later, which
[cargo-binstall](https://github.com/cargo-bins/cargo-binstall) installs:

```
cargo binstall troublemaker
```

Each binary has an attestation that the release workflow built it, which
`gh attestation verify troublemaker-*.tar.gz --repo andersk/troublemaker`
checks.

Or, to build it with Rust 1.88 or later:

```
cargo install --locked troublemaker
```

## Usage

```
troublemaker [OPTIONS] -- make [MAKE ARGS...]
```

Run it on a clean build, so that every recipe runs.

| Option                |                                                                                     |
| --------------------- | ----------------------------------------------------------------------------------- |
| `--root DIR`          | Only check files under `DIR` (default: the current directory).                      |
| `--ignore GLOB`       | Ignore files matching `GLOB`, relative to the root. Repeatable.                     |
| `--undeclared-inputs` | Also report source files that recipes read without declaring them as prerequisites. |
| `--json FILE`         | Also write the report as JSON.                                                      |
| `--save-trace FILE`   | Save the trace, to analyze again later.                                             |
| `--replay FILE`       | Analyze a saved trace instead of running a build.                                   |

The exit status is the build’s own if it failed; otherwise 124 if problems were
found, and 0 if not. As with `env`, 125 means troublemaker itself failed, and
126 or 127 that the command couldn’t be run.

## Reading the report

Each race starts with the makefile, and what’s wrong. If the first target named
has a recipe of its own in that makefile (rather than from a pattern rule), the
line where the recipe starts comes after the makefile. Then it lists the files
that both targets touch: what each target did to each file, and with which
program.

- **`main.o` fails to depend on `version.h`**: `main.o` reads a file that
  `version.h` creates.
- **`update-po` modifies a file that `dist` reads**: the file existed before the
  build, so `dist` probably wanted the original.
- **neither `calc.c` nor `parse.c` depends on the other**: both write the same
  file (`y.tab.c`, say), or one removes it.

If the make runs in another directory than its makefile’s, as in Linux’s kbuild,
or the recipe is in another file, the report says so:
`scripts/Makefile.build (in directory .; recipe at drivers/foo/Kbuild:4)`.

A race between recursive makes is reported in the make that should order them.
After `→` comes the target that the sub-make was running, and its makefile:

```
troublemaker: Makefile:5: race: `app` fails to depend on `lib`
    lib/libutil.a: created by `lib` → `libutil.a` in lib/Makefile [ar]; read by `app` [make]
```

[What counts as a race](docs/races.md) has the details, and the JSON format.

## Limitations

- The build runs with `no_new_privs`, so setuid programs such as `sudo` don’t
  work, and it can’t use `ptrace` itself (debuggers, LeakSanitizer).
- If the build fails, recipes that didn’t run aren’t checked; `make -k` helps.
- troublemaker waits for every process the build starts, including daemons.
- After the build, troublemaker runs each make again with `make -p -q` to read
  its rules. That runs `$(shell ...)` in the makefiles again, and remakes
  makefiles that are always out of date.

See [all limitations](docs/limitations.md), and
[how it works](docs/how-it-works.md).

## License

MIT; see [LICENSE](LICENSE).
