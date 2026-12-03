# w changes the mode of a source file that r reads, and f does through a
# file descriptor opened for reading; p creates a FIFO that q looks for.
all: r w f p q
r:
	cat tool.sh > r
w:
	chmod u+x tool.sh
f:
	python3 -c 'import os; os.fchmod(os.open("tool.sh", os.O_RDONLY), 0o755)'
p:
	mkfifo fifo
q:
	sleep 0.2; test -p fifo
