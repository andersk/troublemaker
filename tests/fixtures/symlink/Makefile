# c reads through a symlink that lnk creates.
all: lnk c
lnk:
	ln -s real lnk
c:
	cat lnk > c
