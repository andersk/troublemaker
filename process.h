#ifndef PROCESS_H
#define PROCESS_H

#include "troublemaker.h"

#include <csignal>
#include <cstddef>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

struct ChildProcess {
    const int pid;

    ChildProcess(pid_t pid) : pid(pid) {}

    ~ChildProcess()
    {
	wait();
    }

    int wait()
    {
	int status;
	if (TEMP_FAILURE_RETRY(waitpid(pid, &status, 0)) == -1)
	    throw die_errno("waitpid");
	return status;
    }
};

struct PushSigAction {
    const int signum;
    struct sigaction oldact;

    PushSigAction(int signum, struct sigaction act) :
	signum(signum)
    {
	if (sigaction(signum, &act, &oldact) != 0)
	    throw die_errno("sigaction");
    }

    ~PushSigAction()
    {
	restore();
    }

    void restore()
    {
	sigaction(signum, &oldact, NULL);
    }
};

extern inline struct sigaction act_ignore()
{
    struct sigaction act;
    act.sa_handler = SIG_IGN;
    if (sigemptyset(&act.sa_mask) != 0)
	throw die_errno("sigemptyset");
    act.sa_flags = 0;
    return act;
}

#endif
