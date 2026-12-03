# .NOTPARALLEL: all serializes all's order-only prerequisites too (make 4.4
# shows it as `all: gen | .WAIT use`).
.NOTPARALLEL: all
all: gen | use
gen:
	echo gen > gen
use:
	cat gen > use
