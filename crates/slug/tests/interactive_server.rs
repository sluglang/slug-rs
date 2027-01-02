#[cfg(feature = "concurrency")]
use std::sync::{Arc, Mutex};
use std::{
    cell::RefCell,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    rc::Rc,
};

use interactive::{Diagnostic, DiagnosticCategory, EventOrigin, OutputError, OutputStream, Server};
use slug::{DesktopLoader, interactive};
use slug_frontend::compile;
#[cfg(feature = "concurrency")]
use slug_vm::NativeChannelProducer;
use slug_vm::Vm;
use slug_vm::{
    NativeArity, NativeCall, NativeModule, NativeOwnedValue, NativeStatus, RuntimeErrorKind,
};

fn request(
    id: u64,
    method: &str,
    session: Option<&str>,
    params: Option<serde_json::Value>,
) -> serde_json::Value {
    let mut request = serde_json::json!({ "id": id, "method": method });
    if let Some(session) = session {
        request["session"] = serde_json::json!(session);
    }
    if let Some(params) = params {
        request["params"] = params;
    }
    request
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf()
}

#[allow(clippy::needless_pass_by_value, clippy::unnecessary_wraps)]
fn completed(value: serde_json::Value, session_state: &str) -> Option<serde_json::Value> {
    Some(serde_json::json!({
        "status": "completed",
        "value": value,
        "session_state": session_state,
    }))
}

#[allow(clippy::unnecessary_wraps)]
fn stalled() -> Option<serde_json::Value> {
    Some(serde_json::json!({
        "status": "stalled",
        "session_state": "stalled",
    }))
}

#[allow(clippy::unnecessary_wraps)]
fn incomplete() -> Option<serde_json::Value> {
    Some(serde_json::json!({ "status": "incomplete" }))
}

#[cfg(feature = "concurrency")]
#[allow(clippy::unnecessary_wraps)]
fn session_state(state: &str) -> Option<serde_json::Value> {
    Some(serde_json::json!({ "session_state": state }))
}

#[test]
fn engine_initializes_opens_and_closes_a_session() {
    let mut server = Server::default();
    assert!(server.vm().global("cfg").is_some());

    let initialize = server.handle_line(
        &request(
            1,
            "initialize",
            None,
            Some(serde_json::json!({ "protocol": 1 })),
        )
        .to_string(),
    );
    assert!(initialize.ok);
    assert_eq!(
        initialize.result,
        Some(serde_json::json!({ "protocol": 1, "capabilities": { "sessions": true } }))
    );

    let opened = server.handle_line(&request(2, "session.open", None, None).to_string());
    assert!(opened.ok);
    assert_eq!(opened.result, Some(serde_json::json!({ "session": "s1" })));

    let closed = server.handle_line(&request(3, "session.close", Some("s1"), None).to_string());
    assert!(closed.ok);
    assert_eq!(closed.session.as_deref(), Some("s1"));
    assert_eq!(closed.result, Some(serde_json::Value::Null));
}

#[test]
fn engine_reports_protocol_failures_and_remains_usable() {
    let mut server = Server::default();
    let malformed = server.handle_line("{");
    assert!(!malformed.ok);
    assert_eq!(malformed.id, None);
    assert_eq!(malformed.error.expect("diagnostic").code, "malformed_json");

    let before_initialize = server.handle_line(&request(1, "session.open", None, None).to_string());
    assert_eq!(
        before_initialize.error.expect("diagnostic").code,
        "not_initialized"
    );

    let unknown_method = server.handle_line(&request(2, "unknown", None, None).to_string());
    assert_eq!(
        unknown_method.error.expect("diagnostic").code,
        "unknown_method"
    );

    let initialized = server.handle_line(
        &request(
            3,
            "initialize",
            None,
            Some(serde_json::json!({ "protocol": 1 })),
        )
        .to_string(),
    );
    assert!(initialized.ok);
    let unknown_session =
        server.handle_line(&request(4, "session.close", Some("s99"), None).to_string());
    assert_eq!(
        unknown_session.error.expect("diagnostic").code,
        "unknown_session"
    );
}

#[test]
fn session_persists_compiler_and_runtime_bindings_across_submissions() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    let defined = submit(&mut server, 3, &session, "val x = 10");
    assert!(defined.ok);
    assert_eq!(defined.result, completed(serde_json::Value::Null, "idle"));

    let evaluated = submit(&mut server, 4, &session, "x + 5");
    assert!(evaluated.ok);
    assert_eq!(evaluated.result, completed(serde_json::json!(15), "idle"));

    let function = submit(
        &mut server,
        5,
        &session,
        "val add = fn(value) { x + value }",
    );
    assert!(function.ok);
    let called = submit(&mut server, 6, &session, "add(7)");
    assert!(called.ok);
    assert_eq!(called.result, completed(serde_json::json!(17), "idle"));
}

#[test]
fn session_redeclaration_replaces_a_mutable_binding_value() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    assert_eq!(
        submit(&mut server, 3, &session, "var x = 1").result,
        completed(serde_json::Value::Null, "idle")
    );
    assert_eq!(
        submit(&mut server, 4, &session, "var x = 2").result,
        completed(serde_json::Value::Null, "idle")
    );
    assert_eq!(
        submit(&mut server, 5, &session, "x").result,
        completed(serde_json::json!(2), "idle")
    );
}

#[test]
fn session_declares_a_name_again_in_a_later_submission_only() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    for (id, source) in [(3, "val x = 1"), (4, "val x = \"a\"")] {
        assert_eq!(
            submit(&mut server, id, &session, source).result,
            completed(serde_json::Value::Null, "idle"),
            "{source}"
        );
    }
    assert_eq!(
        submit(&mut server, 5, &session, "x").result,
        completed(serde_json::json!("a"), "idle")
    );
    // A `{*}` leaves a name an earlier submission bound, for the checker as
    // when it runs.
    for (id, source) in [(6, "val a = 5"), (7, "val {*} = {a: \"z\"}")] {
        assert!(submit(&mut server, id, &session, source).ok, "{source}");
    }
    assert_eq!(
        submit(&mut server, 8, &session, "a + 1").result,
        completed(serde_json::json!(6), "idle")
    );
    // One submission is one unit, as a file is.
    assert!(!submit(&mut server, 9, &session, "val y = 1\nval y = 2").ok);
}

#[test]
fn session_infers_wrappers_from_retained_callable_signatures() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    assert!(
        submit(
            &mut server,
            3,
            &session,
            "val divide = fn(value) { value / 10 }",
        )
        .ok
    );
    assert!(
        submit(
            &mut server,
            4,
            &session,
            "val apply = fn(value) { divide(value) }",
        )
        .ok
    );

    let rejected = submit(&mut server, 5, &session, "apply(\"text\")");
    assert!(!rejected.ok);
    assert_eq!(
        rejected.error.expect("semantic diagnostic").category,
        DiagnosticCategory::Semantic
    );
}

#[test]
fn configured_server_provides_builtins_and_rejects_importing_them() {
    let root = workspace_root();
    let loader = DesktopLoader::new(&root, Some(root.join("lib")));
    let mut server = Server::with_desktop_loader(
        Vm::with_host(slug_vm::Shared::new(loader.clone())),
        loader.clone(),
    );
    let response = server.handle_line(
        &request(
            1,
            "initialize",
            None,
            Some(serde_json::json!({ "protocol": 1 })),
        )
        .to_string(),
    );
    assert!(response.ok);
    let session = open_session(&mut server);

    let implicit = submit(&mut server, 3, &session, "len(\"hello\")");
    assert!(implicit.ok, "{implicit:?}");
    assert_eq!(implicit.result, completed(serde_json::json!(5), "idle"));

    let imported = submit(&mut server, 6, &session, "import(\"slug.builtin\")");
    assert!(!imported.ok);
    assert_eq!(
        imported.error.expect("semantic diagnostic").code,
        "invalid_import"
    );

    let error = submit(
        &mut server,
        7,
        &session,
        "val kind = fn(v) { match v { x: Error => x.msg; _ => \"other\" } }\nkind(Error(msg = \"m\"))",
    );
    assert!(error.ok, "{error:?}");
    assert_eq!(error.result, completed(serde_json::json!("m"), "idle"));

    let keys = submit(&mut server, 5, &session, "keys({only: 1})");
    assert!(keys.ok, "{keys:?}");
    assert_eq!(keys.result, completed(serde_json::json!(["only"]), "idle"));

    let missing = submit(&mut server, 4, &session, "import(\"missing.module\")");
    assert!(!missing.ok);
    assert_eq!(
        missing.error.expect("runtime diagnostic").category,
        DiagnosticCategory::Module
    );
}

#[test]
#[cfg(feature = "concurrency")]
fn imported_channel_calls_suspend_and_resume_in_an_interactive_task() {
    let root = workspace_root();
    let loader = DesktopLoader::new(&root, Some(root.join("lib")));
    let mut server =
        Server::with_desktop_loader(Vm::with_host(slug_vm::Shared::new(loader.clone())), loader);
    assert!(
        server
            .handle_line(
                &request(
                    1,
                    "initialize",
                    None,
                    Some(serde_json::json!({ "protocol": 1 }))
                )
                .to_string()
            )
            .ok
    );
    let session = open_session(&mut server);

    let waiting = submit(
        &mut server,
        3,
        &session,
        "val {*} = import('slug.channel')\nval [toMsg, msg] = chan<str>(8)\nrecv(msg) /> fn(value) { println('received', value) }",
    );
    assert_eq!(waiting.result, stalled());

    let sent = submit(&mut server, 4, &session, "send(toMsg, 'hello')");
    assert!(sent.ok, "{sent:?}");
    assert_eq!(
        server.take_events()[0].data,
        serde_json::json!("received hello\n")
    );
}

#[test]
#[cfg(not(feature = "concurrency"))]
fn slim_server_accepts_a_sender_while_a_cell_is_stalled() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    let waiting = submit(
        &mut server,
        3,
        &session,
        "val [toMsg, msg] = chan<num>(8)\nselect { recv msg /> fn(value) { println(value) } }",
    );
    assert_eq!(waiting.result, stalled());

    let sent = submit(&mut server, 4, &session, "select { send toMsg, 2 }");
    assert!(sent.ok, "{sent:?}");
    assert_eq!(server.take_events()[0].data, serde_json::json!("2\n"));
}

#[test]
#[cfg(not(feature = "concurrency"))]
fn slim_retained_cells_share_committed_mutable_bindings() {
    let mut server = initialized_server();
    let session = open_session(&mut server);
    let waiting = submit(
        &mut server,
        3,
        &session,
        "var n = 0\nval [toGate, gate] = chan<bool>(1)\nval f = fn() { select { recv gate }; n = n + 1 }\nf()",
    );
    assert_eq!(waiting.result, stalled());
    assert!(submit(&mut server, 4, &session, "select { send toGate, true }").ok);
    let value = submit(&mut server, 5, &session, "n");
    assert_eq!(value.result, completed(serde_json::json!(1), "idle"));
}

#[test]
fn submission_runs_later_binding_free_forms_after_a_stall() {
    let root = workspace_root();
    let loader = DesktopLoader::new(&root, Some(root.join("lib")));
    let mut server =
        Server::with_desktop_loader(Vm::with_host(slug_vm::Shared::new(loader.clone())), loader);
    assert!(
        server
            .handle_line(
                &request(
                    1,
                    "initialize",
                    None,
                    Some(serde_json::json!({ "protocol": 1 })),
                )
                .to_string(),
            )
            .ok
    );
    let session = open_session(&mut server);

    let response = submit(
        &mut server,
        3,
        &session,
        "val {*} = import('slug.channel')\nvar n = 0\nval [toGate, gate] = chan<bool>(1)\nval f = fn() { recv(gate); n = n + 1 }\nf()\nsend(toGate, true)\nprintln(n)",
    );

    assert!(response.ok, "{response:?}");
    assert_eq!(response.result, completed(serde_json::Value::Null, "idle"));
    let events = server.take_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, serde_json::json!("1\n"));
    assert_eq!(
        submit(&mut server, 4, &session, "n").result,
        completed(serde_json::json!(1), "idle")
    );
}

#[test]
fn completed_submission_preserves_its_value_while_session_work_is_stalled() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    assert!(submit(&mut server, 3, &session, "val [_, gate] = chan<bool>(1)").ok);
    assert_eq!(
        submit(
            &mut server,
            4,
            &session,
            "val f = fn() { select { recv gate } }\nf()",
        )
        .result,
        stalled()
    );
    assert_eq!(
        submit(&mut server, 5, &session, "1 + 9").result,
        completed(serde_json::json!(10), "stalled")
    );
}

#[test]
#[cfg(not(feature = "concurrency"))]
fn slim_pump_drives_each_retained_cell_once_per_cycle() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    let response = submit(
        &mut server,
        3,
        &session,
        "val [toA, a] = chan<bool>(1)\nval [_, b] = chan<bool>(1)\nval wait_a = fn() { select { recv a }; println('A') }\nval wait_b = fn() { select { recv b }; println('B') }\nwait_a()\nwait_b()\nselect { send toA, true }",
    );

    assert_eq!(
        response.result,
        completed(serde_json::Value::Null, "stalled")
    );
    let events = server.take_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, serde_json::json!("A\n"));
}

#[test]
#[cfg(not(feature = "concurrency"))]
fn closing_a_slim_session_removes_retained_channel_waiters() {
    let mut server = initialized_server();
    let waiting = open_session(&mut server);
    let sender = open_session(&mut server);
    let module = NativeModule::new(
        "test.interactive_slim_close",
        Rc::new(RefCell::new(Option::<NativeOwnedValue>::None)),
    )
    .expect("native module");
    let channel = module
        .function("shared_queue", NativeArity::Exact(0), shared_queue)
        .expect("native function");
    server
        .define_host_native(channel)
        .expect("register shared channel factory");

    assert!(
        submit(
            &mut server,
            3,
            &waiting,
            "val [toQueue, queue] = shared_queue()"
        )
        .ok
    );
    assert_eq!(
        submit(&mut server, 4, &waiting, "select { recv queue }").result,
        stalled()
    );
    assert_eq!(
        submit(&mut server, 5, &waiting, "select { recv queue }").result,
        stalled()
    );
    assert!(
        server
            .handle_line(&request(6, "session.close", Some(&waiting), None).to_string())
            .ok
    );

    assert!(
        submit(
            &mut server,
            7,
            &sender,
            "val [toQueue, queue] = shared_queue()"
        )
        .ok
    );
    assert!(submit(&mut server, 8, &sender, "select { send toQueue, 9 }").ok);
    assert_eq!(
        submit(&mut server, 9, &sender, "select { recv queue }").result,
        completed(serde_json::json!(9), "idle")
    );
}

#[test]
#[cfg(not(feature = "concurrency"))]
fn failed_slim_retained_cells_do_not_commit_their_bindings() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    assert!(
        submit(
            &mut server,
            3,
            &session,
            "val [toQueue, queue] = chan<bool>(1)"
        )
        .ok
    );
    assert_eq!(
        submit(
            &mut server,
            4,
            &session,
            "var leaked = select { recv queue /> fn(_) { throw 42 } }",
        )
        .result,
        stalled()
    );

    let failure = submit(&mut server, 5, &session, "select { send toQueue, true }");
    assert!(!failure.ok);
    assert_eq!(failure.error.expect("retained cell failure").code, "thrown");

    let unavailable = submit(&mut server, 6, &session, "leaked");
    assert!(!unavailable.ok);
    assert_eq!(
        unavailable
            .error
            .expect("uncommitted binding diagnostic")
            .code,
        "name"
    );
    assert_eq!(
        submit(&mut server, 7, &session, "queue").result,
        completed(
            serde_json::json!({ "$opaque": "source", "display": "<source>" }),
            "idle",
        )
    );
}

#[test]
#[cfg(not(feature = "concurrency"))]
fn dropping_a_slim_server_cancels_all_retained_cells() {
    let mut server = initialized_server();
    let session = open_session(&mut server);
    assert!(submit(&mut server, 3, &session, "val [_, queue] = chan<bool>(1)").ok);
    assert_eq!(
        submit(&mut server, 4, &session, "select { recv queue }").result,
        stalled()
    );
    assert_eq!(
        submit(&mut server, 5, &session, "select { recv queue }").result,
        stalled()
    );

    drop(server);
}

#[test]
fn launched_program_output_has_a_root_origin() {
    let root = workspace_root();
    let loader = DesktopLoader::new(&root, Some(root.join("lib")));
    let mut server = Server::with_desktop_loader(
        Vm::with_host(slug_vm::Shared::new(loader.clone())),
        loader.clone(),
    );
    let program = loader
        .compile_source("<root>", "println('worker started')")
        .expect("compile root program");

    server.run_root_program(&program).expect("run root program");
    let events = server.take_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].origin, EventOrigin::Root);
    assert_eq!(events[0].event, "stdout");
    assert_eq!(events[0].data, serde_json::json!("worker started\n"));
}

#[test]
fn session_accumulates_incomplete_source_without_affecting_other_sessions() {
    let mut server = initialized_server();
    let first = open_session(&mut server);
    let second = open_session(&mut server);

    let opening = submit(&mut server, 3, &first, "val add = fn(a, b) {");
    assert_eq!(opening.result, incomplete());
    assert!(opening.ok);

    let independent = submit(&mut server, 4, &second, "1 + 2");
    assert_eq!(independent.result, completed(serde_json::json!(3), "idle"));

    let body = submit(&mut server, 5, &first, "a + b");
    assert_eq!(body.result, incomplete());
    let complete = submit(&mut server, 6, &first, "}");
    assert_eq!(complete.result, completed(serde_json::Value::Null, "idle"));

    let called = submit(&mut server, 7, &first, "add(2, 3)");
    assert_eq!(called.result, completed(serde_json::json!(5), "idle"));
}

#[test]
fn invalid_and_semantic_submissions_clear_pending_source() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    let invalid = submit(&mut server, 3, &session, "val =");
    assert!(!invalid.ok);
    assert_eq!(
        invalid.error.expect("parse diagnostic").category,
        DiagnosticCategory::Parse
    );

    let reusable = submit(&mut server, 4, &session, "1 + 2");
    assert_eq!(reusable.result, completed(serde_json::json!(3), "idle"));

    let semantic = submit(&mut server, 5, &session, "1 + true");
    assert!(!semantic.ok);
    assert_eq!(
        semantic.error.expect("semantic diagnostic").category,
        DiagnosticCategory::Semantic
    );
    let reusable = submit(&mut server, 6, &session, "3 + 4");
    assert_eq!(reusable.result, completed(serde_json::json!(7), "idle"));
}

#[test]
fn session_completes_nested_blocks_and_delimited_source_incrementally() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    for (id, source) in [(3, "val nested = fn() {"), (4, "{ { 42 } }")] {
        assert_eq!(
            submit(&mut server, id, &session, source).result,
            incomplete()
        );
    }
    assert_eq!(
        submit(&mut server, 5, &session, "}").result,
        completed(serde_json::Value::Null, "idle")
    );
    assert_eq!(
        submit(&mut server, 6, &session, "nested()").result,
        completed(serde_json::json!(42), "idle")
    );

    assert_eq!(
        submit(&mut server, 7, &session, "val values = [").result,
        incomplete()
    );
    assert_eq!(
        submit(&mut server, 8, &session, "1]").result,
        completed(serde_json::Value::Null, "idle")
    );
}

#[test]
fn session_retains_incomplete_strings_but_clears_complete_semantic_failures() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    assert_eq!(
        submit(&mut server, 3, &session, "val text = \"hello").result,
        incomplete()
    );
    assert_eq!(
        submit(&mut server, 4, &session, "world\"").result,
        completed(serde_json::Value::Null, "idle")
    );

    assert_eq!(
        submit(&mut server, 5, &session, "val invalid = fn() {").result,
        incomplete()
    );
    assert_eq!(
        submit(&mut server, 6, &session, "1 + true").result,
        incomplete()
    );
    let failed = submit(&mut server, 7, &session, "}");
    assert!(!failed.ok);
    assert_eq!(
        failed.error.expect("semantic diagnostic").category,
        DiagnosticCategory::Semantic
    );
    assert_eq!(
        submit(&mut server, 8, &session, "1 + 2").result,
        completed(serde_json::json!(3), "idle")
    );
}

#[test]
fn closing_a_session_discards_its_pending_source() {
    let mut server = initialized_server();
    let session = open_session(&mut server);
    assert_eq!(
        submit(&mut server, 3, &session, "val pending = fn() {").result,
        incomplete()
    );

    assert!(
        server
            .handle_line(&request(4, "session.close", Some(&session), None).to_string())
            .ok
    );
    let replacement = open_session(&mut server);
    assert_eq!(
        submit(&mut server, 5, &replacement, "1 + 2").result,
        completed(serde_json::json!(3), "idle")
    );
}

#[test]
fn compile_failures_do_not_commit_session_state() {
    let mut server = initialized_server();
    let session = open_session(&mut server);
    assert!(submit(&mut server, 3, &session, "val x = 10").ok);

    let failed = submit(&mut server, 4, &session, "val broken = 1 + true");
    assert!(!failed.ok);
    assert_eq!(
        failed.error.expect("source diagnostic").category,
        DiagnosticCategory::Semantic
    );

    let preserved = submit(&mut server, 5, &session, "x");
    assert!(preserved.ok);
    assert_eq!(preserved.result, completed(serde_json::json!(10), "idle"));
    let absent = submit(&mut server, 6, &session, "broken");
    assert!(!absent.ok);
    assert_eq!(absent.error.expect("runtime diagnostic").code, "name");
}

#[test]
fn closures_observe_later_mutations_in_their_session_environment() {
    let mut server = initialized_server();
    let session = open_session(&mut server);
    assert!(submit(&mut server, 3, &session, "var count = 1").ok);
    assert!(
        submit(
            &mut server,
            4,
            &session,
            "val increment = fn() { count = count + 1 }"
        )
        .ok
    );
    assert!(submit(&mut server, 5, &session, "increment()").ok);
    let count = submit(&mut server, 6, &session, "count");
    assert_eq!(count.result, completed(serde_json::json!(2), "idle"));
}

#[test]
fn output_is_captured_as_a_session_event() {
    let mut server = initialized_server();
    let session = open_session(&mut server);
    let response = submit(
        &mut server,
        3,
        &session,
        "print(\"hello\")\nprintln(\" world\")",
    );

    assert!(response.ok);
    let events = server.take_events();
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0].origin,
        EventOrigin::Session {
            session: session.clone()
        }
    );
    assert_eq!(events[0].event, "stdout");
    assert_eq!(events[0].data, serde_json::json!("hello"));
    assert_eq!(events[1].data, serde_json::json!(" world\n"));
}

#[test]
fn sessions_emit_output_with_their_own_explicit_attribution() {
    let mut server = initialized_server();
    let first = open_session(&mut server);
    let second = open_session(&mut server);

    assert!(submit(&mut server, 3, &first, "println('first')").ok);
    let events = server.take_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].origin, EventOrigin::Session { session: first });
    assert_eq!(events[0].data, serde_json::json!("first\n"));

    assert!(submit(&mut server, 4, &second, "println('second')").ok);
    let events = server.take_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].origin, EventOrigin::Session { session: second });
    assert_eq!(events[0].data, serde_json::json!("second\n"));
}

#[test]
fn host_and_background_output_are_explicitly_attributed_to_live_sessions() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    server
        .emit_output(&session, OutputStream::Stderr, "warning\\n")
        .expect("emit stderr event");
    let events = server.take_events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].origin,
        EventOrigin::Session {
            session: session.clone()
        }
    );
    assert_eq!(events[0].event, "stderr");
    assert_eq!(events[0].data, serde_json::json!("warning\\n"));

    assert!(
        server
            .handle_line(&request(3, "session.close", Some(&session), None).to_string())
            .ok
    );
    assert_eq!(
        server
            .emit_output(&session, OutputStream::Stdout, "late")
            .expect_err("closed sessions cannot receive output"),
        OutputError::UnknownSession(session)
    );
}

#[test]
fn sessions_observe_host_bindings_registered_after_they_open() {
    let mut server = initialized_server();
    let session = open_session(&mut server);
    let module = NativeModule::new("test.interactive_host", ()).expect("native module");
    let answer = module
        .function("host_answer", NativeArity::Exact(0), host_answer)
        .expect("native function");
    server
        .define_host_native(answer)
        .expect("register shared host binding");

    let response = submit(&mut server, 3, &session, "host_answer()");
    assert!(response.ok);
    assert_eq!(response.result, completed(serde_json::json!(42), "idle"));
}

#[test]
fn session_bindings_shadow_host_bindings_without_leaking_to_other_sessions() {
    let mut server = initialized_server();
    let first = open_session(&mut server);
    let second = open_session(&mut server);
    let module = NativeModule::new("test.interactive_host", ()).expect("native module");
    let answer = module
        .function("shared_name", NativeArity::Exact(0), host_answer)
        .expect("native function");
    server
        .define_host_native(answer)
        .expect("register shared host binding");

    assert!(submit(&mut server, 3, &first, "val shared_name = 10").ok);
    let first_value = submit(&mut server, 4, &first, "shared_name");
    let second_value = submit(&mut server, 5, &second, "shared_name()");

    assert_eq!(first_value.result, completed(serde_json::json!(10), "idle"));
    assert_eq!(
        second_value.result,
        completed(serde_json::json!(42), "idle")
    );
}

#[test]
fn sessions_retain_independent_bindings_and_closures() {
    let mut server = initialized_server();
    let first = open_session(&mut server);
    let second = open_session(&mut server);

    assert!(submit(&mut server, 3, &first, "var x = 10").ok);
    assert!(submit(&mut server, 4, &first, "val read = fn() { x }").ok);
    assert!(submit(&mut server, 5, &second, "var x = 20").ok);
    assert!(submit(&mut server, 6, &second, "val read = fn() { x }").ok);
    assert!(submit(&mut server, 7, &first, "x = 11").ok);

    let first_value = submit(&mut server, 8, &first, "read()");
    let second_value = submit(&mut server, 9, &second, "read()");

    assert_eq!(first_value.result, completed(serde_json::json!(11), "idle"));
    assert_eq!(
        second_value.result,
        completed(serde_json::json!(20), "idle")
    );
}

#[test]
fn closing_a_session_preserves_the_other_session() {
    let mut server = initialized_server();
    let first = open_session(&mut server);
    let second = open_session(&mut server);
    assert!(submit(&mut server, 3, &second, "val x = 20").ok);

    let closed = server.handle_line(&request(4, "session.close", Some(&first), None).to_string());
    assert!(closed.ok);
    let rejected = submit(&mut server, 5, &first, "1");
    assert_eq!(
        rejected.error.expect("closed session diagnostic").code,
        "unknown_session"
    );
    let surviving = submit(&mut server, 6, &second, "x");
    assert_eq!(surviving.result, completed(serde_json::json!(20), "idle"));
}

#[test]
fn sessions_communicate_through_an_explicitly_shared_host_channel() {
    let mut server = initialized_server();
    let first = open_session(&mut server);
    let second = open_session(&mut server);
    let module = NativeModule::new(
        "test.interactive_shared_channel",
        Rc::new(RefCell::new(Option::<NativeOwnedValue>::None)),
    )
    .expect("native module");
    let channel = module
        .function("shared_queue", NativeArity::Exact(0), shared_queue)
        .expect("native function");
    server
        .define_host_native(channel)
        .expect("register shared channel factory");

    assert!(
        submit(
            &mut server,
            3,
            &first,
            "val [toQueue, queue] = shared_queue()"
        )
        .ok
    );
    assert!(
        submit(
            &mut server,
            4,
            &first,
            "select { send toQueue, 99 /> fn(_) { nil } }"
        )
        .ok
    );
    assert!(
        submit(
            &mut server,
            5,
            &second,
            "val [toQueue, queue] = shared_queue()"
        )
        .ok
    );
    let received = submit(&mut server, 6, &second, "select { recv queue }");

    assert_eq!(received.result, completed(serde_json::json!(99), "idle"));
}

#[test]
#[cfg(feature = "concurrency")]
fn stalled_form_allows_a_later_binding_free_submission_to_resume_it() {
    let mut server = initialized_server();
    let stalled_session = open_session(&mut server);
    let runnable = open_session(&mut server);
    let state = Arc::new(ProducerState(Mutex::new(None)));
    let module = NativeModule::new("test.interactive_ingress", state.clone()).expect("module");
    let input = module
        .function("session_pair", NativeArity::Exact(0), session_pair)
        .expect("native function");
    server
        .define_host_native(input)
        .expect("register input factory");

    let pending = submit(
        &mut server,
        3,
        &stalled_session,
        "val [toInbox, inbox] = session_pair()\nselect { recv inbox /> fn(value) { println('resumed', value) } }",
    );
    assert_eq!(pending.result, stalled());
    let rejected = submit(&mut server, 4, &stalled_session, "val later = 1");
    assert_eq!(
        rejected.error.expect("background binding diagnostic").code,
        "background_bindings"
    );
    let sent = submit(
        &mut server,
        5,
        &stalled_session,
        "select { send toInbox, 99 }",
    );
    assert_eq!(sent.result, completed(serde_json::Value::Null, "idle"));
    let events = server.take_events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].origin,
        EventOrigin::Session {
            session: stalled_session.clone()
        }
    );
    assert_eq!(events[0].data, serde_json::json!("resumed 99\n"));

    let completed_response = submit(&mut server, 6, &runnable, "6 * 7");
    assert_eq!(
        completed_response.result,
        completed(serde_json::json!(42), "idle")
    );

    let resumed =
        server.handle_line(&request(7, "session.poll", Some(&stalled_session), None).to_string());
    assert_eq!(resumed.result, session_state("idle"));
}

#[test]
#[cfg(feature = "concurrency")]
fn submitted_tasks_supervise_spawned_children() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    let response = submit(&mut server, 3, &session, "spawn { println('child ran') }");

    assert!(response.ok, "{response:?}");
    let events = server.take_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].origin, EventOrigin::Session { session });
    assert_eq!(events[0].event, "stdout");
    assert_eq!(events[0].data, serde_json::json!("child ran\n"));
}

#[test]
#[cfg(feature = "concurrency")]
fn pending_cell_bindings_are_not_visible_before_settlement() {
    let mut server = initialized_server();
    let session = open_session(&mut server);
    let state = Arc::new(ProducerState(Mutex::new(None)));
    let module = NativeModule::new("test.interactive_overlay", state.clone()).expect("module");
    let input = module
        .function("session_input", NativeArity::Exact(0), session_input)
        .expect("native function");
    server
        .define_host_native(input)
        .expect("register input factory");

    let pending = submit(
        &mut server,
        3,
        &session,
        "val inbox = session_input()\nvar value = select { recv inbox }",
    );
    assert_eq!(pending.result, stalled());

    let unavailable = submit(&mut server, 4, &session, "value");
    assert_eq!(
        unavailable
            .error
            .expect("uncommitted binding diagnostic")
            .code,
        "name"
    );

    let producer = state
        .0
        .lock()
        .expect("producer state")
        .clone()
        .expect("session input producer");
    assert_eq!(
        producer.try_send(slug_vm::NativeSendValue::integer(42)),
        slug_vm::NativeProducerStatus::Sent
    );
    let settled = server.handle_line(&request(5, "session.poll", Some(&session), None).to_string());
    assert_eq!(settled.result, session_state("idle"));

    let value = submit(&mut server, 6, &session, "value");
    assert_eq!(value.result, completed(serde_json::json!(42), "idle"));
}

#[test]
#[cfg(feature = "concurrency")]
fn poll_delivers_a_background_task_failure() {
    let mut server = initialized_server();
    let session = open_session(&mut server);
    let state = Arc::new(ProducerState(Mutex::new(None)));
    let module = NativeModule::new("test.interactive_failure", state.clone()).expect("module");
    let input = module
        .function("session_input", NativeArity::Exact(0), session_input)
        .expect("native function");
    server
        .define_host_native(input)
        .expect("register input factory");

    let pending = submit(
        &mut server,
        3,
        &session,
        "val inbox = session_input()\nselect { recv inbox /> fn(_) { throw 42 } }",
    );
    assert_eq!(pending.result, stalled());
    let producer = state
        .0
        .lock()
        .expect("producer state")
        .clone()
        .expect("session input producer");
    assert_eq!(
        producer.try_send(slug_vm::NativeSendValue::integer(1)),
        slug_vm::NativeProducerStatus::Sent
    );

    let failure = server.handle_line(&request(4, "session.poll", Some(&session), None).to_string());
    assert!(!failure.ok);
    assert_eq!(failure.error.expect("background failure").code, "thrown");
}

#[test]
fn diagnostic_projection_preserves_source_and_runtime_structure() {
    let source = compile("interactive-source.slug", "val = 1").expect_err("invalid source");
    let source = Diagnostic::from_source(&source);
    assert_eq!(source.category, DiagnosticCategory::Parse);
    assert_eq!(
        source.location.expect("location").path,
        "interactive-source.slug"
    );

    let program = compile("interactive-runtime.slug", "throw 42").expect("valid source");
    let runtime = slug_vm::Vm::new()
        .run_named(&program, "main")
        .expect_err("throw fails");
    assert_eq!(runtime.kind, RuntimeErrorKind::Thrown);
    let runtime = Diagnostic::from_runtime(&runtime);
    assert_eq!(runtime.category, DiagnosticCategory::Runtime);
    assert_eq!(runtime.code, "thrown");
    assert_eq!(runtime.thrown.expect("thrown value"), serde_json::json!(42));

    let host = Diagnostic::host("io_failure", "cannot write output");
    assert_eq!(host.category, DiagnosticCategory::Host);
    assert_eq!(
        serde_json::to_value(host).expect("host diagnostic is serializable")["code"],
        "io_failure"
    );
}

#[test]
fn submitted_diagnostics_carry_stable_codes() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    for (id, source, code) in [
        (3, "val =", "expected_syntax"),
        (4, "missing_name", "name"),
        (5, "val zero = 0\n1 / zero", "divide_by_zero"),
    ] {
        let response = submit(&mut server, id, &session, source);
        assert_eq!(response.error.expect("diagnostic").code, code, "{source}");
    }

    let parse = submit(&mut server, 6, &session, "val =")
        .error
        .expect("parse diagnostic");
    let range = parse.range.expect("parse range");
    assert_eq!((range.start.column, range.end.column), (5, 6));
}

#[test]
fn submitted_values_use_the_value_json_form() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    let value = submit(
        &mut server,
        3,
        &session,
        "enum PointKind { Point { y, x } }\n[{b: 2.0, a: 0x\"0a\"}, PointKind.Point {y: 1, x: 2}, fn() { nil }]",
    );
    assert_eq!(
        value.result,
        completed(
            serde_json::json!([
                { "$map": [["a", { "$bytes": "0a" }], ["b", 2]] },
                { "$struct": { "y": 1, "x": 2 } },
                { "$opaque": "fn", "display": "<fn>" },
            ]),
            "idle"
        )
    );
}

#[test]
fn submitted_diagnostics_retain_source_kinds_and_locations() {
    let mut server = initialized_server();
    let session = open_session(&mut server);

    let parse = submit(&mut server, 3, &session, "val =");
    let parse = parse.error.expect("parse diagnostic");
    assert_eq!(parse.category, DiagnosticCategory::Parse);
    assert_eq!(
        parse.location.expect("parse location").path,
        "<interactive:s1>"
    );

    let semantic = submit(&mut server, 4, &session, "1 + true");
    let semantic = semantic.error.expect("semantic diagnostic");
    assert_eq!(semantic.category, DiagnosticCategory::Semantic);
    assert_eq!(
        semantic.location.expect("semantic location").path,
        "<interactive:s1>"
    );

    let runtime = submit(&mut server, 5, &session, "1 / 0");
    let runtime = runtime.error.expect("runtime diagnostic");
    assert_eq!(runtime.category, DiagnosticCategory::Runtime);
    assert_eq!(runtime.code, "divide_by_zero");
    assert_eq!(
        runtime.location.expect("runtime location").path,
        "<interactive:s1>"
    );
    assert!(!runtime.frames.is_empty());
}

#[test]
fn server_binary_keeps_ndjson_on_stdout() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_slug"))
        .arg("--server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start slug-server");
    let input = concat!(
        "{\"id\":1,\"method\":\"initialize\",\"params\":{\"protocol\":1}}\n",
        "{\"id\":2,\"method\":\"session.open\"}\n",
        "{\"id\":3,\"session\":\"s1\",\"method\":\"session.close\"}\n"
    );
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write input");
    let output = child.wait_with_output().expect("wait for server");

    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let lines = String::from_utf8(output.stdout).expect("stdout is UTF-8");
    let messages = lines
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("NDJSON response"))
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["result"]["protocol"], 1);
    assert_eq!(messages[1]["result"]["session"], "s1");
    assert_eq!(messages[2]["result"], serde_json::Value::Null);
}

#[test]
fn server_binary_returns_structured_slug_diagnostics_on_protocol_stdout() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_slug"))
        .arg("--server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start slug-server");
    let input = concat!(
        "{\"id\":1,\"method\":\"initialize\",\"params\":{\"protocol\":1}}\n",
        "{\"id\":2,\"method\":\"session.open\"}\n",
        "{\"id\":3,\"session\":\"s1\",\"method\":\"submit\",\"params\":{\"source\":\"1 + true\"}}\n",
        "{\"id\":4,\"session\":\"s1\",\"method\":\"session.close\"}\n"
    );
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write input");
    let output = child.wait_with_output().expect("wait for server");

    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let messages = String::from_utf8(output.stdout)
        .expect("stdout is UTF-8")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("NDJSON response"))
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[2]["id"], 3);
    assert_eq!(messages[2]["ok"], false);
    assert_eq!(messages[2]["error"]["version"], 2);
    assert_eq!(messages[2]["error"]["category"], "semantic");
    assert_eq!(messages[3]["result"], serde_json::Value::Null);

    // The command line reports the same failure with the same document.
    let path = std::env::temp_dir().join(format!("slug-server-schema-{}.slug", std::process::id()));
    std::fs::write(&path, "1 + true\n").expect("write schema source");
    let output = Command::new(env!("CARGO_BIN_EXE_slug"))
        .arg("--diagnostic-format=json")
        .arg(&path)
        .output()
        .expect("run schema source");
    std::fs::remove_file(&path).expect("remove schema source");
    let mut cli: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("CLI diagnostic JSON");
    let mut server = messages[2]["error"].clone();
    for document in [&mut cli, &mut server] {
        document["location"]["path"] = serde_json::Value::Null;
    }
    assert_eq!(cli, server);
}

#[test]
fn server_binary_preserves_a_binding_between_ndjson_submissions() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_slug"))
        .arg("--server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start slug-server");
    let input = concat!(
        "{\"id\":1,\"method\":\"initialize\",\"params\":{\"protocol\":1}}\n",
        "{\"id\":2,\"method\":\"session.open\"}\n",
        "{\"id\":3,\"session\":\"s1\",\"method\":\"submit\",\"params\":{\"source\":\"val x = 10\"}}\n",
        "{\"id\":4,\"session\":\"s1\",\"method\":\"submit\",\"params\":{\"source\":\"x + 5\"}}\n"
    );
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write input");
    let output = child.wait_with_output().expect("wait for server");

    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let messages = String::from_utf8(output.stdout)
        .expect("stdout is UTF-8")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("NDJSON response"))
        .collect::<Vec<_>>();
    assert_eq!(
        messages[2]["result"],
        serde_json::json!({ "status": "completed", "value": null, "session_state": "idle" })
    );
    assert_eq!(
        messages[3]["result"],
        serde_json::json!({ "status": "completed", "value": 15, "session_state": "idle" })
    );
}

#[test]
fn server_binary_emits_program_output_only_as_ndjson_events() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_slug"))
        .arg("--server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start slug-server");
    let input = concat!(
        "{\"id\":1,\"method\":\"initialize\",\"params\":{\"protocol\":1}}\n",
        "{\"id\":2,\"method\":\"session.open\"}\n",
        "{\"id\":3,\"session\":\"s1\",\"method\":\"submit\",\"params\":{\"source\":\"println('hello')\"}}\n"
    );
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write input");
    let output = child.wait_with_output().expect("wait for server");

    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let messages = String::from_utf8(output.stdout)
        .expect("stdout is UTF-8")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("NDJSON response"))
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 4);
    assert_eq!(
        messages[2],
        serde_json::json!({ "source": "session", "session": "s1", "event": "stdout", "data": "hello\n" })
    );
    assert_eq!(
        messages[3]["result"],
        serde_json::json!({ "status": "completed", "value": null, "session_state": "idle" })
    );
}

#[test]
fn server_binary_orders_output_before_a_failing_submission_response() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_slug"))
        .arg("--server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start slug-server");
    let input = concat!(
        "{\"id\":1,\"method\":\"initialize\",\"params\":{\"protocol\":1}}\n",
        "{\"id\":2,\"method\":\"session.open\"}\n",
        "{\"id\":3,\"session\":\"s1\",\"method\":\"submit\",\"params\":{\"source\":\"println('before failure')\\nthrow 1\"}}\n"
    );
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write input");
    let output = child.wait_with_output().expect("wait for server");

    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let messages = String::from_utf8(output.stdout)
        .expect("stdout is UTF-8")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("NDJSON message"))
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 4);
    assert_eq!(
        messages[2],
        serde_json::json!({ "source": "session", "session": "s1", "event": "stdout", "data": "before failure\n" })
    );
    assert_eq!(messages[3]["id"], 3);
    assert_eq!(messages[3]["ok"], false);
}

fn initialized_server() -> Server {
    let mut server = Server::default();
    let response = server.handle_line(
        &request(
            1,
            "initialize",
            None,
            Some(serde_json::json!({ "protocol": 1 })),
        )
        .to_string(),
    );
    assert!(response.ok);
    server
}

fn open_session(server: &mut Server) -> String {
    let response = server.handle_line(&request(2, "session.open", None, None).to_string());
    assert!(response.ok);
    response.result.expect("session result")["session"]
        .as_str()
        .expect("session identifier")
        .into()
}

fn submit(server: &mut Server, id: u64, session: &str, source: &str) -> interactive::Response {
    server.handle_line(
        &request(
            id,
            "submit",
            Some(session),
            Some(serde_json::json!({ "source": source })),
        )
        .to_string(),
    )
}

fn host_answer(call: &mut NativeCall<'_>) -> NativeStatus {
    call.return_value(NativeOwnedValue::integer(42))
}

fn shared_queue(call: &mut NativeCall<'_>) -> NativeStatus {
    let Some(state) = call
        .state::<Rc<RefCell<Option<NativeOwnedValue>>>>()
        .cloned()
    else {
        return call.report_contract_violation("shared queue state is unavailable");
    };
    let mut queue = state.borrow_mut();
    if let Some(existing) = queue.as_ref() {
        return call.return_value(existing.clone());
    }
    let channel = call.plain_channel(1);
    queue.replace(channel.clone());
    call.return_value(channel)
}

#[cfg(feature = "concurrency")]
struct ProducerState(Mutex<Option<NativeChannelProducer>>);

/// Both ends of a new buffered channel, for a session to send on itself.
#[cfg(feature = "concurrency")]
fn session_pair(call: &mut NativeCall<'_>) -> NativeStatus {
    let channel = call.plain_channel(1);
    call.return_value(channel)
}

#[cfg(feature = "concurrency")]
fn session_input(call: &mut NativeCall<'_>) -> NativeStatus {
    let (channel, producer) = call.channel(1);
    let Some(state) = call.state::<Arc<ProducerState>>() else {
        return call.report_contract_violation("input producer state is unavailable");
    };
    state
        .0
        .lock()
        .expect("producer state lock")
        .replace(producer);
    call.return_value(channel)
}
