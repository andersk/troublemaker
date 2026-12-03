# x names bar by another spelling. Make treats it as a different target,
# which the empty rule lets it consider made, so it doesn't order x after
# bar. y does the same through stage.
all: bar x y
x: $(CURDIR)/bar
	cat bar > x 2>/dev/null; true
y: stage
	cat bar > y 2>/dev/null; true
stage: $(CURDIR)/bar
$(CURDIR)/bar:
bar:
	echo hi > bar
