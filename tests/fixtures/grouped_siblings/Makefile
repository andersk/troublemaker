# A grouped recipe that copies one of its targets to the other (cp looks
# for gr2 first), and runs after the prerequisites of both.
all: gr1 gr2
gr1 gr2 &: a.c
	cat a.c gen > gr1; cp gr1 gr2
gr2: gen
gen:
	echo gen > $@
