/* Open a file for reading with the i386 or x32 system call ABI. A static
   string in a non-PIE program has an address that fits in 32 bits. Exits
   with 77 if the kernel doesn't support the ABI. */
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <sys/syscall.h>

int main(int argc, char **argv) {
    static char path[4096];
    if (argc != 3 || strlen(argv[2]) >= sizeof path) return 2;
    strcpy(path, argv[2]);
    long ret;
    if (strcmp(argv[1], "i386") == 0) {
        /* open(path, O_RDONLY) */
        __asm__ volatile("int $0x80" : "=a"(ret) : "a"(5), "b"(path), "c"(O_RDONLY) : "memory");
    } else {
        ret = syscall(0x40000000 | SYS_open, path, O_RDONLY);
        if (ret == -1) ret = -errno;
    }
    if (ret == -ENOSYS) return 77;
    if (ret < 0) { fprintf(stderr, "open: %s\n", strerror(-ret)); return 1; }
    return 0;
}
