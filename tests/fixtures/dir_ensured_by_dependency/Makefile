# a and b each make sure obj exists. prog writes into obj, and depends on b
# but not on a, which (at -j1) is the one that creates obj.
all: a b prog
a:
	mkdir -p obj
	echo a > obj/a
b:
	mkdir -p obj
	echo b > obj/b
prog: b
	cat obj/b > obj/prog
