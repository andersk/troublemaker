# A file name with a `$` in it, as Java's inner classes have.
all: jar
jar: classes
	cat 'Foo$$Bar.class' Foo.class > jar
classes: Foo$$Bar.class Foo.class
Foo$$Bar.class Foo.class:
	echo x > '$@'
