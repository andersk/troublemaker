# A sub-make with MAKELEVEL reset must still be one level down.
all: s out rd
s:
	env -u MAKELEVEL $(MAKE) -s -C sub
out:
	echo top > out.txt
rd:
	cat shared.txt > rd
