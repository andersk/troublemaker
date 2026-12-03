# use reads gen without depending on it, but this make runs one recipe at a
# time, in a fixed order.
.NOTPARALLEL:
all: gen use
gen:
	echo gen > gen
use:
	cat gen > use
