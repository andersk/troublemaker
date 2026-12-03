import os, random, signal, time
for _ in range(30):
    pid = os.fork()
    if pid == 0:
        while True:
            if os.fork() == 0:
                os._exit(0)
            try:
                while os.waitpid(-1, os.WNOHANG)[0]:
                    pass
            except ChildProcessError:
                pass
    time.sleep(0.003 + random.random() * 0.003)
    os.kill(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
