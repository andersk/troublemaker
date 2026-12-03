# Once the build has run, reading the makefile starts a program that keeps
# make's standard error open after make exits.
ifneq ($(wildcard built),)
$(shell sleep 10 >/dev/null &)
endif
built:
	touch built
