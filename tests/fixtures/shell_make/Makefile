# A make run while this one reads its makefiles, which races inside, and
# prints anything on standard output to standard error.
X := $(shell $(MAKE) -s -C gen >&2)
all:
	cat gen/a > all
