# Fails only under -q, as in the database query.
ifneq ($(findstring q,$(firstword $(MAKEFLAGS))),)
$(error refusing to run under -q)
endif
all:
	@:
