#ifndef SLUG_OS_PROCESS_H
#define SLUG_OS_PROCESS_H

#include <stddef.h>
#include <stdint.h>

#include "slug_producer.h"

/* One run of a program: shared by the VM and the thread that serves it until
 * both have let it go. */
typedef struct slug_process_run slug_process_run;

/* The reply is one list, sent through the producer, which the run owns and
 * releases:
 *
 *   [SLUG_PROCESS_EXITED, status, signal, stdout, stderr]
 *       `status` is the exit status, or 128 plus the signal number when a
 *       signal ended the program; `signal` is its name ("KILL") or nil.
 *   [SLUG_PROCESS_TIMED_OUT, stdout, stderr]
 *   [SLUG_PROCESS_TOO_LARGE]
 *   [SLUG_PROCESS_NOT_FOUND]
 *   [SLUG_PROCESS_FAILED, error, message]       it could not be started
 *   [SLUG_PROCESS_ALLOC]                        memory ran out
 */
#define SLUG_PROCESS_EXITED 0
#define SLUG_PROCESS_TIMED_OUT 1
#define SLUG_PROCESS_TOO_LARGE 2
#define SLUG_PROCESS_NOT_FOUND 3
#define SLUG_PROCESS_FAILED 4
#define SLUG_PROCESS_ALLOC 5

/* The result when the run cannot be queued: the reply was released unsent. */
#define SLUG_PROCESS_NOT_QUEUED 1

/* Starts a program on a thread of its own and returns at once.
 *
 * `arguments` and `environment` hold strings each ended by a NUL byte; the
 * first argument is the program, found on PATH unless it holds a separator.
 * `directory` is the working directory, or empty for the caller's. With
 * `inherit_environment` the `environment`'s NAME=value strings are added to
 * the caller's, and otherwise they are the whole environment. `input` is
 * written to the program's standard input, which is then closed. A negative
 * `timeout_ms` sets no limit. `max_bytes` limits each of stdout and stderr.
 *
 * Writes the run to `run`, to be released whatever happens, which is also
 * what kills the program if it still runs when the VM lets go of it. */
int32_t slug_process_start(const uint8_t *arguments, size_t arguments_length,
                           const uint8_t *environment, size_t environment_length,
                           const char *directory, const uint8_t *input, size_t input_length,
                           int64_t inherit_environment, int64_t timeout_ms, int64_t max_bytes,
                           slug_producer *reply, slug_process_run **run);

/* Kills the program and everything it started, if it still runs. It does not
 * wait: the run's thread reaps the program and sends its reply. Safe to call
 * from any thread, more than once, and after the program has ended. */
void slug_process_kill(slug_process_run *run);

/* Lets the VM's reference go. A program still running is killed. */
void slug_process_release(slug_process_run *run);

#endif
