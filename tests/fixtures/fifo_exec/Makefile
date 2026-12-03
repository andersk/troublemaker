# Executing a FIFO fails; looking for a #! line in it mustn't wait for a
# writer.
all:
	mkfifo p
	chmod +x p
	-./p
	touch all
