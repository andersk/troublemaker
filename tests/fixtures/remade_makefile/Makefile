# Make remakes gen.mk, an included makefile, before anything else, so out
# can use what its rule made without depending on it.
include gen.mk
all: out
gen.mk:
	echo X=1 > $@
	mkdir -p d
	echo hi > side.txt
out:
	cat gen.mk side.txt > d/out
