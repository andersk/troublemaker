# Make remakes gen.mk on every run under -B, even though its rule leaves it
# unchanged; the database queries must not run that rule again.
include gen.mk
all: sub
sub:
	$(MAKE) -f Makefile done
done:
	@:
gen.mk:
	echo remade >> log
