# .WAIT orders only what's on either side of it: gen and use are both before
# it, so they still race.
all: gen use .WAIT done
gen:
	echo gen > gen
use:
	cat gen > use
done:
	touch done
