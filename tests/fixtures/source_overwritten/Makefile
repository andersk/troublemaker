# r declares config, but that doesn't order it after w, which overwrites it.
all: r w
r: config
	cat config > r
w:
	echo new > config; touch w
