# The compiler in c looks for sys/types.h here before the system's (at -j1,
# before sys exists). The program sys, a file, can't change what that finds.
all: c sys
sys:
	echo program > sys
c:
	cat sys/types.h 2>/dev/null; echo c > c
