# lex.c comes from the %.c: %.l rule, not the %.c %.h: %.y group, so lex.h
# isn't made with it. main.o reads lex.h without depending on its rule.
all: other main.o
%.c %.h: %.y
	cp $< $*.c; echo hdr > $*.h
%.c: %.l
	cp $< $@
lex.h:
	echo generated > $@
main.o: lex.c
	cat lex.c lex.h > $@ 2>/dev/null; true
other: lex.h
