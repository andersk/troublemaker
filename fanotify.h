#ifndef FANOTIFY_H
#define FANOTIFY_H

#include "troublemaker.h"
#include <sys/fanotify.h>
#include <cerrno>
#include <cstring>
#include <fcntl.h>
#include <iostream>
#include <stdexcept>
#include <stdint.h>
#include <unistd.h>

struct FANotify {
    const int fan_fd;

    FANotify(unsigned int flags, unsigned int event_f_flags) :
	fan_fd(fanotify_init(flags, event_f_flags))
    {
	if (fan_fd == -1)
	    throw die_errno("fanotify_init");
    }

    virtual ~FANotify()
    {
	if (TEMP_FAILURE_RETRY(close(fan_fd)) != 0)
	    clog << "close: " << strerror(errno) << endl;
    }

    void mark(unsigned int flags, uint64_t mask, int dfd, const char *pathname)
    {
	if (fanotify_mark(fan_fd, flags, mask, dfd, pathname) != 0)
	    throw die_errno("fanotify_mark");
    }

    void poll()
    {
	while (true) {
	    char buf[4096];
	    int len = TEMP_FAILURE_RETRY(read(fan_fd, buf, sizeof(buf)));
	    if (len == -1) {
		if (errno == EAGAIN || errno == EWOULDBLOCK)
		    return;
		else
		    throw die_errno("read");
	    }

	    for (const struct fanotify_event_metadata *event = reinterpret_cast<const struct fanotify_event_metadata *>(buf);
		 FAN_EVENT_OK(event, len); event = FAN_EVENT_NEXT(event, len))
		on_event(*event);
	}
    }

    void set_blocking(bool blocking)
    {
	if (fcntl(fan_fd, F_SETFL,
		  (fcntl(fan_fd, F_GETFL) & ~O_NONBLOCK) |
		  (blocking ? 0 : O_NONBLOCK)) != 0)
	    throw die_errno("fcntl");
    }

    void respond(struct fanotify_response &response)
    {
	if (TEMP_FAILURE_RETRY(write(fan_fd, &response, sizeof(response))) !=
	    sizeof(response))
	    throw runtime_error("could not write fanotify response");
    }

    virtual void on_event(const struct fanotify_event_metadata &event) = 0;
};

#endif
