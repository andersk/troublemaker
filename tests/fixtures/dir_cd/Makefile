# a writes into obj, which obj creates, without depending on it. Its `cd
# obj` looks at obj, but wouldn't create it. (Waiting for delay makes obj
# come first, even at -j4.)
all: obj a
obj:
	mkdir obj
a: delay
	cd obj && touch a
delay:
	sleep 1
