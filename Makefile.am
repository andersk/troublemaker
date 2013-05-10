AM_CPPFLAGS = '-DTROUBLEMAKER_MK="$(pkgdatadir)/troublemaker.mk"'

bin_PROGRAMS = troublemaker
troublemaker_SOURCES = \
	fanotify.h \
	troublemaker.cc \
	troublemaker.h \
	process.h

dist_pkgdata_DATA = troublemaker.mk

install-exec-hook:
	-chown root $(bindir)/troublemaker && chmod u+s $(bindir)/troublemaker
