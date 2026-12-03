# Like dir_missing, but at -j1 obj/a.o runs first, and fails.
all: obj/a.o obj
obj:
	mkdir obj
obj/a.o: a.c
	cp a.c obj/a.o
