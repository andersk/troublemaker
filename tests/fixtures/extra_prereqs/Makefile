# .EXTRA_PREREQS are prerequisites, though `$^` leaves them out.
all: c
c: .EXTRA_PREREQS := a
c:
	cat a > c
a:
	echo hi > a
