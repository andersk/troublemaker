all: prog
objs: a.o b.o
prog: objs
	cat a.o b.o > prog
%.o: %.c
	cp $< $@
