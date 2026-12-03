# out runs tool, which another target builds, without depending on it. The
# command has no shell syntax, so make runs the program itself, without a
# shell. (Waiting for delay gives tool time to be built first, even at -j4.)
all: tool out
tool:
	cp "$$(command -v sh)" tool.tmp
	mv tool.tmp tool
out: delay
	./tool -c :
delay:
	sleep 1
