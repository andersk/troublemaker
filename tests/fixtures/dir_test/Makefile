# e checks for obj and r writes into it, after e; neither would create it,
# so both must depend on obj. (Waiting for delay makes obj come first, even
# at -j4.)
all: obj e r
obj:
	mkdir obj
e: delay
	test -d obj && touch e
r: e
	touch obj/r
delay:
	sleep 1
