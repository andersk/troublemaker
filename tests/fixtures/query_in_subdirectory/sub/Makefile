# Reading the rules fails once the build has run.
ifneq ($(wildcard built),)
$(error no rules now)
endif
built:
	touch built
