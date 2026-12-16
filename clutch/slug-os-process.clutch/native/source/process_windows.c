#if defined(_WIN32)

#define WIN32_LEAN_AND_MEAN
#include <wchar.h>
#include <windows.h>

#include "slug_os_process.h"

#include <stdatomic.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* A program runs in a job object of its own, so that a timeout, a kill, or
 * the end of the Slug program takes what it started with it. Its standard
 * streams are anonymous pipes, each served by a thread, since those cannot
 * wait for overlapped I/O. */

struct slug_process_run {
  /* One for the VM until it releases the run, one for the thread. */
  atomic_int references;
  SRWLOCK lock;
  /* Guarded by `lock`. */
  HANDLE job;
  bool killed;

  wchar_t *program;
  wchar_t *command_line;
  wchar_t *directory;
  wchar_t *environment;
  uint8_t *input;
  size_t input_length;
  int64_t timeout_ms;
  size_t max_bytes;
  slug_producer *reply;
};

typedef struct {
  uint8_t *data;
  size_t length;
  size_t capacity;
} buffer;

/* One output pipe and what has been read from it. */
typedef struct {
  slug_process_run *run;
  HANDLE handle;
  buffer data;
  atomic_int too_large;
  atomic_int out_of_memory;
} pump;

static void run_unref(slug_process_run *run) {
  if (atomic_fetch_sub(&run->references, 1) == 1) {
    free(run->program);
    free(run->command_line);
    free(run->directory);
    free(run->environment);
    free(run->input);
    free(run);
  }
}

/* ---- Text ------------------------------------------------------------- */

/* `text`, UTF-8, as a new UTF-16 string; NULL if memory ran out. */
static wchar_t *wide(const char *text) {
  int length = MultiByteToWideChar(CP_UTF8, 0, text, -1, NULL, 0);
  wchar_t *converted;
  if (length <= 0) return NULL;
  converted = malloc((size_t)length * sizeof *converted);
  if (converted == NULL) return NULL;
  if (MultiByteToWideChar(CP_UTF8, 0, text, -1, converted, length) <= 0) {
    free(converted);
    return NULL;
  }
  return converted;
}

static void free_strings(char **strings) {
  size_t i;
  if (strings == NULL) return;
  for (i = 0; strings[i] != NULL; i++) free(strings[i]);
  free(strings);
}

/* The strings in `data`, each ended by a NUL, as a NULL-ended array. */
static char **split_strings(const uint8_t *data, size_t length) {
  size_t count = 0;
  size_t i;
  size_t start = 0;
  size_t index = 0;
  char **strings;
  for (i = 0; i < length; i++) {
    if (data[i] == 0) count++;
  }
  strings = calloc(count + 1, sizeof *strings);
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

/* ---- Replies ---------------------------------------------------------- */

static void send_items(slug_producer *reply, const slug_producer_item *items, size_t count) {
  slug_producer_send_list(reply, items, count);
  slug_producer_release(reply);
}

static void send_status(slug_producer *reply, int64_t status) {
  slug_producer_item item = slug_producer_item_i64(status);
  send_items(reply, &item, 1);
}

/* The system's text for `error`, as ASCII so that it is valid UTF-8. */
static void describe_error(DWORD error, char *text, size_t size) {
  DWORD length = FormatMessageA(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, NULL,
                                error, 0, text, (DWORD)size, NULL);
  size_t i;
  while (length > 0 && (text[length - 1] == '\r' || text[length - 1] == '\n' ||
                        text[length - 1] == ' ' || text[length - 1] == '.')) {
    length--;
  }
  text[length] = '\0';
  for (i = 0; i < length; i++) {
    if ((unsigned char)text[i] > 126 || (unsigned char)text[i] < 32) text[i] = '?';
  }
  if (length == 0) snprintf(text, size, "system error %lu", (unsigned long)error);
}

static void send_failed(slug_producer *reply, int64_t error, const char *message) {
  slug_producer_item items[3];
  items[0] = slug_producer_item_i64(SLUG_PROCESS_FAILED);
  items[1] = slug_producer_item_i64(error);
  items[2] = slug_producer_item_text(message, strlen(message));
  send_items(reply, items, 3);
}

static void send_system_failure(slug_producer *reply, DWORD error) {
  char message[256];
  describe_error(error, message, sizeof message);
  send_failed(reply, (int64_t)error, message);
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

/* ---- The command line and the environment ----------------------------- */

typedef struct {
  wchar_t *data;
  size_t length;
  size_t capacity;
} wide_buffer;

static bool put(wide_buffer *target, wchar_t character) {
  if (target->length + 1 > target->capacity) {
    size_t capacity = target->capacity == 0 ? 256 : target->capacity * 2;
    wchar_t *grown = realloc(target->data, capacity * sizeof *grown);
    if (grown == NULL) return false;
    target->data = grown;
    target->capacity = capacity;
  }
  target->data[target->length++] = character;
  return true;
}

/* Adds `argument` quoted so that CommandLineToArgvW and the C runtime give it
 * back as it is: backslashes count only before a quote. */
static bool quote_argument(wide_buffer *line, const wchar_t *argument) {
  bool plain = argument[0] != L'\0' && wcspbrk(argument, L" \t\n\v\"") == NULL;
  size_t backslashes = 0;
  size_t i;
  if (plain) {
    for (i = 0; argument[i] != L'\0'; i++) {
      if (!put(line, argument[i])) return false;
    }
    return true;
  }
  if (!put(line, L'"')) return false;
  for (i = 0; argument[i] != L'\0'; i++) {
    wchar_t character = argument[i];
    if (character == L'\\') {
      backslashes++;
      continue;
    }
    if (character == L'"') {
      size_t count;
      /* Each backslash doubles, and one more escapes the quote. */
      for (count = 0; count < backslashes * 2 + 1; count++) {
        if (!put(line, L'\\')) return false;
      }
    } else {
      size_t count;
      for (count = 0; count < backslashes; count++) {
        if (!put(line, L'\\')) return false;
      }
    }
    backslashes = 0;
    if (!put(line, character)) return false;
  }
  /* Backslashes before the closing quote double, so they do not escape it. */
  for (i = 0; i < backslashes * 2; i++) {
    if (!put(line, L'\\')) return false;
  }
  return put(line, L'"');
}

/* The length of an environment string's name. A name may start with `=`, as
 * "=C:=C:\\work" does. */
static size_t name_length(const wchar_t *entry) {
  const wchar_t *equals = wcschr(entry[0] == L'=' ? entry + 1 : entry, L'=');
  return equals == NULL ? wcslen(entry) : (size_t)(equals - entry);
}

static int compare_entries(const void *left, const void *right) {
  return _wcsicmp(*(wchar_t *const *)left, *(wchar_t *const *)right);
}

/* The environment block for `overrides` (NAME=value strings) added to the
 * caller's, or alone; sorted, as the system asks. Writes the block's PATH to
 * `path` (a pointer into the block, or NULL). Returns NULL if memory ran
 * out. */
static wchar_t *build_environment(char **overrides, bool inherit, const wchar_t **path) {
  wchar_t *inherited = inherit ? GetEnvironmentStringsW() : NULL;
  size_t override_count = 0;
  size_t capacity;
  size_t count = 0;
  size_t total = 1;
  wchar_t **entries;
  wchar_t *block;
  wchar_t *cursor;
  size_t i;
  while (overrides[override_count] != NULL) override_count++;
  capacity = override_count + 1;
  if (inherited != NULL) {
    const wchar_t *at;
    for (at = inherited; *at != L'\0'; at += wcslen(at) + 1) capacity++;
  }
  entries = calloc(capacity, sizeof *entries);
  if (entries == NULL) {
    if (inherited != NULL) FreeEnvironmentStringsW(inherited);
    return NULL;
  }
  for (i = 0; i < override_count; i++) {
    entries[count] = wide(overrides[i]);
    if (entries[count] == NULL) goto failed;
    count++;
  }
  if (inherited != NULL) {
    const wchar_t *at;
    for (at = inherited; *at != L'\0'; at += wcslen(at) + 1) {
      size_t length = name_length(at);
      size_t j;
      bool replaced = false;
      for (j = 0; j < override_count && !replaced; j++) {
        replaced = name_length(entries[j]) == length && _wcsnicmp(entries[j], at, length) == 0;
      }
      if (replaced) continue;
      entries[count] = _wcsdup(at);
      if (entries[count] == NULL) goto failed;
      count++;
    }
    FreeEnvironmentStringsW(inherited);
    inherited = NULL;
  }
  qsort(entries, count, sizeof *entries, compare_entries);
  for (i = 0; i < count; i++) total += wcslen(entries[i]) + 1;
  block = calloc(total + 1, sizeof *block);
  if (block == NULL) goto failed;
  cursor = block;
  *path = NULL;
  for (i = 0; i < count; i++) {
    size_t length = wcslen(entries[i]);
    memcpy(cursor, entries[i], length * sizeof *cursor);
    if (length > 5 && _wcsnicmp(cursor, L"PATH=", 5) == 0) *path = cursor + 5;
    cursor += length + 1;
    free(entries[i]);
  }
  free(entries);
  return block;
failed:
  if (inherited != NULL) FreeEnvironmentStringsW(inherited);
  for (i = 0; i < count; i++) free(entries[i]);
  free(entries);
  return NULL;
}

/* ---- Finding the program ---------------------------------------------- */

static bool is_file(const wchar_t *path) {
  DWORD attributes = GetFileAttributesW(path);
  return attributes != INVALID_FILE_ATTRIBUTES && (attributes & FILE_ATTRIBUTE_DIRECTORY) == 0;
}

/* `base`, as it is when it has an extension and is a file, or with ".exe" or
 * ".com" added. Returns a new string or NULL. */
static wchar_t *with_extension(const wchar_t *base) {
  static const wchar_t *const extensions[] = {L".exe", L".com"};
  size_t length = wcslen(base);
  const wchar_t *dot = wcsrchr(base, L'.');
  const wchar_t *slash = wcspbrk(dot == NULL ? base : dot, L"\\/");
  size_t i;
  wchar_t *candidate;
  if (dot != NULL && slash == NULL && is_file(base)) return _wcsdup(base);
  candidate = malloc((length + 5) * sizeof *candidate);
  if (candidate == NULL) return NULL;
  for (i = 0; i < sizeof extensions / sizeof *extensions; i++) {
    memcpy(candidate, base, length * sizeof *candidate);
    memcpy(candidate + length, extensions[i], 5 * sizeof *candidate);
    if (is_file(candidate)) return candidate;
  }
  free(candidate);
  return NULL;
}

/* The program's file: `name` itself when it holds a separator or a drive, and
 * otherwise the first match in a directory of `path`. The caller's current
 * directory is not searched. NULL when there is none. */
static wchar_t *find_program(const wchar_t *name, const wchar_t *path) {
  size_t name_size = wcslen(name);
  if (name_size == 0) return NULL;
  if (wcspbrk(name, L"\\/:") != NULL) return with_extension(name);
  while (path != NULL && *path != L'\0') {
    const wchar_t *end = wcschr(path, L';');
    size_t directory = end == NULL ? wcslen(path) : (size_t)(end - path);
    if (directory > 0) {
      wchar_t *candidate = malloc((directory + name_size + 2) * sizeof *candidate);
      wchar_t *found;
      if (candidate == NULL) return NULL;
      memcpy(candidate, path, directory * sizeof *candidate);
      candidate[directory] = L'\\';
      memcpy(candidate + directory + 1, name, (name_size + 1) * sizeof *candidate);
      found = with_extension(candidate);
      free(candidate);
      if (found != NULL) return found;
    }
    if (end == NULL) break;
    path = end + 1;
  }
  return NULL;
}

static bool is_batch_file(const wchar_t *program) {
  const wchar_t *dot = wcsrchr(program, L'.');
  return dot != NULL && (_wcsicmp(dot, L".bat") == 0 || _wcsicmp(dot, L".cmd") == 0);
}

/* ---- Threads ----------------------------------------------------------- */

static void terminate(slug_process_run *run) {
  AcquireSRWLockExclusive(&run->lock);
  if (run->job != NULL) TerminateJobObject(run->job, 1);
  ReleaseSRWLockExclusive(&run->lock);
}

static DWORD WINAPI read_pipe(LPVOID argument) {
  pump *source = argument;
  uint8_t chunk[65536];
  while (true) {
    DWORD got = 0;
    if (!ReadFile(source->handle, chunk, sizeof chunk, &got, NULL) || got == 0) break;
    if (source->data.length + got > source->run->max_bytes) {
      atomic_store(&source->too_large, 1);
      terminate(source->run);
      break;
    }
    if (!append(&source->data, chunk, got)) {
      atomic_store(&source->out_of_memory, 1);
      terminate(source->run);
      break;
    }
  }
  return 0;
}

typedef struct {
  HANDLE handle;
  const uint8_t *data;
  size_t length;
} writer;

static DWORD WINAPI write_input(LPVOID argument) {
  writer *target = argument;
  size_t written = 0;
  while (written < target->length) {
    DWORD sent = 0;
    size_t left = target->length - written;
    if (!WriteFile(target->handle, target->data + written, left > 65536 ? 65536 : (DWORD)left,
                   &sent, NULL) ||
        sent == 0) {
      break;
    }
    written += sent;
  }
  CloseHandle(target->handle);
  target->handle = NULL;
  return 0;
}

static void close_handle(HANDLE *handle) {
  if (*handle != NULL && *handle != INVALID_HANDLE_VALUE) CloseHandle(*handle);
  *handle = NULL;
}

/* A pipe whose `parent` end stays here and whose `child` end the program
 * inherits. */
static bool make_pipe(HANDLE *parent, HANDLE *child, bool parent_reads) {
  SECURITY_ATTRIBUTES inheritable = {sizeof inheritable, NULL, TRUE};
  HANDLE read_end = NULL;
  HANDLE write_end = NULL;
  if (!CreatePipe(&read_end, &write_end, &inheritable, 0)) return false;
  *parent = parent_reads ? read_end : write_end;
  *child = parent_reads ? write_end : read_end;
  SetHandleInformation(*parent, HANDLE_FLAG_INHERIT, 0);
  return true;
}

static DWORD WINAPI serve(LPVOID argument) {
  slug_process_run *run = argument;
  HANDLE in_parent = NULL, in_child = NULL;
  HANDLE out_parent = NULL, out_child = NULL;
  HANDLE err_parent = NULL, err_child = NULL;
  HANDLE job = NULL;
  HANDLE readers[2] = {NULL, NULL};
  HANDLE writer_thread = NULL;
  pump out = {0};
  pump err = {0};
  writer input = {0};
  STARTUPINFOEXW startup;
  PROCESS_INFORMATION process = {0};
  LPPROC_THREAD_ATTRIBUTE_LIST attributes = NULL;
  SIZE_T attributes_size = 0;
  HANDLE inherited[3];
  DWORD error = 0;
  DWORD exit_code = 0;
  DWORD waited;
  ULONGLONG deadline = 0;
  bool timed_out = false;
  bool started = false;
  JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits;

  if (run->timeout_ms >= 0) deadline = GetTickCount64() + (ULONGLONG)run->timeout_ms;
  out.run = run;
  err.run = run;

  if (!make_pipe(&in_parent, &in_child, false) || !make_pipe(&out_parent, &out_child, true) ||
      !make_pipe(&err_parent, &err_child, true)) {
    error = GetLastError();
    goto failed;
  }
  job = CreateJobObjectW(NULL, NULL);
  if (job == NULL) {
    error = GetLastError();
    goto failed;
  }
  memset(&limits, 0, sizeof limits);
  limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
  SetInformationJobObject(job, JobObjectExtendedLimitInformation, &limits, sizeof limits);

  /* Only these three handles reach the program, though other runs start
   * programs at the same time. */
  inherited[0] = in_child;
  inherited[1] = out_child;
  inherited[2] = err_child;
  InitializeProcThreadAttributeList(NULL, 1, 0, &attributes_size);
  attributes = malloc(attributes_size);
  if (attributes == NULL || !InitializeProcThreadAttributeList(attributes, 1, 0, &attributes_size) ||
      !UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, inherited,
                                 sizeof inherited, NULL, NULL)) {
    error = GetLastError();
    goto failed;
  }
  memset(&startup, 0, sizeof startup);
  startup.StartupInfo.cb = sizeof startup;
  startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
  startup.StartupInfo.hStdInput = in_child;
  startup.StartupInfo.hStdOutput = out_child;
  startup.StartupInfo.hStdError = err_child;
  startup.lpAttributeList = attributes;
  if (!CreateProcessW(run->program, run->command_line, NULL, NULL, TRUE,
                      CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW |
                          CREATE_NEW_PROCESS_GROUP | EXTENDED_STARTUPINFO_PRESENT,
                      run->environment, run->directory, &startup.StartupInfo, &process)) {
    error = GetLastError();
    goto failed;
  }
  started = true;
  close_handle(&in_child);
  close_handle(&out_child);
  close_handle(&err_child);

  if (!AssignProcessToJobObject(job, process.hProcess)) {
    error = GetLastError();
    TerminateProcess(process.hProcess, 1);
    goto failed;
  }
  AcquireSRWLockExclusive(&run->lock);
  run->job = job;
  if (run->killed) TerminateJobObject(job, 1);
  ReleaseSRWLockExclusive(&run->lock);
  ResumeThread(process.hThread);

  out.handle = out_parent;
  err.handle = err_parent;
  readers[0] = CreateThread(NULL, 0, read_pipe, &out, 0, NULL);
  readers[1] = CreateThread(NULL, 0, read_pipe, &err, 0, NULL);
  if (readers[0] == NULL || readers[1] == NULL) {
    error = GetLastError();
    terminate(run);
    goto finish;
  }
  if (run->input_length > 0) {
    input.handle = in_parent;
    input.data = run->input;
    input.length = run->input_length;
    in_parent = NULL;
    writer_thread = CreateThread(NULL, 0, write_input, &input, 0, NULL);
    if (writer_thread == NULL) {
      CloseHandle(input.handle);
      input.handle = NULL;
    }
  } else {
    close_handle(&in_parent);
  }

  waited = WaitForSingleObject(process.hProcess, run->timeout_ms < 0 ? INFINITE : (DWORD)(run->timeout_ms > 0x7ffffff0 ? 0x7ffffff0 : run->timeout_ms));
  if (waited == WAIT_TIMEOUT) {
    timed_out = true;
    terminate(run);
  } else {
    /* The program has ended; what it started may still hold the pipes. */
    DWORD left = INFINITE;
    if (run->timeout_ms >= 0) {
      ULONGLONG now = GetTickCount64();
      left = now >= deadline ? 0 : (DWORD)(deadline - now);
    }
    if (WaitForMultipleObjects(2, readers, TRUE, left) == WAIT_TIMEOUT) {
      timed_out = true;
      terminate(run);
    }
  }

finish:
  /* Everything in the job is gone or going, so the pipes reach their end. */
  if (readers[0] != NULL) WaitForSingleObject(readers[0], INFINITE);
  if (readers[1] != NULL) WaitForSingleObject(readers[1], INFINITE);
  if (writer_thread != NULL) {
    CancelSynchronousIo(writer_thread);
    WaitForSingleObject(writer_thread, INFINITE);
    CloseHandle(writer_thread);
  }
  WaitForSingleObject(process.hProcess, INFINITE);
  GetExitCodeProcess(process.hProcess, &exit_code);
  AcquireSRWLockExclusive(&run->lock);
  run->job = NULL;
  ReleaseSRWLockExclusive(&run->lock);

  if (atomic_load(&out.out_of_memory) || atomic_load(&err.out_of_memory)) {
    send_status(run->reply, SLUG_PROCESS_ALLOC);
  } else if (error != 0) {
    send_system_failure(run->reply, error);
  } else if (atomic_load(&out.too_large) || atomic_load(&err.too_large)) {
    send_status(run->reply, SLUG_PROCESS_TOO_LARGE);
  } else if (timed_out) {
    slug_producer_item items[3];
    items[0] = slug_producer_item_i64(SLUG_PROCESS_TIMED_OUT);
    items[1] = slug_producer_item_bytes(out.data.data, out.data.length);
    items[2] = slug_producer_item_bytes(err.data.data, err.data.length);
    send_items(run->reply, items, 3);
  } else {
    slug_producer_item items[5];
    items[0] = slug_producer_item_i64(SLUG_PROCESS_EXITED);
    items[1] = slug_producer_item_i64((int64_t)exit_code);
    items[2] = slug_producer_item_nil();
    items[3] = slug_producer_item_bytes(out.data.data, out.data.length);
    items[4] = slug_producer_item_bytes(err.data.data, err.data.length);
    send_items(run->reply, items, 5);
  }
  run->reply = NULL;
  CloseHandle(process.hProcess);
  CloseHandle(process.hThread);
  close_handle(&readers[0]);
  close_handle(&readers[1]);
  close_handle(&out_parent);
  close_handle(&err_parent);
  close_handle(&in_parent);
  CloseHandle(job);
  if (attributes != NULL) {
    DeleteProcThreadAttributeList(attributes);
    free(attributes);
  }
  free(out.data.data);
  free(err.data.data);
  run_unref(run);
  return 0;

failed:
  if (started) {
    CloseHandle(process.hProcess);
    CloseHandle(process.hThread);
  }
  close_handle(&in_parent);
  close_handle(&in_child);
  close_handle(&out_parent);
  close_handle(&out_child);
  close_handle(&err_parent);
  close_handle(&err_child);
  close_handle(&job);
  if (attributes != NULL) {
    DeleteProcThreadAttributeList(attributes);
    free(attributes);
  }
  if (error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND) {
    send_status(run->reply, SLUG_PROCESS_NOT_FOUND);
  } else {
    send_system_failure(run->reply, error);
  }
  run->reply = NULL;
  free(out.data.data);
  free(err.data.data);
  run_unref(run);
  return 0;
}

/* ---- The interface ---------------------------------------------------- */

int32_t slug_process_start(const uint8_t *arguments, size_t arguments_length,
                           const uint8_t *environment, size_t environment_length,
                           const char *directory, const uint8_t *input, size_t input_length,
                           int64_t inherit_environment, int64_t timeout_ms, int64_t max_bytes,
                           slug_producer *reply, slug_process_run **handle) {
  slug_process_run *run = calloc(1, sizeof *run);
  char **argv = NULL;
  char **overrides = NULL;
  wide_buffer line = {0};
  wchar_t *name = NULL;
  const wchar_t *path = NULL;
  HANDLE thread;
  size_t i;
  *handle = NULL;
  if (run == NULL) {
    slug_producer_release(reply);
    return SLUG_PROCESS_NOT_QUEUED;
  }
  atomic_init(&run->references, 2);
  InitializeSRWLock(&run->lock);
  run->reply = reply;
  run->timeout_ms = timeout_ms;
  run->max_bytes = max_bytes < 0 ? 0 : (size_t)max_bytes;
  run->input = malloc(input_length == 0 ? 1 : input_length);
  run->input_length = input_length;
  if (run->input != NULL && input_length > 0) memcpy(run->input, input, input_length);
  argv = split_strings(arguments, arguments_length);
  overrides = split_strings(environment, environment_length);
  if (argv == NULL || argv[0] == NULL || overrides == NULL || run->input == NULL) goto no_memory;
  run->environment = build_environment(overrides, inherit_environment != 0, &path);
  if (run->environment == NULL) goto no_memory;
  if (directory[0] != '\0') {
    run->directory = wide(directory);
    if (run->directory == NULL) goto no_memory;
  }
  for (i = 0; argv[i] != NULL; i++) {
    wchar_t *argument = wide(argv[i]);
    bool added;
    if (argument == NULL) goto no_memory;
    if (i > 0) put(&line, L' ');
    added = quote_argument(&line, argument);
    free(argument);
    if (!added) goto no_memory;
  }
  if (!put(&line, L'\0')) goto no_memory;
  run->command_line = line.data;
  line.data = NULL;
  name = wide(argv[0]);
  if (name == NULL) goto no_memory;
  run->program = find_program(name, path);
  free(name);
  free_strings(argv);
  free_strings(overrides);
  *handle = run;
  if (run->program == NULL) {
    send_status(reply, SLUG_PROCESS_NOT_FOUND);
    run->reply = NULL;
    run_unref(run);
    return 0;
  }
  if (is_batch_file(run->program)) {
    /* Their command lines are parsed by cmd.exe's rules, which allow
     * injection. */
    send_failed(reply, 0, "running a .bat or .cmd file is not supported");
    run->reply = NULL;
    run_unref(run);
    return 0;
  }
  thread = CreateThread(NULL, 0, serve, run, 0, NULL);
  if (thread == NULL) {
    slug_producer_release(reply);
    run->reply = NULL;
    run_unref(run);
    return SLUG_PROCESS_NOT_QUEUED;
  }
  CloseHandle(thread);
  return 0;

no_memory:
  free(line.data);
  free_strings(argv);
  free_strings(overrides);
  slug_producer_release(reply);
  run->reply = NULL;
  run_unref(run);
  run_unref(run);
  return SLUG_PROCESS_NOT_QUEUED;
}

void slug_process_kill(slug_process_run *run) {
  if (run == NULL) return;
  AcquireSRWLockExclusive(&run->lock);
  run->killed = true;
  if (run->job != NULL) TerminateJobObject(run->job, 1);
  ReleaseSRWLockExclusive(&run->lock);
}

void slug_process_release(slug_process_run *run) {
  if (run == NULL) return;
  slug_process_kill(run);
  run_unref(run);
}

#endif
