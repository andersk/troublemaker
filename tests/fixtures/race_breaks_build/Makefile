# `use` needs gen.h but doesn't say so; at -j1 it runs first and fails.
all: use gen.h
use:
	cat gen.h > use
gen.h:
	echo '#define X 1' > gen.h
