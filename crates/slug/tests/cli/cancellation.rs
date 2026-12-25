//! What a task deferred runs when it ends early, and a deferred action that
//! handles its own error leaves the unwinding around it alone.

use super::*;

/// The program's success, standard output, and standard error. `waiting` is a
/// channel nothing sends to, and `failSoon` fails a nursery once its other
/// tasks wait.
fn run(kind: &str, source: &str) -> (bool, String, String) {
    let path = fixture_path(kind);
    let source = format!(
        "val {{ await, recv, send }} = import(\"slug.channel\")\n\
         val [never, waiting] = chan<num>(0)\n\
         val failSoon = fn() {{ spawn {{ select {{ after 5 }}; throw \"boom\" }} }}\n\
         {source}"
    );
    fs::write(&path, source).expect("write cancellation source");
    let output = slug().arg(&path).output().expect("run cancellation source");
    fs::remove_file(path).expect("remove cancellation source");
    (
        output.status.success(),
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        String::from_utf8(output.stderr).expect("stderr is UTF-8"),
    )
}

/// Runs `source`, which succeeds without a diagnostic, and returns its output.
fn printed(kind: &str, source: &str) -> String {
    let (success, stdout, stderr) = run(kind, source);
    assert!(success, "{stderr}");
    assert_eq!(stderr, "");
    stdout
}

#[test]
fn a_cancelled_task_runs_its_defers_before_the_nursery_fails() {
    let output = printed(
        "cancel-defers",
        "val inner = fn() {\n\
           defer { println(\"inner\") }\n\
           recv(waiting)\n\
           println(\"not reached\")\n\
         }\n\
         val attempt = fn() {\n\
           defer onerror(e) { println(\"nursery\", e) }\n\
           nursery fn() {\n\
             spawn {\n\
               defer onsuccess { println(\"not a success\") }\n\
               defer onerror(e) { println((e as {type: str}).type); throw e }\n\
               defer { println(\"outer\") }\n\
               inner()\n\
             }\n\
             failSoon()\n\
           }\n\
         }\n\
         attempt()\n",
    );
    assert_eq!(output, "inner\nouter\ncancelled\nnursery boom\n");
}

#[test]
fn a_failed_body_runs_the_defers_of_tasks_on_timers_and_awaits() {
    let (success, stdout, stderr) = run(
        "cancel-body",
        "nursery fn() {\n\
           val sleeper = spawn { defer { println(\"sleeper\") }; select { after 60000 } }\n\
           spawn { defer { println(\"awaiter\") }; await(sleeper) }\n\
           select { after 5 }\n\
           throw \"body\"\n\
         }\n",
    );
    assert!(!success);
    assert_eq!(stdout, "sleeper\nawaiter\n");
    assert!(stderr.contains("uncaught throw: body"), "{stderr}");
    assert!(!stderr.contains("warning"), "{stderr}");
}

#[test]
fn the_nursery_of_a_cancelled_task_ends_before_it() {
    let output = printed(
        "cancel-nested",
        "val attempt = fn() {\n\
           defer onerror(e) { println(e) }\n\
           nursery fn() {\n\
             spawn {\n\
               defer { println(\"outer task\") }\n\
               nursery fn() {\n\
                 defer { println(\"inner body\") }\n\
                 spawn { defer { println(\"inner task\") }; recv(waiting) }\n\
                 recv(waiting)\n\
               }\n\
             }\n\
             failSoon()\n\
           }\n\
         }\n\
         attempt()\n",
    );
    assert_eq!(output, "inner task\ninner body\nouter task\nboom\n");
}

#[test]
fn a_handler_cannot_resume_a_cancelled_task() {
    let output = printed(
        "cancel-recover",
        "val serve = fn() {\n\
           defer onerror(e) { println(\"handled\"); nil }\n\
           recv(waiting)\n\
         }\n\
         val attempt = fn() {\n\
           defer onerror(e) { println(e) }\n\
           nursery fn() {\n\
             spawn { defer { println(\"last\") }; serve(); println(\"resumed\") }\n\
             failSoon()\n\
           }\n\
         }\n\
         attempt()\n",
    );
    assert_eq!(output, "handled\nlast\nboom\n");
}

#[test]
fn a_wait_fails_in_a_cancelled_task_and_the_rest_still_runs() {
    let (success, stdout, stderr) = run(
        "cancel-wait",
        "val attempt = fn() {\n\
           defer onerror(e) { println(e) }\n\
           nursery fn() {\n\
             spawn {\n\
               defer { println(\"first\") }\n\
               defer { recv(waiting); println(\"not reached\") }\n\
               recv(waiting)\n\
             }\n\
             failSoon()\n\
           }\n\
         }\n\
         attempt()\n",
    );
    assert!(success, "{stderr}");
    assert_eq!(stdout, "first\nboom\n");
    assert!(
        stderr.contains("a deferred block of a cancelled task failed")
            && stderr.contains("cannot wait"),
        "{stderr}"
    );
}

#[test]
fn a_task_cancelled_inside_a_deferred_action_runs_the_others() {
    let output = printed(
        "cancel-in-defer",
        "val work = fn() {\n\
           defer onsuccess { println(\"not a success\") }\n\
           defer { println(\"second\") }\n\
           defer { recv(waiting) }\n\
           1\n\
         }\n\
         val attempt = fn() {\n\
           defer onerror(e) { println(e) }\n\
           nursery fn() {\n\
             spawn { work() }\n\
             failSoon()\n\
           }\n\
         }\n\
         attempt()\n",
    );
    assert_eq!(output, "second\nboom\n");
}

#[test]
fn a_recovery_inside_a_cleanup_does_not_resume_a_cancelled_task() {
    let output = printed(
        "cancel-helper",
        "val close = fn() { defer onerror(e) { nil }; throw \"already closed\" }\n\
         val attempt = fn() {\n\
           defer onerror(e) { println(e) }\n\
           nursery fn() {\n\
             spawn {\n\
               defer { println(\"last\") }\n\
               defer { close(); println(\"closed\") }\n\
               recv(waiting)\n\
               println(\"resumed\")\n\
             }\n\
             failSoon()\n\
           }\n\
         }\n\
         attempt()\n",
    );
    assert_eq!(output, "closed\nlast\nboom\n");
}

#[test]
fn a_blocked_program_runs_its_defers() {
    let (success, stdout, stderr) = run(
        "cancel-blocked",
        "val main = fn() {\n\
           defer { println(\"main\") }\n\
           nursery fn() {\n\
             spawn { defer { println(\"child\") }; recv(waiting) }\n\
           }\n\
         }\n",
    );
    assert!(!success);
    assert_eq!(stdout, "child\nmain\n");
    assert!(stderr.contains("blocked with no runnable work"), "{stderr}");
}

#[test]
fn an_error_handled_inside_a_deferred_action_leaves_the_unwinding_alone() {
    let output = printed(
        "cleanup-nested",
        "val close = fn() { defer onerror(e) { nil }; throw \"inner\" }\n\
         val returns = fn() {\n\
           defer { println(\"first\") }\n\
           defer { close(); println(\"after close\") }\n\
           42\n\
         }\n\
         val fails = fn() {\n\
           defer { close() }\n\
           throw \"outer\"\n\
         }\n\
         val catches = fn() {\n\
           defer onerror(e) { println(\"caught\", e) }\n\
           fails()\n\
         }\n\
         println(returns())\n\
         catches()\n\
         println(\"done\")\n",
    );
    assert_eq!(output, "after close\nfirst\n42\ncaught outer\ndone\n");
}

#[test]
fn a_throw_from_a_deferred_action_is_not_a_success() {
    let output = printed(
        "cleanup-onsuccess",
        "val work = fn() {\n\
           defer onsuccess { println(\"not a success\") }\n\
           defer { throw \"from a defer\" }\n\
           1\n\
         }\n\
         val attempt = fn() {\n\
           defer onerror(e) { println(e) }\n\
           work()\n\
         }\n\
         attempt()\n",
    );
    assert_eq!(output, "from a defer\n");
}

#[test]
fn a_task_that_is_ending_cannot_start_another() {
    let (success, stdout, stderr) = run(
        "cancel-spawn",
        "val attempt = fn() {\n\
           defer onerror(e) { println(e) }\n\
           nursery fn() {\n\
             spawn {\n\
               defer { println(\"first\") }\n\
               defer { spawn { println(\"not reached\") } }\n\
               recv(waiting)\n\
             }\n\
             failSoon()\n\
           }\n\
         }\n\
         attempt()\n",
    );
    assert!(success, "{stderr}");
    assert_eq!(stdout, "first\nboom\n");
    assert!(stderr.contains("cannot start another"), "{stderr}");
}

#[test]
fn a_cancelled_fork_runs_its_defers_before_the_nursery_fails() {
    let output = printed(
        "cancel-fork",
        "val main = fn() {\n\
           val [put, locks] = chan<num>(1)\n\
           val [ready, started] = chan<num>(1)\n\
           send(put, 1)\n\
           val use = fn() {\n\
             recv(locks)\n\
             defer { println(\"releasing\"); send(put, 1) }\n\
             send(ready, 1)\n\
             recv(waiting)\n\
           }\n\
           val attempt = fn() {\n\
             defer onerror(e) { println(\"caught\", e) }\n\
             nursery fn() {\n\
               fork { use() }\n\
               spawn { recv(started); throw \"boom\" }\n\
             }\n\
           }\n\
           attempt()\n\
           select { recv locks /> fn(v) { println(\"free\") }; after 0 /> fn(v) { println(\"held\") } }\n\
         }\n",
    );
    assert_eq!(output, "releasing\ncaught boom\nfree\n");
}

#[test]
fn a_busy_fork_is_unwound_and_no_handler_resumes_it() {
    let output = printed(
        "cancel-busy-fork",
        "val spin = fn(n:num) { if (n > 0) { recur(n + 1) } else { 0 } }\n\
         val work = fn() {\n\
           defer onerror(e) { println((e as {type: str}).type); 0 }\n\
           spin(1)\n\
         }\n\
         val main = fn() {\n\
           val attempt = fn() {\n\
             defer onerror(e) { println(e) }\n\
             nursery fn() {\n\
               fork { defer { println(\"last\") }; work(); println(\"resumed\") }\n\
               spawn { select { after 400 }; throw \"boom\" }\n\
             }\n\
           }\n\
           attempt()\n\
         }\n",
    );
    assert_eq!(output, "cancelled\nlast\nboom\n");
}

#[test]
fn forks_and_tasks_inside_a_cancelled_fork_end_before_it() {
    let output = printed(
        "cancel-nested-fork",
        // The failure waits for the inner fork: a fork cancelled before it
        // starts runs nothing, and a fixed delay is not always enough to start.
        "val [started, ready] = chan<num>(1)\n\
         val main = fn() {\n\
           val attempt = fn() {\n\
             defer onerror(e) { println(e) }\n\
             nursery fn() {\n\
               fork {\n\
                 defer { println(\"outer\") }\n\
                 nursery fn() {\n\
                   fork { defer { println(\"inner\") }; send(started, 1); recv(waiting) }\n\
                   recv(waiting)\n\
                 }\n\
               }\n\
               spawn { recv(ready); throw \"boom\" }\n\
             }\n\
           }\n\
           attempt()\n\
         }\n",
    );
    assert_eq!(output, "inner\nouter\nboom\n");
}

#[test]
fn a_blocked_program_runs_the_defers_of_its_forks() {
    let (success, stdout, stderr) = run(
        "cancel-blocked-fork",
        "val main = fn() {\n\
           defer { println(\"main\") }\n\
           nursery fn() {\n\
             fork { defer { println(\"fork\") }; recv(waiting) }\n\
           }\n\
         }\n",
    );
    assert!(!success);
    assert_eq!(stdout, "fork\nmain\n", "{stderr}");
    assert!(stderr.contains("blocked with no runnable work"), "{stderr}");
}

/// The outer fork has nothing deferred, and still passes the inner one's host
/// calls on to the program.
/// Cancelled while running rather than waiting, a fork runs what it deferred
/// on the way, and a failure there is reported all the same.
#[test]
fn a_failed_cleanup_in_a_busy_fork_is_reported() {
    let (success, stdout, stderr) = run(
        "cancel-busy-fork-cleanup",
        "val [started, ready] = chan<num>(1)\n\
         val spin = fn(n:num):num { if (n > 0) { recur(n + 1) } else { 0 } }\n\
         val work = fn() {\n\
           defer { throw \"busy broke\" }\n\
           send(started, 1)\n\
           spin(1)\n\
         }\n\
         val main = fn() {\n\
           val attempt = fn() {\n\
             defer onerror(e) { println(e) }\n\
             nursery fn() {\n\
               fork { work() }\n\
               spawn { recv(ready); throw \"boom\" }\n\
             }\n\
           }\n\
           attempt()\n\
         }\n",
    );
    assert!(success, "{stderr}");
    assert_eq!(stdout, "boom\n");
    assert!(stderr.contains("busy broke"), "{stderr}");
}

#[test]
fn a_failed_cleanup_in_a_fork_inside_a_fork_is_reported() {
    let (success, stdout, stderr) = run(
        "cancel-fork-relay",
        "val [started, ready] = chan<num>(1)\n\
         val main = fn() {\n\
           val attempt = fn() {\n\
             defer onerror(e) { println(e) }\n\
             nursery fn() {\n\
               fork {\n\
                 nursery fn() {\n\
                   fork { defer { throw \"inner broke\" }; send(started, 1); recv(waiting) }\n\
                   recv(waiting)\n\
                 }\n\
               }\n\
               spawn { recv(ready); throw \"boom\" }\n\
             }\n\
           }\n\
           attempt()\n\
         }\n",
    );
    assert!(success, "{stderr}");
    assert_eq!(stdout, "boom\n");
    assert!(stderr.contains("inner broke"), "{stderr}");
}
