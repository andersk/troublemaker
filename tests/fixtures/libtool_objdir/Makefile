# Like libtool: each target creates .libs unless it already exists, and
# tolerates another target creating it first. None needs another.
all: a.lo b.lo c.lo
a.lo b.lo c.lo:
	test -d .libs || mkdir .libs 2>/dev/null || test -d .libs
	echo $@ > .libs/$@.o
	echo $@ > $@
