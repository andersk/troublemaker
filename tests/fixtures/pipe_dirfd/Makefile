# openat(pipe_fd, "x", O_CREAT|O_WRONLY) fails with ENOTDIR, but the tracer
# looks the path up before the call runs, relative to /proc/PID/fd/N, which
# reads as `pipe:[...]`.
all:
	python3 -c 'import os; r, w = os.pipe(); exec("try: os.open(\"x\", os.O_CREAT | os.O_WRONLY, dir_fd=r)\nexcept NotADirectoryError: pass")'
	touch all
