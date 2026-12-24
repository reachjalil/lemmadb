// tests/power_blocks.py loads this into lemmadb with LD_PRELOAD, so that each flush comes by here. The file FLUSHES has
// a line of 256 bytes for each. The one with the number LEAVE_OUT, counted over all starts, never gets to Linux, but
// the program hears that it went well. While there is a file KILL, the program is killed instead of flushing anything.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

static int flush(const char *call, int file) {
  if (access(getenv("KILL"), F_OK) == 0) raise(SIGKILL);
  char link[40], path[200] = "", line[257];
  snprintf(link, sizeof link, "/proc/self/fd/%d", file);
  if (readlink(link, path, sizeof path - 1) < 0) abort();
  snprintf(line, sizeof line, "%-10s%-245s\n", call, path);
  int notes = open(getenv("FLUSHES"), O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
  if (write(notes, line, 256) != 256) abort();
  long number = lseek(notes, 0, SEEK_CUR) / 256;
  close(notes);
  return number == atol(getenv("LEAVE_OUT")) ? 0 : ((int (*)(int))dlsym(RTLD_NEXT, call))(file);
}

int fsync(int file) { return flush("fsync", file); }
int fdatasync(int file) { return flush("fdatasync", file); }
