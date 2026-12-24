// tests/power_blocks.py loads this into lemmadb with LD_PRELOAD, so that each flush and each answer comes by here. The
// files FLUSHES and ANSWERS get a line of 256 bytes for each. The flush with the number LEAVE_OUT, counted over all
// starts, never gets to Linux, but the program hears that it went well. While there is a file KILL, the program is killed
// instead of flushing anything.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>

// Writes down a call, what it is about and when it began, and gives the number of the line.
static long note(const char *file, const char *call, const char *about) {
  struct timespec now;
  char line[257];
  clock_gettime(CLOCK_MONOTONIC, &now);
  snprintf(line, sizeof line, "%-10s%-225s%20lld\n", call, about, now.tv_sec * 1000000000LL + now.tv_nsec);
  int notes = open(getenv(file), O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
  if (write(notes, line, 256) != 256) abort();
  long number = lseek(notes, 0, SEEK_CUR) / 256;
  close(notes);
  return number;
}

static int flush(const char *call, int file) {
  if (access(getenv("KILL"), F_OK) == 0) raise(SIGKILL);
  char link[40], path[200] = "";
  snprintf(link, sizeof link, "/proc/self/fd/%d", file);
  if (readlink(link, path, sizeof path - 1) < 0) abort();
  long number = note("FLUSHES", call, path);
  return number == atol(getenv("LEAVE_OUT")) ? 0 : ((int (*)(int))dlsym(RTLD_NEXT, call))(file);
}

int fsync(int file) { return flush("fsync", file); }
int fdatasync(int file) { return flush("fdatasync", file); }

// Rust sends all answers with this. The line has the port of the client.
ssize_t send(int to, const void *answer, size_t size, int flags) {
  struct sockaddr_in client = {0};
  char port[10];
  getpeername(to, (struct sockaddr *)&client, &(socklen_t){sizeof client});
  snprintf(port, sizeof port, "%d", ntohs(client.sin_port));
  note("ANSWERS", "send", port);
  return ((ssize_t (*)(int, const void *, size_t, int))dlsym(RTLD_NEXT, "send"))(to, answer, size, flags);
}
