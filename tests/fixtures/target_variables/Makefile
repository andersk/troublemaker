# Make prints a target's variables before its rule.
all: prog
objs: FLAGS := -x
objs: a.o b.o
prog: objs
	cat a.o b.o > $@
%.o: %.c
	cp $< $@
