# Like OpenAFS: make runs twice in sub. The first run installs a header;
# the second reads it, without depending on its rule (up to date by then).
all: build
headers:
	$(MAKE) -C sub depinstall
build: headers
	$(MAKE) -C sub all
