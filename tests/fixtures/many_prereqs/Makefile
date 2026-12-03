# $^ is too long for one environment string (128 KiB).
OBJS := $(foreach i,$(shell seq 1 3000),some/fairly/long/directory/name/for/object/files/object_$(i).o)
all: $(OBJS)
	@echo linked $(words $^) objects > all
.PHONY: $(OBJS)
$(OBJS): ;
