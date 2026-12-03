/* Counts the SIGTERMs it handles, in a file named `handled`, while threads
   keep running. Created `ready` once they are. */
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <unistd.h>

static void handler(int sig) {
    int fd = open("handled", O_WRONLY | O_CREAT | O_APPEND, 0644);
    write(fd, "x\n", 2);
    close(fd);
}

static void *spin(void *arg) {
    for (;;)
        ;
    return 0;
}

int main(void) {
    pthread_t thread;
    signal(SIGTERM, handler);
    for (int i = 0; i < 8; i++)
        pthread_create(&thread, 0, spin, 0);
    close(open("ready", O_WRONLY | O_CREAT, 0644));
    for (int i = 0; i < 20; i++)
        usleep(50000);
    return 0;
}
