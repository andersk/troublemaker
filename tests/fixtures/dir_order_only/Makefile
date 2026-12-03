# The usual way to order targets after the directory they write into.
all: obj/a.o obj/b.o
obj:
	mkdir obj
obj/a.o obj/b.o: obj/%.o: %.c | obj
	cp $< $@
