// tests/power_blocks.py loads this into lemmadb with LD_PRELOAD, so that each flush and each answer comes by here. It
// gets a line of 256 bytes in the file FLUSHES or ANSWERS. The flush with the number LEAVE_OUT, counted over all
// starts, never gets to Linux, but the program hears that it went well. While there is a file KILL, the program is
// killed instead of flushing anything.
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
  if (note("FLUSHES", call, path) == atol(getenv("LEAVE_OUT"))) return 0;
  return ((int (*)(int))dlsym(RTLD_NEXT, call))(file);
}

int fsync(int file) { return flush("fsync", file); }
int fdatasync(int file) { return flush("fdatasync", file); }

// Rust sends each answer with this. Its line has the port of the client.
ssize_t send(int to, const void *answer, size_t size, int flags) {
  struct sockaddr_in client;
  char port[6];
  if (getpeername(to, (struct sockaddr *)&client, &(socklen_t){sizeof client}) == 0) {
    snprintf(port, sizeof port, "%d", ntohs(client.sin_port));
    note("ANSWERS", "send", port);
  }
  return sendto(to, answer, size, flags, NULL, 0);
}
