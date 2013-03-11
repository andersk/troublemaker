#include <sys/fanotify.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <algorithm>
#include <cerrno>
#include <climits>
#include <csignal>
#include <cstddef>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <exception>
#include <fcntl.h>
#include <fstream>
#include <iostream>
#include <sched.h>
#include <sstream>
#include <stdexcept>
#include <string>
#include <tr1/unordered_set>
#include <tr1/unordered_map>
#include <unistd.h>
#include <utility>
#include <vector>

using namespace std;
using namespace std::tr1;

runtime_error die_errno(const string &s)
{
    return runtime_error(s + ": " + strerror(errno));
}

string read_file(const char *path)
{
    ostringstream ss;
    ifstream file(path);
    ss << file.rdbuf();
    if (!file)
	throw runtime_error(string("could not read ") + path);
    return ss.str();
}

string my_readlink(const char *path)
{
    ssize_t len = PATH_MAX - 1;
    while (true) {
	vector<char> buf(len + 1);
	len = TEMP_FAILURE_RETRY(readlink(path, buf.data(), buf.size()));
	if (len == -1)
	    throw die_errno("readlink");
	if (size_t(len) < buf.size())
	    return string(buf.data(), len);
    }
}

const string env_prefix = "TROUBLEMAKER_";

struct Target;

typedef unordered_map<string, Target> Make;

struct File {
    string name;
    unordered_set<Target *> writers, readers;
    unordered_set<Make *> writer_makes;
};

typedef unordered_map<string, File> Files;

struct Target {
    string name;
    unordered_set<Target *> deps;
    Make *owner;
};

typedef unordered_map<
    string /* CURDIR */,
    unordered_map<
	string /* MAKEFILE_LIST */,
	unordered_map<
	    string /* MAKECMDGOALS */,
	    unordered_map<
		string /* MAKE_RESTARTS */,
		Make
		>
	    >
	>
    > Makes;

string get_var(unordered_map<string, string> env, int level, string var)
{
    ostringstream key;
    key << env_prefix << level << '_' << var;
    return env[key.str()];
}

struct ProcData {
    string env_str;
    vector<Target *> targets;
    unordered_map<dev_t, unordered_multimap<ino_t, File *> > files;

    void open(Makes &all_makes, const struct stat &st, const string &new_env_str, File &file)
    {
	if (env_str != new_env_str) {
	    unordered_map<string, string> env;
	    env_str = new_env_str;
	    env.clear();
	    int makelevel = 0;
	    for (string::const_iterator i = new_env_str.begin(), j; i < new_env_str.end(); i = j + 1) {
		j = find(i, new_env_str.end(), '\0');
		string::const_iterator k = find(i, j, '=');
		if (k == j)
		    continue;
		string key = string(i, k);
		if (key == "MAKELEVEL")
		    istringstream(string(k + 1, j)) >> makelevel;
		else if (key.compare(0, env_prefix.size(), env_prefix) == 0)
		    env.insert(make_pair(key, string(k + 1, j)));
	    }
	    targets.resize(makelevel);
	    for (int level = 0; level < makelevel; level++) {
		string curdir = get_var(env, level, "CURDIR");
		string makefile_list = get_var(env, level, "MAKEFILE_LIST");
		string makecmdgoals = get_var(env, level, "MAKECMDGOALS");
		string make_restarts = get_var(env, level, "MAKE_RESTARTS");
		string normal_deps = get_var(env, level, "^");
		string order_deps = get_var(env, level, "|");
		Make &make = all_makes[curdir][makefile_list][makecmdgoals][make_restarts];
		string t = get_var(env, level, "@");
		Target &target = make[t];
		target.name = curdir + ":" + t; // + "(" + normal_deps + ")";
		target.owner = &make;
		istringstream deps(normal_deps + " " + order_deps);
		string dep;
		while (deps >> dep) {
		    Make::iterator d = make.find(dep);
		    if (d != make.end())
			target.deps.insert(&d->second);
		}
		targets[level] = &target;
		//clog << &target << ' ' << curdir << ':' << makefile_list << ':' << makecmdgoals << ':' << make_restarts << ':' << t << endl;
	    }
	}
	files[st.st_dev].insert(make_pair(st.st_ino, &file));
    }

    void close(const struct stat &st, bool write)
    {
	unordered_multimap<ino_t, File *> m = files[st.st_dev];
	unordered_multimap<ino_t, File *>::iterator i = m.find(st.st_ino);
	if (i == m.end())
	    return;
	File &file = *i->second;

	if (!file.writers.empty()) {
	    for (vector<Target *>::const_iterator t = targets.begin(); t != targets.end(); ++t) {
		if (file.writers.find(*t) != file.writers.end())
		    continue;
		if (file.writer_makes.find((*t)->owner) == file.writer_makes.end())
		    break;
		deque<Target *> q;
		unordered_set<Target *> visited;
		q.push_back(*t);
		visited.insert(*t);
		while (!q.empty()) {
		    Target &target = *q.back();
		    if (file.writers.find(&target) != file.writers.end() ||
			file.readers.find(&target) != file.readers.end())
			break;
		    q.pop_back();
		    for (unordered_set<Target *>::const_iterator t1 = target.deps.begin();
			 t1 != target.deps.end(); ++t1) {
			if (visited.find(*t1) == visited.end()) {
			    q.push_back(*t1);
			    visited.insert(*t1);
			}
		    }
		}
		if (q.empty()) {
		    clog << "bad read: " << file.name << endl;
		    clog << " written by";
		    for (unordered_set<Target *>::const_iterator t1 = file.writers.begin();
			 t1 != file.writers.end(); t1++)
			if ((*t1)->owner == (*t)->owner)
			    clog << " " << (*t1)->name;
		    clog << endl;
		    clog << " read by " << (*t)->name << endl;
		    clog << "  (depends:";
		    for (unordered_set<Target *>::const_iterator t1 = (*t)->deps.begin();
			 t1 != (*t)->deps.end(); t1++)
			clog << " " << (*t1)->name;
		    clog << ")" << endl;
		}
		break;
	    }
	}

	if (write) {
	    deque<Target *> q;
	    unordered_set<Target *> visited;
	    for (vector<Target *>::const_iterator t = targets.begin(); t != targets.end(); ++t) {
		q.push_back(*t);
		visited.insert(*t);
	    }
	    while (!file.readers.empty() && !q.empty()) {
		Target &target = *q.back();
		q.pop_back();
		file.readers.erase(&target);
		for (unordered_set<Target *>::const_iterator t1 = target.deps.begin();
		     t1 != target.deps.end(); ++t1) {
		    if (visited.find(*t1) == visited.end()) {
			q.push_back(*t1);
			visited.insert(*t1);
		    }
		}
	    }
	    if (!file.readers.empty()) {
		clog << "bad write: " << file.name << endl;
		file.readers.clear();
	    }
	    file.writers.clear();
	    file.writer_makes.clear();
	    for (vector<Target *>::const_iterator t = targets.begin(); t != targets.end(); ++t) {
		file.writers.insert(*t);
		file.writer_makes.insert((*t)->owner);
	    }
	} else {
	    for (vector<Target *>::const_iterator t = targets.begin(); t != targets.end(); ++t)
		file.readers.insert(*t);
	}

	m.erase(i);
    }
};

struct Collector
{
    Makes all_makes;
    Files all_files;
    unordered_map<pid_t, ProcData> procs;

    void event(int fan_fd, const struct fanotify_event_metadata &event)
    {
	if (event.vers < FANOTIFY_METADATA_VERSION)
	    throw runtime_error("kernel fanotify version too old");

	if (event.mask & (FAN_OPEN_PERM | FAN_CLOSE)) {
	    struct stat st;
	    if (fstat(event.fd, &st) != 0)
		throw die_errno("fstat");
	    ProcData &proc = procs[event.pid];

	    if (event.mask & FAN_OPEN_PERM) {
		ostringstream fd_filename;
		fd_filename << "/proc/self/fd/" << event.fd;
		string filename = my_readlink(fd_filename.str().c_str());

		string env;
		if ((st.st_mode & (S_IXUSR | S_IFDIR)) == S_IXUSR) {
		    // FIXME: Trying to read /proc/PID/environ from a
		    // process in mid-exec() will deadlock!
		    clog << "skipping executable " << filename << endl;
		} else {
		    ostringstream env_filename;
		    env_filename << "/proc/" << event.pid << "/environ";
		    env = read_file(env_filename.str().c_str());
		}
		File &file = all_files[filename];
		file.name = filename;
		proc.open(all_makes, st, env, file);
	    } else if (event.mask & FAN_CLOSE) {
		proc.close(st, event.mask & FAN_CLOSE_WRITE);
	    }
	} else if (event.mask & FAN_Q_OVERFLOW) {
	    clog << "warning: fanotify queue overflow" << endl;
	}

	if (event.mask & FAN_ALL_PERM_EVENTS) {
	    struct fanotify_response response;
	    response.fd = event.fd;
	    response.response = FAN_ALLOW;
	    if (TEMP_FAILURE_RETRY(write(fan_fd, &response, sizeof(response))) !=
		sizeof(response))
		throw runtime_error("could not write fanotify response");
	}

	if (event.fd != FAN_NOFD)
	    if (TEMP_FAILURE_RETRY(close(event.fd)) != 0)
		clog << "close: " << strerror(errno) << endl;
    }
};

Collector collect(int fan_fd)
{
    Collector collector;
    while (true) {
	char buf[4096];
	int len;
	len = read(fan_fd, buf, sizeof(buf));
	if (len == -1) {
	    if (errno == EAGAIN || errno == EWOULDBLOCK)
		break;
	    else if (errno == EINTR)
		continue;
	    else
		throw die_errno("read");
	}

	for (const struct fanotify_event_metadata *event = reinterpret_cast<const struct fanotify_event_metadata *>(buf);
	     FAN_EVENT_OK(event, len); event = FAN_EVENT_NEXT(event, len))
	    collector.event(fan_fd, *event);
    }
    return collector;
}

int fan_fd;

void sigchld_handler(int)
{
    fcntl(fan_fd, F_SETFL, fcntl(fan_fd, F_GETFL) | O_NONBLOCK);
}

int main(int argc, char **argv)
{
    if (getenv("MAKELEVEL") != NULL)
	throw runtime_error("cannot run inside make");

    if (unshare(CLONE_NEWNS) != 0)
	throw die_errno("unshare");
    if (mount(".", ".", NULL, MS_MGC_VAL | MS_BIND, NULL) != 0)
	throw die_errno("mount");
    if (chdir(get_current_dir_name()) != 0)
	throw die_errno("chdir");

    fan_fd = fanotify_init(FAN_CLOEXEC | FAN_CLASS_CONTENT, O_RDONLY | O_CLOEXEC);
    if (fan_fd == -1)
	throw die_errno("fanotify_init");

    if (seteuid(getuid()) != 0)
	throw die_errno("setuid");

    if (fanotify_mark(fan_fd, FAN_MARK_ADD | FAN_MARK_MOUNT, FAN_OPEN_PERM | FAN_CLOSE | FAN_ONDIR, AT_FDCWD, ".") != 0)
	throw die_errno("fanotify_mark");

    if (setenv("MAKEFILES", TROUBLEMAKER_MK, 1) != 0)
	throw die_errno("setenv");
    vector<const char *> argv2;
    argv2.reserve(1 + argc);
    argv2.push_back("make");
    argv2.insert(argv2.end(), argv + 1, argv + argc + 1);

    struct sigaction act_chld;
    act_chld.sa_handler = sigchld_handler;
    if (sigemptyset(&act_chld.sa_mask) != 0)
	throw die_errno("sigemptyset");
    act_chld.sa_flags = SA_NOCLDSTOP;
    if (sigaction(SIGCHLD, &act_chld, NULL) != 0)
	throw die_errno("sigaction");

    struct sigaction act_int, oldact_int;
    act_int.sa_handler = SIG_IGN;
    if (sigemptyset(&act_int.sa_mask) != 0)
	throw die_errno("sigemptyset");
    act_int.sa_flags = 0;
    if (sigaction(SIGINT, &act_int, &oldact_int) != 0)
	throw die_errno("sigaction");

    pid_t pid = TEMP_FAILURE_RETRY(fork());
    if (pid == -1) {
	throw die_errno("fork");
    } else if (pid == 0) {
	sigaction(SIGINT, &oldact_int, NULL);
	execvp(argv2[0], const_cast<char *const *>(argv2.data()));
	clog << argv2[0] << ": " << strerror(errno) << endl;
	_exit(-1);
    }

    try {
	collect(fan_fd);
	if (TEMP_FAILURE_RETRY(close(fan_fd)) != 0)
	    clog << "close: " << strerror(errno) << endl;
    } catch (exception &) {
	if (TEMP_FAILURE_RETRY(close(fan_fd)) != 0)
	    clog << "close: " << strerror(errno) << endl;
	if (TEMP_FAILURE_RETRY(waitpid(pid, NULL, 0)) == -1)
	    throw die_errno("waitpid");
	throw;
    };

    int status;
    if (TEMP_FAILURE_RETRY(waitpid(pid, &status, 0)) == -1)
	throw die_errno("waitpid");
    sigaction(SIGINT, &oldact_int, NULL);

    if (WIFEXITED(status))
	exit(WEXITSTATUS(status));
    if (WIFSIGNALED(status))
	raise(WTERMSIG(status));
    throw runtime_error("weird exit");
}
