# A directory target spelled with a trailing slash, last in the record.
all: prog
prog: main.c | gen/
	cat main.c gen/x.h > $@
gen/:
	mkdir -p gen && echo hdr > gen/x.h
