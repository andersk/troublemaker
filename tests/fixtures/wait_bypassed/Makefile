# The .WAIT keeps b after a, but top asks for c, which b depends on,
# directly.
top: c all
all: a .WAIT b
a:
	echo a > shared; touch $@
b: c
	touch $@
c:
	cat shared > $@ 2>/dev/null; true
