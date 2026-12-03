# a changes the mode of a file it has already removed, through a descriptor
# that's still open; the file no longer has a name to record.
all: a
a:
	python3 -c 'import os; fd = os.open("scratch.tmp", os.O_RDWR | os.O_CREAT); os.unlink("scratch.tmp"); os.fchmod(fd, 0o600); os.fchown(fd, -1, -1); os.utime(fd)'
	touch $@
