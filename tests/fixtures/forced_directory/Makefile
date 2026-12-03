# `lib` runs whether or not the directory of that name is up to date, and
# doesn't write it.
all: lib prog
lib: FORCE
	$(MAKE) -C lib
FORCE:
prog:
	test -d lib && touch prog
