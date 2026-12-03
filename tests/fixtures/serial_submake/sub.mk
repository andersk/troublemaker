all: x y
x:
	echo x > shared
y:
	cat shared > y
