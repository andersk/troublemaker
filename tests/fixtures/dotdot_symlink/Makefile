# lnk/../gen is real/gen, not ./gen: `..` follows the symlink.
all: a c
a:
	echo hi > real/gen
c:
	test -f lnk/../gen; touch c
