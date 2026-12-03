# main.o reads gen.h without depending on it. Its .d file tells make so
# afterwards, but the build itself had the race.
all: gen.h prog
prog: main.o
	cat main.o > prog
gen.h:
	echo '#define X 1' > gen.h
main.o: main.c
	cat main.c gen.h > main.o; echo 'main.o: main.c gen.h' > main.d
-include main.d
