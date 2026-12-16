#if !defined(_WIN32)
/* waitid, sigaction and the pipe flags are POSIX; CLOCK_MONOTONIC needs the
 * rest. Shims build with -std=c11. */
#define _XOPEN_SOURCE 700
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#else
#define _GNU_SOURCE
#endif
#endif

#include "slug_os_process.h"

#include <stdatomic.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if !defined(_WIN32)

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

extern char **environ;

struct slug_process_run {
  /* One for the VM until it releases the run, one for the thread. */
  atomic_int references;
  pthread_mutex_t lock;
  /* The program's process, which leads its own group; 0 before it starts.
   * Guarded by `lock`, with `reaped` and `killed`. */
  pid_t pid;
  bool reaped;
  bool killed;
  struct slug_process_run *previous;
  struct slug_process_run *next;

  char **argv;
  char **envp;
  char *program;
  char *directory;
  uint8_t *input;
  size_t input_length;
  int64_t timeout_ms;
  size_t max_bytes;
  slug_producer *reply;
};

/* ---- Running programs ------------------------------------------------ */

/* The runs whose program may still be alive, killed when the process exits so
 * that a terminal's Ctrl-C, which does not reach their groups, leaves none. */
static pthread_mutex_t registry_lock = PTHREAD_MUTEX_INITIALIZER;
static slug_process_run *registry = NULL;
static pthread_once_t exit_once = PTHREAD_ONCE_INIT;

static void kill_group(slug_process_run *run) {
  /* Under run->lock. A reaped program's number may belong to another. */
  if (run->pid > 0 && !run->reaped) kill(-run->pid, SIGKILL);
}

static void kill_all(void) {
  slug_process_run *run;
  pthread_mutex_lock(&registry_lock);
  for (run = registry; run != NULL; run = run->next) {
    pthread_mutex_lock(&run->lock);
    run->killed = true;
    kill_group(run);
    pthread_mutex_unlock(&run->lock);
  }
  pthread_mutex_unlock(&registry_lock);
}

static void register_exit(void) { atexit(kill_all); }

static void registry_add(slug_process_run *run) {
  pthread_once(&exit_once, register_exit);
  pthread_mutex_lock(&registry_lock);
  run->previous = NULL;
  run->next = registry;
  if (registry != NULL) registry->previous = run;
  registry = run;
  pthread_mutex_unlock(&registry_lock);
}

static void registry_remove(slug_process_run *run) {
  pthread_mutex_lock(&registry_lock);
  if (run->previous != NULL) {
    run->previous->next = run->next;
  } else {
    registry = run->next;
  }
  if (run->next != NULL) run->next->previous = run->previous;
  pthread_mutex_unlock(&registry_lock);
}

static void free_strings(char **strings) {
  size_t i;
  if (strings == NULL) return;
  for (i = 0; strings[i] != NULL; i++) free(strings[i]);
  free(strings);
}

static void run_unref(slug_process_run *run) {
  if (atomic_fetch_sub(&run->references, 1) == 1) {
    free_strings(run->argv);
    free_strings(run->envp);
    free(run->program);
    free(run->directory);
    free(run->input);
    pthread_mutex_destroy(&run->lock);
    free(run);
  }
}

/* ---- Replies ---------------------------------------------------------- */

static void reply_items(slug_process_run *run, const slug_producer_item *items, size_t count) {
  slug_producer_send_list(run->reply, items, count);
  slug_producer_release(run->reply);
  run->reply = NULL;
}

static void reply_status(slug_process_run *run, int64_t status) {
  slug_producer_item item = slug_producer_item_i64(status);
  reply_items(run, &item, 1);
}

static void reply_failed(slug_process_run *run, int error) {
  const char *message = strerror(error);
  slug_producer_item items[3];
  items[0] = slug_producer_item_i64(SLUG_PROCESS_FAILED);
  items[1] = slug_producer_item_i64(error);
  items[2] = slug_producer_item_text(message, strlen(message));
  reply_items(run, items, 3);
}

typedef struct {
  uint8_t *data;
  size_t length;
  size_t capacity;
} buffer;

static const char *signal_name(int number, char *scratch, size_t size) {
  switch (number) {
    case SIGHUP: return "HUP";
    case SIGINT: return "INT";
    case SIGQUIT: return "QUIT";
    case SIGILL: return "ILL";
    case SIGABRT: return "ABRT";
    case SIGFPE: return "FPE";
    case SIGKILL: return "KILL";
    case SIGSEGV: return "SEGV";
    case SIGPIPE: return "PIPE";
    case SIGALRM: return "ALRM";
    case SIGTERM: return "TERM";
    case SIGUSR1: return "USR1";
    case SIGUSR2: return "USR2";
    case SIGBUS: return "BUS";
    default: snprintf(scratch, size, "SIG%d", number); return scratch;
  }
}

/* ---- Finding the program ---------------------------------------------- */

static const char *variable(char *const *envp, const char *name) {
  size_t length = strlen(name);
  size_t i;
  for (i = 0; envp[i] != NULL; i++) {
    if (strncmp(envp[i], name, length) == 0 && envp[i][length] == '=') return envp[i] + length + 1;
  }
  return NULL;
}

static bool is_executable_file(const char *path) {
  struct stat details;
  return stat(path, &details) == 0 && S_ISREG(details.st_mode) && access(path, X_OK) == 0;
}

/* The program's path: `name` itself when it holds a separator, and otherwise
 * the first executable `name` in a PATH directory. NULL when there is none. */
static char *find_program(const char *name, char *const *envp) {
  const char *path;
  size_t name_length = strlen(name);
  if (name_length == 0) return NULL;
  if (strchr(name, '/') != NULL) {
    char *copy = malloc(name_length + 1);
    if (copy != NULL) memcpy(copy, name, name_length + 1);
    return copy;
  }
  path = variable(envp, "PATH");
  if (path == NULL) path = "/usr/bin:/bin";
  while (true) {
    const char *end = strchr(path, ':');
    size_t directory_length = end == NULL ? strlen(path) : (size_t)(end - path);
    char *candidate = malloc(directory_length + name_length + 2);
    if (candidate == NULL) return NULL;
    if (directory_length == 0) {
      memcpy(candidate, name, name_length + 1);
    } else {
      memcpy(candidate, path, directory_length);
      candidate[directory_length] = '/';
      memcpy(candidate + directory_length + 1, name, name_length + 1);
    }
    if (is_executable_file(candidate)) return candidate;
    free(candidate);
    if (end == NULL) return NULL;
    path = end + 1;
  }
}

/* ---- Pipes ------------------------------------------------------------ */

static bool make_pipe(int fds[2]) {
  if (pipe(fds) != 0) return false;
  fcntl(fds[0], F_SETFD, FD_CLOEXEC);
  fcntl(fds[1], F_SETFD, FD_CLOEXEC);
  return true;
}

static void close_fd(int *fd) {
  if (*fd >= 0) {
    close(*fd);
    *fd = -1;
  }
}

static void set_nonblocking(int fd) {
  int flags = fcntl(fd, F_GETFL, 0);
  if (flags >= 0) fcntl(fd, F_SETFL, flags | O_NONBLOCK);
}

static int64_t now_ms(void) {
  struct timespec now;
  clock_gettime(CLOCK_MONOTONIC, &now);
  return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static bool append(buffer *target, const uint8_t *data, size_t length) {
  if (target->length + length > target->capacity) {
    size_t capacity = target->capacity == 0 ? 4096 : target->capacity;
    uint8_t *grown;
    while (capacity < target->length + length) capacity *= 2;
    grown = realloc(target->data, capacity);
    if (grown == NULL) return false;
    target->data = grown;
    target->capacity = capacity;
  }
  memcpy(target->data + target->length, data, length);
  target->length += length;
  return true;
}

/* ---- The program ------------------------------------------------------ */

/* Starts the program in its own process group. Returns its process number,
 * or -1 with `*error` set: the system's number for a failure to start, or
 * ENOENT when the file to run was not found. */
static pid_t spawn(slug_process_run *run, int in_fd[2], int out_fd[2], int err_fd[2], int *error) {
  int status_fd[2];
  pid_t pid;
  ssize_t got;
  int child_error = 0;
  if (!make_pipe(status_fd)) {
    *error = errno;
    return -1;
  }
  pid = fork();
  if (pid < 0) {
    *error = errno;
    close(status_fd[0]);
    close(status_fd[1]);
    return -1;
  }
  if (pid == 0) {
    sigset_t none;
    int saved;
    setpgid(0, 0);
    sigemptyset(&none);
    sigprocmask(SIG_SETMASK, &none, NULL);
    if (dup2(in_fd[0], 0) < 0 || dup2(out_fd[1], 1) < 0 || dup2(err_fd[1], 2) < 0) goto failed;
    if (run->directory[0] != '\0' && chdir(run->directory) != 0) goto failed;
    execve(run->program, run->argv, run->envp);
  failed:
    saved = errno;
    (void)!write(status_fd[1], &saved, sizeof saved);
    _exit(127);
  }
  setpgid(pid, pid);
  close(status_fd[1]);
  do {
    got = read(status_fd[0], &child_error, sizeof child_error);
  } while (got < 0 && errno == EINTR);
  close(status_fd[0]);
  if (got == (ssize_t)sizeof child_error) {
    waitpid(pid, NULL, 0);
    *error = child_error;
    return -1;
  }
  return pid;
}

static void *serve(void *argument) {
  slug_process_run *run = argument;
  int in_fd[2] = {-1, -1};
  int out_fd[2] = {-1, -1};
  int err_fd[2] = {-1, -1};
  buffer out = {0};
  buffer err = {0};
  size_t written = 0;
  pid_t pid;
  int error = 0;
  int64_t deadline = run->timeout_ms < 0 ? 0 : now_ms() + run->timeout_ms;
  bool timed_out = false;
  bool too_large = false;
  bool failed_memory = false;
  siginfo_t info;
  int wait_status = 0;
  sigset_t blocked;

  /* A write to a program that has closed its input is an error to read, not
   * a signal. */
  sigemptyset(&blocked);
  sigaddset(&blocked, SIGPIPE);
  pthread_sigmask(SIG_BLOCK, &blocked, NULL);

  if (!make_pipe(in_fd) || !make_pipe(out_fd) || !make_pipe(err_fd)) {
    error = errno;
    goto start_failed;
  }
  pid = spawn(run, in_fd, out_fd, err_fd, &error);
  close_fd(&in_fd[0]);
  close_fd(&out_fd[1]);
  close_fd(&err_fd[1]);
  if (pid < 0) goto start_failed;

  pthread_mutex_lock(&run->lock);
  run->pid = pid;
  if (run->killed) kill_group(run);
  pthread_mutex_unlock(&run->lock);

  set_nonblocking(in_fd[1]);
  set_nonblocking(out_fd[0]);
  set_nonblocking(err_fd[0]);
  if (run->input_length == 0) close_fd(&in_fd[1]);

  while (!timed_out && !too_large && !failed_memory) {
    struct pollfd fds[3];
    int count = 0;
    int in_index = -1;
    int out_index = -1;
    int err_index = -1;
    int wait_ms = -1;
    int ready;
    int i;
    if (in_fd[1] >= 0) {
      in_index = count;
      fds[count].fd = in_fd[1];
      fds[count].events = POLLOUT;
      fds[count++].revents = 0;
    }
    if (out_fd[0] >= 0) {
      out_index = count;
      fds[count].fd = out_fd[0];
      fds[count].events = POLLIN;
      fds[count++].revents = 0;
    }
    if (err_fd[0] >= 0) {
      err_index = count;
      fds[count].fd = err_fd[0];
      fds[count].events = POLLIN;
      fds[count++].revents = 0;
    }
    if (count == 0) {
      /* Both outputs have ended; wait for the program itself. */
      if (waitid(P_PID, (id_t)pid, &info, WEXITED | WNOHANG | WNOWAIT) == 0 &&
          info.si_pid == pid) {
        break;
      }
      wait_ms = 10;
    }
    if (run->timeout_ms >= 0) {
      int64_t left = deadline - now_ms();
      if (left <= 0) {
        timed_out = true;
        break;
      }
      if (wait_ms < 0 || left < wait_ms) wait_ms = left > 1000000 ? 1000000 : (int)left;
    }
    ready = poll(fds, (nfds_t)count, wait_ms);
    if (ready < 0) {
      if (errno == EINTR) continue;
      break;
    }
    for (i = 0; i < count; i++) {
      if (fds[i].revents == 0) continue;
      if (i == in_index) {
        ssize_t sent = write(in_fd[1], run->input + written, run->input_length - written);
        if (sent > 0) written += (size_t)sent;
        if ((sent < 0 && errno != EAGAIN && errno != EINTR) || written == run->input_length) {
          close_fd(&in_fd[1]);
        }
      } else {
        int *fd = i == out_index ? &out_fd[0] : &err_fd[0];
        buffer *target = i == out_index ? &out : &err;
        uint8_t chunk[65536];
        ssize_t got = read(*fd, chunk, sizeof chunk);
        if (got > 0) {
          if (target->length + (size_t)got > run->max_bytes) {
            too_large = true;
          } else if (!append(target, chunk, (size_t)got)) {
            failed_memory = true;
          }
        } else if (got == 0 || (errno != EAGAIN && errno != EINTR)) {
          close_fd(fd);
        }
      }
    }
    (void)err_index;
  }

  if (timed_out || too_large || failed_memory) {
    pthread_mutex_lock(&run->lock);
    kill_group(run);
    pthread_mutex_unlock(&run->lock);
  }
  close_fd(&in_fd[1]);
  close_fd(&out_fd[0]);
  close_fd(&err_fd[0]);

  /* Wait without reaping, so the number stays ours while a kill may still
   * come, then mark it reaped under the lock and reap. */
  while (waitid(P_PID, (id_t)pid, &info, WEXITED | WNOWAIT) != 0 && errno == EINTR) {
  }
  pthread_mutex_lock(&run->lock);
  run->reaped = true;
  pthread_mutex_unlock(&run->lock);
  waitpid(pid, &wait_status, 0);
  registry_remove(run);

  if (failed_memory) {
    reply_status(run, SLUG_PROCESS_ALLOC);
  } else if (too_large) {
    reply_status(run, SLUG_PROCESS_TOO_LARGE);
  } else if (timed_out) {
    slug_producer_item items[3];
    items[0] = slug_producer_item_i64(SLUG_PROCESS_TIMED_OUT);
    items[1] = slug_producer_item_bytes(out.data, out.length);
    items[2] = slug_producer_item_bytes(err.data, err.length);
    reply_items(run, items, 3);
  } else {
    slug_producer_item items[5];
    char scratch[16];
    items[0] = slug_producer_item_i64(SLUG_PROCESS_EXITED);
    if (WIFSIGNALED(wait_status)) {
      const char *name = signal_name(WTERMSIG(wait_status), scratch, sizeof scratch);
      items[1] = slug_producer_item_i64(128 + WTERMSIG(wait_status));
      items[2] = slug_producer_item_text(name, strlen(name));
    } else {
      items[1] = slug_producer_item_i64(WEXITSTATUS(wait_status));
      items[2] = slug_producer_item_nil();
    }
    items[3] = slug_producer_item_bytes(out.data, out.length);
    items[4] = slug_producer_item_bytes(err.data, err.length);
    reply_items(run, items, 5);
  }
  free(out.data);
  free(err.data);
  run_unref(run);
  return NULL;

start_failed:
  close_fd(&in_fd[0]);
  close_fd(&in_fd[1]);
  close_fd(&out_fd[0]);
  close_fd(&out_fd[1]);
  close_fd(&err_fd[0]);
  close_fd(&err_fd[1]);
  registry_remove(run);
  if (error == ENOENT) {
    reply_status(run, SLUG_PROCESS_NOT_FOUND);
  } else {
    reply_failed(run, error);
  }
  run_unref(run);
  return NULL;
}

/* ---- The interface ---------------------------------------------------- */

/* The strings in `data`, each ended by a NUL, as a NULL-ended array. */
static char **split_strings(const uint8_t *data, size_t length, size_t extra) {
  size_t count = 0;
  size_t i;
  size_t start = 0;
  size_t index = 0;
  char **strings;
  for (i = 0; i < length; i++) {
    if (data[i] == 0) count++;
  }
  strings = calloc(count + extra + 1, sizeof *strings);
  if (strings == NULL) return NULL;
  for (i = 0; i < length; i++) {
    if (data[i] != 0) continue;
    strings[index] = malloc(i - start + 1);
    if (strings[index] == NULL) {
      free_strings(strings);
      return NULL;
    }
    memcpy(strings[index], data + start, i - start + 1);
    index++;
    start = i + 1;
  }
  return strings;
}

/* The caller's environment with the overrides applied, or just the overrides. */
static char **build_environment(const uint8_t *data, size_t length, bool inherit) {
  char **overrides = split_strings(data, length, 0);
  char **result;
  size_t inherited = 0;
  size_t override_count = 0;
  size_t index = 0;
  size_t i;
  if (overrides == NULL) return NULL;
  while (overrides[override_count] != NULL) override_count++;
  if (inherit) {
    while (environ != NULL && environ[inherited] != NULL) inherited++;
  }
  result = calloc(inherited + override_count + 1, sizeof *result);
  if (result == NULL) {
    free_strings(overrides);
    return NULL;
  }
  for (i = 0; i < inherited; i++) {
    const char *equals = strchr(environ[i], '=');
    size_t name_length = equals == NULL ? strlen(environ[i]) : (size_t)(equals - environ[i]);
    size_t j;
    bool replaced = false;
    for (j = 0; j < override_count && !replaced; j++) {
      replaced = strncmp(overrides[j], environ[i], name_length) == 0 &&
                 overrides[j][name_length] == '=';
    }
    if (replaced) continue;
    result[index] = strdup(environ[i]);
    if (result[index] == NULL) {
      free_strings(result);
      free_strings(overrides);
      return NULL;
    }
    index++;
  }
  for (i = 0; i < override_count; i++) result[index++] = overrides[i];
  free(overrides);
  return result;
}

int32_t slug_process_start(const uint8_t *arguments, size_t arguments_length,
                           const uint8_t *environment, size_t environment_length,
                           const char *directory, const uint8_t *input, size_t input_length,
                           int64_t inherit_environment, int64_t timeout_ms, int64_t max_bytes,
                           slug_producer *reply, slug_process_run **handle) {
  slug_process_run *run = calloc(1, sizeof *run);
  pthread_t thread;
  pthread_attr_t attributes;
  *handle = NULL;
  if (run == NULL) {
    slug_producer_release(reply);
    return SLUG_PROCESS_NOT_QUEUED;
  }
  atomic_init(&run->references, 2);
  pthread_mutex_init(&run->lock, NULL);
  run->reply = reply;
  run->timeout_ms = timeout_ms;
  run->max_bytes = max_bytes < 0 ? 0 : (size_t)max_bytes;
  run->argv = split_strings(arguments, arguments_length, 0);
  run->envp = build_environment(environment, environment_length, inherit_environment != 0);
  run->directory = strdup(directory);
  run->input = malloc(input_length == 0 ? 1 : input_length);
  run->input_length = input_length;
  if (run->input != NULL && input_length > 0) memcpy(run->input, input, input_length);
  if (run->argv == NULL || run->argv[0] == NULL || run->envp == NULL || run->directory == NULL ||
      run->input == NULL) {
    slug_producer_release(reply);
    run->reply = NULL;
    run_unref(run);
    run_unref(run);
    return SLUG_PROCESS_NOT_QUEUED;
  }
  run->program = find_program(run->argv[0], run->envp);
  *handle = run;
  if (run->program == NULL) {
    /* Not found: reported through the reply, as any other result is. */
    slug_producer_item item = slug_producer_item_i64(SLUG_PROCESS_NOT_FOUND);
    slug_producer_send_list(reply, &item, 1);
    slug_producer_release(reply);
    run->reply = NULL;
    run_unref(run);
    return 0;
  }
  registry_add(run);
  pthread_attr_init(&attributes);
  pthread_attr_setdetachstate(&attributes, PTHREAD_CREATE_DETACHED);
  if (pthread_create(&thread, &attributes, serve, run) != 0) {
    pthread_attr_destroy(&attributes);
    registry_remove(run);
    slug_producer_release(reply);
    run->reply = NULL;
    run_unref(run);
    return SLUG_PROCESS_NOT_QUEUED;
  }
  pthread_attr_destroy(&attributes);
  return 0;
}

void slug_process_kill(slug_process_run *run) {
  if (run == NULL) return;
  pthread_mutex_lock(&run->lock);
  run->killed = true;
  kill_group(run);
  pthread_mutex_unlock(&run->lock);
}

void slug_process_release(slug_process_run *run) {
  if (run == NULL) return;
  slug_process_kill(run);
  run_unref(run);
}

#endif
