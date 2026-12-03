# obj/a.o writes into obj without depending on the target that creates it.
# At -j1, obj happens to run first.
all: obj obj/a.o
obj:
	mkdir obj
obj/a.o: a.c
	cp a.c obj/a.o
