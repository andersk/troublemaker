# Like automake: the outer make brings config.h up to date (here, it was
# already) before running make again for the rest. use reads config.h
# without depending on it, but config.h's rule can't run in the inner make.
all: config.h
	$(MAKE) build
build: config.h use
config.h:
	echo '#define X 1' > config.h
use:
	cat config.h > use
