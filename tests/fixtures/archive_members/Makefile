# Two recipes that update members of the same archive run at once.
lib.a: lib.a(a.o) lib.a(b.o)
	ranlib $@
lib.a(%.o): %.o
	ar rc $@ $<
%.o: %.c
	cp $< $@
