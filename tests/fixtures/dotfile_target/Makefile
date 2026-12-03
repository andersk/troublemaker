# c reads .config, which another target makes, without depending on it. At
# -j1, c runs first and fails.
all: c .config
.config:
	echo config > .config
c:
	cat .config > c
