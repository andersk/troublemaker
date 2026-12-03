# .NOTPARALLEL: all runs all's prerequisites one at a time (in make 4.4;
# in older makes, it applies to the whole make).
.NOTPARALLEL: all
all: gen use
gen:
	echo gen > gen
use:
	cat gen > use
