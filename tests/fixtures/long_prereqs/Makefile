# 600 prerequisites of 330 characters: about 200 KiB, longer than one
# environment string may be, though plain make has no problem with it.
# `all` reads gen.out without depending on gen. all.d tells make so
# afterwards, but the build itself had the race.
L := $(subst x,abcdefghi/,xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx)
NAMES := $(foreach i,$(shell seq 1 600),$(L)$(i))
top: gen all
all: $(NAMES)
	cat gen.out > all; echo 'all: gen' > all.d
gen:
	echo hi > gen.out
.PHONY: top gen $(NAMES)
$(NAMES): ;
-include all.d
