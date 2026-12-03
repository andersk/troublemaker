# The recipe for stamp writes gen.h, which has none of its own. reader
# races with stamp; that gen.h's rule has no recipe that ran isn't another
# race.
all: gen.h reader
gen.h: stamp ;
stamp:
	echo gen > gen.h; touch stamp
reader:
	cat gen.h > reader 2>/dev/null; true
