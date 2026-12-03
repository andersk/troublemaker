# The injected snippet must not show up in MAKEFILE_LIST, or cause warnings.
SELF := $(firstword $(MAKEFILE_LIST))
X := $(shell true)
all:
	test "$(SELF)" = Makefile
	touch all
