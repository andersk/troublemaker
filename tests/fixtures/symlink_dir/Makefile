# c reads through a symlink to a directory, which inc creates.
all: inc c
inc:
	ln -s real_include inc
c:
	cat inc/foo.h > c
