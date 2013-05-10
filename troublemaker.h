#ifndef TROUBLEMAKER_H
#define TROUBLEMAKER_H

#include <cerrno>
#include <cstring>
#include <stdexcept>
#include <string>

using namespace std;

runtime_error die_errno(const string &s)
{
    return runtime_error(s + ": " + strerror(errno));
}

#endif /* TROUBLEMAKER_H */
