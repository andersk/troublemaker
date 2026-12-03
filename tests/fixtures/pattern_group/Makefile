# One run of a pattern rule with two targets makes both, whichever one
# was asked for.
all: lex.o parse.o
%.tab.c %.tab.h: %.y
	cp $< $*.tab.c; echo '/* hdr */' > $*.tab.h
lex.o: lex.c parse.tab.h
	cat lex.c parse.tab.h > $@
parse.o: parse.tab.c
	cat parse.tab.c > $@
