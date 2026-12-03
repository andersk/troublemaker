# .WAIT orders order-only prerequisites too (make 4.4). Make lists them
# after the others, but they may have come first, from another line: here
# `other` runs alongside gen, not after the .WAIT. But use2 waits for gen2.
all: | other
all: gen .WAIT use
other: | gen2 .WAIT use2
	cat gen > other
gen:
	echo gen > gen
use:
	cat gen > use
gen2:
	echo gen2 > gen2
use2:
	cat gen2 > use2
