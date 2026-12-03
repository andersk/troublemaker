# Every make updates ver.mk, through a temporary file of the same name, as
# the Linux kernel does. The makes run one after another; so must the
# queries for their rules.
all:
	$(MAKE) a
	$(MAKE) b
	$(MAKE) c
	$(MAKE) d
a b c d:
	@echo $@
include ver.mk
ver.mk: FORCE
	@echo 'VERSION := 1' > ver.mk.tmp; sleep 0.2; \
	if cmp -s ver.mk.tmp ver.mk; then rm ver.mk.tmp; else mv ver.mk.tmp ver.mk; fi
FORCE:
.PHONY: all a b c d
