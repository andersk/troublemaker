# c reads a through the 32-bit system call ABI, without depending on a.
all: a c
abi: abi.c
	$(CC) -O -no-pie -o $@ abi.c
a:
	echo hi > a
c: abi
	./abi i386 a && touch c
