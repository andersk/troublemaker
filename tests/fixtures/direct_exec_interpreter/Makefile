# c runs a script whose interpreter, interp, another target builds, without
# depending on it. make runs the script itself, without a shell, so the
# failed exec happens before the process has c's labels. At -j1, c runs
# first, and fails.
all: c interp
interp:
	cp "$$(command -v sh)" interp
c:
	printf '#!%s/interp\necho hi > c\n' "$(CURDIR)" > c.sh
	chmod +x c.sh
	./c.sh
