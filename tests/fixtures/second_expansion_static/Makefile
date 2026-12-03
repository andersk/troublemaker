# Make 4.4 runs this $(shell ...) while expanding objs's prerequisites,
# with objs as `$@`, before b.o, which needs no second expansion, is known.
.SECONDEXPANSION:
LIST = $(shell echo a.o)
all: prog
prog: objs
	cat b.o > prog
objs: $$(LIST) b.o
a.o b.o:
	echo $@ > $@
