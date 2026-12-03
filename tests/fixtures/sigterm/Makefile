# `a` stops on SIGTERM; `b` ignores it.
all: a b
a:
	echo $$$$ > a.pid; exec sleep 60
b:
	trap "" TERM; echo $$$$ > b.pid; exec sleep 60
