all: user depinstall
depinstall: ../include/h.h
../include/h.h: h.h
	mkdir -p ../include
	cp h.h $@
user:
	cat ../include/h.h > user
