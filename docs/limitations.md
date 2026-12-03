# Limitations

## System

- Linux on x86_64 only, kernel 5.3 or later, GNU make 4.3 or later.
- The build runs with `no_new_privs`, so setuid programs such as `sudo` don’t
  gain privileges.
- A build that uses `ptrace` itself (debuggers, LeakSanitizer) can’t run under
  troublemaker.
- File access through `io_uring`, and memory-mapped writes to files opened
  elsewhere, aren’t seen.
- Processes that `chroot` or enter another mount namespace have their paths
  resolved as troublemaker sees them, which may be wrong.

## The build

- If the build fails, recipes that didn’t run aren’t checked; `make -k` helps.
- troublemaker waits for every process the build starts, including daemons
  (until Ctrl-C). Whatever a long-lived helper (such as a compiler cache server)
  does is attributed to the target that started it.
- After the build, troublemaker runs each make again with `make -p -q` to read
  its rules. Like any make, that parses the makefiles, running their
  `$(shell ...)` calls, and remakes out-of-date makefiles, which normally means
  only those that every make remakes (like a rule depending on `FORCE`). It runs
  no recipes for goals.

## What isn’t seen

- Races on directory listings, such as wildcards in recipes.
- Directories created other than by `mkdir`, such as by renaming a directory
  into place.
- A program that make runs without a shell (a command with no shell syntax) is
  looked up by make itself, which runs nothing if it’s missing. So if another
  target hasn’t built it yet, that race isn’t seen.
- Makes run in parallel by one recipe (`$(MAKE) -C lib & $(MAKE) -C doc & wait`)
  are assumed to run one after the other.

## make versions and features

- With GNU make 4.3, `$(shell ...)` in a recipe runs without the recipe’s
  environment, so what it reads isn’t attributed to the target. Make 4.4 passes
  the environment on.
- With `.SECONDEXPANSION`, prerequisites of a target without a recipe that come
  from the second expansion aren’t known: make’s database shows them unexpanded.
- A `.WAIT` orders normal prerequisites only among themselves, and order-only
  prerequisites likewise, since make’s database doesn’t say how they were
  interleaved.
