# For sub/libfoo.a, make expects the recipe to make libsub/foo.so too, not
# sub/libfoo.so, so it runs the recipe again for that.
all: sub/libfoo.a sub/libfoo.so
lib%.a lib%.so: %.c
	sleep 0.2; touch sub/libfoo.a sub/libfoo.so
