# foo.h and bar.h are sources. `foo.h: bar.h` has no recipe: it only adds
# a prerequisite to whatever depends on foo.h. `bar.h:` is what `gcc -MP`
# writes for each header. Neither can be built, so neither can race.
all: x.o y.o
x.o: x.c
	cat x.c foo.h bar.h > x.o
y.o: y.c foo.h
	cat y.c foo.h bar.h > y.o
foo.h: bar.h
bar.h:
