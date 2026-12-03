# c runs a script whose interpreter, interp, is built by another target that
# c doesn't depend on. At -j1, interp happens to be built first.
all: interp c
interp:
	cp "$$(command -v sh)" interp
c:
	printf '#!%s/interp\necho hi\n' "$(CURDIR)" > c.sh
	chmod +x c.sh
	./c.sh > c
