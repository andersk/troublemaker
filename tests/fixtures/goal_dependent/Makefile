# `objs` has no recipe, and exists only when `all` is requested explicitly,
# so the database query must see the real MAKECMDGOALS to link prog to a.o.
ifneq ($(filter all,$(MAKECMDGOALS)),)
objs: a.o b.o
endif
all: prog
prog: objs
	cat a.o b.o > prog
%.o: %.c
	cp $< $@
