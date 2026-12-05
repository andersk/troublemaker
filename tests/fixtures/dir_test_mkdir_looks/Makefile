# Like dir_test, but obj's creator looks for it before creating it, in the
# same process, as uutils's mkdir does. That isn't the recipe looking first
# (`test -d obj || mkdir obj`), so e and r still need to depend on obj.
all: obj e r
obj:
	python3 -c 'import os; os.path.isdir("obj") or os.mkdir("obj")'
e: delay
	test -d obj && touch e
r: e
	touch obj/r
delay:
	sleep 1
