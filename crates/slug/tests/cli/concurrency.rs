use super::*;

#[test]
fn executes_spawned_tasks_and_explicit_nurseries() {
    let path = fixture_path("tasks-and-nurseries");
    fs::write(
        &path,
        "val { await } = import(\"slug.channel\")\nval task = spawn { 20 + 22 }\nprintln(await(task))\nprintln(nursery limit 1 { 7 })\n",
    )
    .expect("write task source");
    let output = slug().arg(&path).output().expect("run task source");
    fs::remove_file(path).expect("remove task source");

    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "42\n7\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn a_task_spawns_while_the_program_waits_for_it_to_finish() {
    // `main` returns first; the root then waits for its task, which spawns
    // another, as a server's connections do when it stops.
    let path = fixture_path("spawn-while-settling");
    fs::write(
        &path,
        "val main = fn() {\n    spawn {\n        select { after 10 /> fn(_) { nil } }\n        spawn { println(\"inner\") }\n    }\n    println(\"main done\")\n}\n",
    )
    .expect("write settling spawn source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run settling spawn source");
    fs::remove_file(path).expect("remove settling spawn source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "main done\ninner\n"
    );
}

#[test]
fn repeated_awaits_return_one_cached_task_completion() {
    let path = fixture_path("repeated-await");
    fs::write(
        &path,
        "val { await } = import(\"slug.channel\")\nval task = spawn { println(\"ran\"); 42 }\nprintln(await(task))\nprintln(await(task))\n",
    )
    .expect("write repeated await source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run repeated await source");
    fs::remove_file(path).expect("remove repeated await source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "ran\n42\n42\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn channels_rendezvous_between_cooperatively_scheduled_tasks() {
    let path = fixture_path("channel-rendezvous");
    fs::write(
        &path,
        channel_source("val [toInbox, inbox] = chan<num>(0)\nval sender = spawn { send(toInbox, 42) }\nval receiver = spawn { recv(inbox) }\nprintln(await(receiver))\nawait(sender)\n"),
    )
    .expect("write channel source");
    let output = slug().arg(&path).output().expect("run channel source");
    fs::remove_file(path).expect("remove channel source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "42\n");
}

#[test]
fn root_evaluation_suspends_for_channel_messages_and_task_completion() {
    let path = fixture_path("channel-root-suspension");
    fs::write(
        &path,
        channel_source("val [toInbox, inbox] = chan<num>(0)\nspawn { send(toInbox, 42) }\nprintln(recv(inbox))\nval child = spawn { 6 * 7 }\nprintln(await(child))\n"),
    )
    .expect("write root-suspension source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run root-suspension source");
    fs::remove_file(path).expect("remove root-suspension source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "42\n42\n");
}

#[test]
fn select_handles_ready_blocked_and_timer_cases_without_stale_waiters() {
    let path = fixture_path("select-cases");
    let source = channel_source(
        "val [toInbox, inbox] = chan<num>(1)\n\
         send(toInbox, 7)\n\
         println(select {\n\
           recv inbox /> fn(value) { value }\n\
           _ /> fn(unused) { 0 }\n\
         })\n\
         println(select {\n\
           send toInbox, 8 /> fn(unused) { 1 }\n\
         })\n\
         println(recv(inbox))\n\
         val task = spawn { 9 }\n\
         println(select { await task /> fn(value) { value } })\n\
         println(select { after 1 /> fn(unused) { 10 } })\n\
         val [toLeft, left] = chan<num>(0)\n\
         val [toRight, right] = chan<num>(0)\n\
         val sender = spawn { select { send toLeft, 11 }; select { send toRight, 12 } }\n\
         println(select {\n\
           recv left /> fn(value) { value }\n\
           recv right /> fn(value) { value }\n\
         })\n\
         println(select { recv right })\n\
         await(sender)\n",
    );
    fs::write(&path, source).expect("write select source");
    let output = slug().arg(&path).output().expect("run select source");
    fs::remove_file(path).expect("remove select source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "7\n1\n8\n9\n10\n11\n12\n"
    );
}

#[test]
fn selected_task_failures_unwind_cleanup_and_support_onerror_recovery() {
    let path = fixture_path("select-task-failure");
    fs::write(
        &path,
        "val fail = fn() {\n\
           defer { println(\"cleanup\") }\n\
           val task = spawn { select { after 1 }; throw \"child failure\" }\n\
           select { await task /> fn(value) { println(\"handler\"); value } }\n\
         }\n\
         fail()\n",
    )
    .expect("write selected failing task source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run selected failing task source");

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "cleanup\n");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("uncaught throw: child failure"));
    assert!(!stderr.contains("panicked"));

    fs::write(
        &path,
        "val recover = fn() {\n\
           defer onerror(err) { println(\"recovered\", err); 42 }\n\
           val task = spawn { select { after 1 }; throw \"child failure\" }\n\
           select { await task /> fn(value) { println(\"handler\"); value } }\n\
         }\n\
         println(recover())\n",
    )
    .expect("write selected recovered task source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run selected recovered task source");
    fs::remove_file(path).expect("remove select task failure source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "recovered child failure\n42\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn channels_preserve_buffered_fifo_messages_and_resume_blocked_senders() {
    let path = fixture_path("channel-buffer");
    fs::write(
        &path,
        channel_source("val [toInbox, inbox] = chan<num>(1)\nval sender = spawn { send(toInbox, 1); send(toInbox, 2) }\nval receiver = spawn { println(recv(inbox)); println(recv(inbox)) }\nawait(receiver)\nawait(sender)\n"),
    )
    .expect("write channel source");
    let output = slug().arg(&path).output().expect("run channel source");
    fs::remove_file(path).expect("remove channel source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "1\n2\n");
}

#[test]
fn closing_a_channel_wakes_receivers_and_rejects_sends() {
    let path = fixture_path("channel-close");
    fs::write(
        &path,
        channel_source("val [toInbox, inbox] = chan<num>(0)\nval receiver = spawn { recv(inbox) }\nval closer = spawn { close(toInbox) }\nprintln(await(receiver))\nawait(closer)\n"),
    )
    .expect("write channel source");
    let output = slug().arg(&path).output().expect("run channel source");
    fs::remove_file(&path).expect("remove channel source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "nil\n");

    fs::write(
        &path,
        channel_source("val [toInbox, inbox] = chan<num>(0)\nclose(toInbox)\nsend(toInbox, 1)\n"),
    )
    .expect("write closed-send source");
    let output = slug().arg(&path).output().expect("run closed-send source");
    fs::remove_file(&path).expect("remove closed-send source");

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("send on a closed channel"));

    fs::write(
        &path,
        channel_source("val [toInbox, inbox] = chan<num>(0)\nval sender = spawn { defer { println(\"cleaned\") }; send(toInbox, 1) }\nval closer = spawn { close(toInbox) }\nawait(closer)\nawait(sender)\n"),
    )
    .expect("write blocked-send source");
    let output = slug().arg(&path).output().expect("run blocked-send source");
    fs::remove_file(path).expect("remove blocked-send source");

    assert!(!output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "cleaned\n");
    assert!(String::from_utf8_lossy(&output.stderr).contains("send on a closed channel"));
}

#[test]
fn reports_a_checked_error_for_a_channel_task_with_no_possible_progress() {
    let path = fixture_path("channel-blocked");
    fs::write(
        &path,
        channel_source("val [toInbox, inbox] = chan<num>(0)\nspawn { recv(inbox) }\n"),
    )
    .expect("write blocked channel source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run blocked channel source");
    fs::remove_file(path).expect("remove blocked channel source");

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("task remains blocked with no runnable work")
    );
}

#[test]
fn fail_fast_cancellation_removes_parked_channel_waiters() {
    let path = fixture_path("channel-cancelled-waiter");
    fs::write(
        &path,
        channel_source("val [toInbox, inbox] = chan<num>(0)\nval attempt = fn() {\n  defer onerror(err) { nil }\n  nursery {\n    spawn { recv(inbox) }\n    spawn { throw \"fail\" }\n  }\n}\nattempt()\nval sender = spawn { send(toInbox, 42) }\nawait(sender)\n"),
    )
    .expect("write cancellation source");
    let output = slug().arg(&path).output().expect("run cancellation source");
    fs::remove_file(path).expect("remove cancellation source");

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("task remains blocked with no runnable work")
    );
}

#[test]
fn spawned_tasks_share_root_globals() {
    let path = fixture_path("spawn-shared-globals");
    fs::write(
        &path,
        "val { await } = import(\"slug.channel\")\nvar answer = 0\nval task = spawn { answer = 42 }\nawait(task)\nprintln(answer)\n",
    )
    .expect("write shared-global task source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run shared-global task source");
    fs::remove_file(path).expect("remove shared-global task source");

    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "42\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn spawned_tasks_retain_immutable_collection_snapshots() {
    let path = fixture_path("spawn-collection-snapshots");
    fs::write(
        &path,
        "val { await } = import(\"slug.channel\")\n\
         enum UserKind { User { name, active = true } }\n\
         val list = [1, 2]\n\
         val bytes = 0x\"0203\"\n\
         val map = {name: \"Slug\", version: 1}\n\
         val user = UserKind.User {name: \"Slug\"}\n\
         val listTask = spawn { list }\n\
         val bytesTask = spawn { bytes }\n\
         val mapTask = spawn { map }\n\
         val userTask = spawn { user }\n\
         val nextList = list :+ 3\n\
         val nextBytes = bytes :+ 4\n\
         val nextMap = map + {version: 2}\n\
         val nextUser = user + {active: false}\n\
         val oldList = await(listTask)\n\
         val oldBytes = await(bytesTask)\n\
         val oldMap = await(mapTask)\n\
         val oldUser = await(userTask)\n\
         println(oldList, nextList, oldBytes, nextBytes, oldMap.version, nextMap.version, oldUser.active, nextUser.active)\n",
    )
    .expect("write task collection snapshot source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run task collection snapshot source");
    fs::remove_file(path).expect("remove task collection snapshot source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "[1, 2] [1, 2, 3] 0x\"0203\" 0x\"020304\" 1 2 true false\n"
    );
}

#[test]
fn spawned_tasks_share_the_variables_they_capture() {
    // As any closure does: the task sees the spawner's later writes, the
    // spawner sees the task's, wherever the spawn is nested.
    let path = fixture_path("spawn-capture-sharing");
    fs::write(
        &path,
        "val { await } = import(\"slug.channel\")\n\
         val direct = fn() { var value = 1; val task = spawn { value }; value = 2; await(task) }\n\
         val outer = fn() { var value = 1; val middle = fn() { val task = spawn { value }; value = 2; await(task) }; middle() }\n\
         val written = fn() { var value = 1; await(spawn { value = 3 }); value }\n\
         val inIf = fn() { var value = 1; if (true) { await(spawn { value = 4 }) }; value }\n\
         val inNursery = fn() { var value = 1; nursery { spawn { value = 5 } }; value }\n\
         val pinned = fn() { var value = 1; val at = value; val task = spawn { at }; value = 2; await(task) }\n\
         println(direct(), outer(), written(), inIf(), inNursery(), pinned())\n",
    )
    .expect("write capture-sharing task source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run capture-sharing task source");
    fs::remove_file(path).expect("remove capture-sharing task source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "2 2 3 4 5 1\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn propagates_unawaited_task_failures_when_the_root_settles() {
    let path = fixture_path("unawaited-task-failure");
    fs::write(
        &path,
        "spawn { throw \"child failure\" }\nprintln(\"parent\")\n",
    )
    .expect("write failing task source");
    let output = slug().arg(&path).output().expect("run failing task source");
    fs::remove_file(path).expect("remove failing task source");

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "parent\n");
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("uncaught throw: child failure")
    );
}

#[test]
fn propagates_unawaited_task_failures_when_a_nursery_settles() {
    let path = fixture_path("unawaited-nursery-task-failure");
    fs::write(
        &path,
        "println(nursery { spawn { throw \"child failure\" }; \"unreachable\" })\n",
    )
    .expect("write failing nursery source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run failing nursery source");
    fs::remove_file(path).expect("remove failing nursery source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("uncaught throw: child failure")
    );
}

#[test]
fn rejects_a_zero_nursery_limit() {
    let path = fixture_path("nursery-zero-limit");
    fs::write(&path, "nursery limit 0 { 42 }\n").expect("write zero-limit nursery source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run zero-limit nursery source");
    fs::remove_file(path).expect("remove zero-limit nursery source");

    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("nursery limit must be positive")
    );
}

#[test]
fn nursery_limit_releases_a_permit_after_a_task_settles() {
    let path = fixture_path("nursery-permit-release");
    fs::write(
        &path,
        "val { await } = import(\"slug.channel\")\nprintln(nursery limit 1 { val first = spawn { 1 }; await(first); val second = spawn { 2 }; await(second) })\n",
    )
    .expect("write permit-release nursery source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run permit-release nursery source");
    fs::remove_file(path).expect("remove permit-release nursery source");

    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "2\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn nursery_limit_queues_direct_tasks_beyond_active_capacity() {
    let path = fixture_path("nursery-pending-limit");
    fs::write(
        &path,
        "val { await } = import(\"slug.channel\")\nprintln(nursery limit 1 { val first = spawn { 1 }; val second = spawn { 2 }; await(first) + await(second) })\n",
    )
    .expect("write queued-task nursery source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run queued-task nursery source");
    fs::remove_file(path).expect("remove pending-limit nursery source");

    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "3\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn awaiting_a_queued_task_preserves_nursery_admission_order() {
    let path = fixture_path("nursery-admission-order");
    fs::write(
        &path,
        "val { await } = import(\"slug.channel\")\nnursery limit 1 { val first = spawn { println(\"first\"); 1 }; val second = spawn { println(\"second\"); 2 }; await(second) }\n",
    )
    .expect("write admission-order source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run admission-order source");
    fs::remove_file(path).expect("remove admission-order source");

    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "first\nsecond\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn awaiting_a_later_task_drives_the_ready_queue_in_spawn_order() {
    let path = fixture_path("task-ready-order");
    fs::write(
        &path,
        "val { await } = import(\"slug.channel\")\nval first = spawn { println(\"first\"); 1 }\nval second = spawn { println(\"second\"); 2 }\nawait(second)\n",
    )
    .expect("write ready-order source");
    let output = slug().arg(&path).output().expect("run ready-order source");
    fs::remove_file(path).expect("remove ready-order source");

    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "first\nsecond\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn explicit_nursery_cancels_pending_siblings_after_a_child_failure() {
    let path = fixture_path("nursery-fail-fast");
    fs::write(
        &path,
        "nursery { spawn { throw \"first failure\" }; spawn { println(\"sibling ran\") } }\n",
    )
    .expect("write fail-fast nursery source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run fail-fast nursery source");
    fs::remove_file(path).expect("remove fail-fast nursery source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("uncaught throw: first failure")
    );
}

#[test]
fn a_variable_named_limit_can_be_a_nursery_limit() {
    let path = fixture_path("nursery-limit-name");
    fs::write(
        &path,
        "val tasks = import(\"slug.channel\")\n\
         val limit = 2\n\
         println(nursery limit limit {\n\
           val a = spawn { 1 }\n\
           val b = spawn { 2 }\n\
           [tasks.await(a), tasks.await(b)]\n\
         })\n",
    )
    .expect("write nursery limit source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run nursery limit source");
    fs::remove_file(path).expect("remove nursery limit source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "[1, 2]\n");
}

#[test]
fn a_blocked_task_is_reported_where_it_waits() {
    for (name, source, line) in [
        (
            "blocked-in-call",
            "val [_, c] = chan<num>()\nval wait = fn():num|nil {\n  select { recv c }\n}\nwait()\n",
            3,
        ),
        (
            "blocked-child",
            "val [_, c] = chan<num>()\nval t = spawn { select { recv c } }\nprintln(\"spawned\")\n",
            2,
        ),
    ] {
        let path = fixture_path(name);
        fs::write(&path, source).expect("write blocked task source");
        let output = slug()
            .arg("--diagnostic-format=json")
            .arg(&path)
            .output()
            .expect("run blocked task source");
        fs::remove_file(&path).expect("remove blocked task source");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let line_text = stderr
            .lines()
            .find(|line| line.starts_with('{'))
            .expect("a diagnostic");
        let diagnostic: serde_json::Value =
            serde_json::from_str(line_text).expect("diagnostic JSON");
        assert_eq!(
            diagnostic["message"],
            "task remains blocked with no runnable work"
        );
        assert_eq!(diagnostic["location"]["line"], line, "{name}: {diagnostic}");
    }
}

#[test]
fn a_fork_cannot_update_a_variable_it_captured() {
    // `found = found + ...` compiles to one instruction that updates in
    // place. A fork that reaches it through a function made outside it
    // fails as before, and the variable keeps its value.
    let path = fixture_path("fork-captured-update");
    fs::write(
        &path,
        "val main = fn() {\n    var found:map<str, num> = {a: 1}\n    val add = fn() { found = found + {b: 2} }\n    val t = fork { add(); 1 }\n    val result = fn() {\n        defer onerror(e) { println((e as {msg: str}).msg) }\n        select { await t }\n    }\n    result()\n    println(found)\n}\n",
    )
    .expect("write fork update source");
    let output = slug().arg(&path).output().expect("run fork update source");
    fs::remove_file(path).expect("remove fork update source");

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.starts_with("a fork cannot "), "{stdout}");
    assert!(stdout.ends_with("{\"a\": 1}\n"), "{stdout}");
}

#[test]
fn a_fork_indexes_its_snapshot_of_a_module_variable() {
    // `table[k]` and `table.b` read the variable in place. A fork reads its
    // snapshot, though the variable changed after it started; a task var's
    // own copy, a local, and a capture read as before.
    let path = fixture_path("fork-indexed-read");
    fs::write(
        &path,
        "var table = {a: 1, b: 2}\ntask var mine = {c: 3}\nval main = fn() {\n    val k = \"a\"\n    val local = {d: 4}\n    val t = fork {\n        val get = fn() { local.d }\n        [table[k], table.b, mine.c, local[\"d\"], get()]\n    }\n    table = {a: 10, b: 20}\n    println(select { await t })\n    println([table[k], table.b])\n}\n",
    )
    .expect("write fork read source");
    let output = slug().arg(&path).output().expect("run fork read source");
    fs::remove_file(path).expect("remove fork read source");

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout, "[1, 2, 3, 4, 4]\n[10, 20]\n", "{stderr}");
}

#[test]
fn a_fork_beyond_the_running_fork_limit_fails_with_a_fork_error() {
    let path = fixture_path("fork-limit");
    fs::write(
        &path,
        "val main = fn() {\n    val [_, gate] = chan<nil>(0)\n    val first = fork { select { recv gate } }\n    val second = fork { select { recv gate } }\n    val third = fork { 3 }\n    select { await third }\n}\n",
    )
    .expect("write fork limit source");
    let output = slug()
        .env("SLUG_MAX_FORKS", "2")
        .arg(&path)
        .output()
        .expect("run fork limit source");
    let unlimited = slug().arg(&path).output().expect("run fork limit source");
    fs::remove_file(path).expect("remove fork limit source");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("this fork cannot start: 2 forks are running already"),
        "{stderr}"
    );
    // Under the default limit the same program gets past the third fork,
    // then fails only because the first two still wait.
    assert!(
        !String::from_utf8(unlimited.stderr)
            .unwrap()
            .contains("cannot start"),
    );
}

#[test]
fn slug_max_forks_must_be_a_positive_whole_number() {
    let output = slug()
        .env("SLUG_MAX_FORKS", "none")
        .arg("--version")
        .output()
        .expect("run slug with a bad fork limit");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("SLUG_MAX_FORKS must be a positive whole number, got `none`")
    );
}

#[test]
fn a_finished_fork_frees_its_place_before_its_spawner_sees_it_settle() {
    // At a limit of one, forks awaited one after another always fit.
    let path = fixture_path("fork-limit-sequential");
    fs::write(
        &path,
        "val run = fn(i:num, total:num):num { if (i == 2000) { total } else { recur(i + 1, total + select { await fork { 1 } }) } }\nval main = fn() { println(run(0, 0)) }\n",
    )
    .expect("write sequential forks source");
    let output = slug()
        .env("SLUG_MAX_FORKS", "1")
        .arg(&path)
        .output()
        .expect("run sequential forks source");
    fs::remove_file(path).expect("remove sequential forks source");

    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "",
        "a finished fork still held its place"
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "2000\n");
}

#[test]
fn a_fork_cancelled_while_its_children_settle_frees_its_place() {
    // The first fork's body returns while its child waits on a long timer;
    // its sibling's failure cancels it there. Its island must stop rather
    // than keep waiting, so two forks fit under a limit of two afterwards.
    let path = fixture_path("fork-cancelled-settling");
    fs::write(
        &path,
        "val main = fn() {\n\
             val run = fn():num {\n\
                 defer onerror(err) { 0 }\n\
                 nursery {\n\
                     fork { spawn { select { after 60000 } }; 1 }\n\
                     fork { select { after 50 }; throw \"stop\" }\n\
                 }\n\
                 1\n\
             }\n\
             run()\n\
             select { after 200 }\n\
             val a = fork { select { after 20 }; 1 }\n\
             val b = fork { select { after 20 }; 2 }\n\
             println(select { await a } + select { await b })\n\
         }\n",
    )
    .expect("write cancelled settling source");
    let output = slug()
        .env("SLUG_MAX_FORKS", "2")
        .arg(&path)
        .output()
        .expect("run cancelled settling source");
    fs::remove_file(path).expect("remove cancelled settling source");

    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "3\n");
}

#[test]
fn a_fork_cannot_import_a_module_whose_initialization_is_still_running() {
    // `main` imports a module that takes a while to initialize; a fork asks
    // for it meanwhile. Only threads make the two overlap.
    let directory =
        std::env::temp_dir().join(format!("slug-cli-initializing-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("create module directory");
    fs::write(
        directory.join("slowinit.slug"),
        "val spin = fn(i:num):num { if (i == 0) { 0 } else { recur(i - 1) } }\nspin(3000000)\nexport val value = 5\n",
    )
    .expect("write slow module");
    let path = directory.join("main.slug");
    fs::write(
        &path,
        "val main = fn() {\n    val t = fork { select { after 50 }; import(\"slowinit\").value }\n    println(import(\"slowinit\").value)\n    println(select { await t })\n}\n",
    )
    .expect("write importing source");
    // The overlap depends on the spin taking longer than the fork's wait,
    // which compiled code would not, so the module stays interpreted.
    let output = slug()
        .env("SLUG_NATIVE", "off")
        .arg(&path)
        .output()
        .expect("run importing source");
    fs::remove_dir_all(&directory).expect("remove module directory");

    assert_eq!(String::from_utf8(output.stdout).unwrap(), "5\n");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("a fork cannot initialize `slowinit`, as `import` would"),
        "{stderr}"
    );
}
