# config.h has no recipe of its own: the recipe for stamp-h writes it, as
# with autoconf. Both are up to date, but prog reads config.h without
# depending on it, so it would race with stamp-h when it isn't.
all: config.h prog
config.h: stamp-h
stamp-h:
	echo cfg > config.h; touch stamp-h
prog: main.c
	cat main.c config.h > prog
