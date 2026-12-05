# c runs a script whose interpreter, interp, another target builds, without
# depending on it. At -j4, interp is still open for writing when make runs
# the script, so the exec fails with ETXTBSY. At -j1, c runs first, and the
# exec fails because interp is missing.
all: c interp
interp:
	cp "$$(command -v sh)" interp
	chmod u+w interp
	sleep 2 3>>interp
c:
	printf '#!%s/interp\necho hi > c\n' "$(CURDIR)" > c.sh
	chmod +x c.sh
	sleep 1
	./c.sh
