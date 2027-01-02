use super::*;
use std::{io::Write as _, process::Stdio};

const SERVER: &str = r#"val mcp = import("slug.net.mcp")
mcp.serve(mcp.server({
    name: "test",
    version: "1",
    tools: [
        mcp.tool({name: "echo", description: "Echoes.", input: {type: "object", properties: {said: {type: "string"}}, required: ["said"]}, run: fn(args) { mcp.text(args.said as str) }}),
        mcp.tool({name: "fail", description: "Fails.", input: {type: "object"}, run: fn(args) { throw "a secret" }}),
    ],
}))
"#;

const MESSAGES: &str = concat!(
    "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\"}}\n",
    "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
    "\n",
    "not json\n",
    "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"fail\"}}\r\n",
    "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"echo\",\"arguments\":{\"said\":\"é\"}}}",
);

/// Serves `MESSAGES` and gives what the server wrote to standard output and,
/// unless it was closed, to standard error.
fn serve(close_stderr: bool) -> (Vec<String>, String) {
    let path = fixture_path(if close_stderr { "mcp-closed" } else { "mcp" });
    fs::write(&path, SERVER).expect("write server source");
    let mut child = slug()
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start server");
    if close_stderr {
        drop(child.stderr.take());
    }
    child
        .stdin
        .take()
        .expect("server input")
        .write_all(MESSAGES.as_bytes())
        .expect("send messages");
    let output = child.wait_with_output().expect("wait for server");
    fs::remove_file(path).expect("remove server source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (
        String::from_utf8(output.stdout)
            .expect("replies are UTF-8")
            .lines()
            .map(str::to_owned)
            .collect(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn serves_a_message_a_line_until_input_ends() {
    let (replies, errors) = serve(false);
    // One reply for each request, and none for the notification or the blank
    // line. Each is a line of JSON and nothing else.
    assert_eq!(replies.len(), 4, "{replies:?}");
    for reply in &replies {
        assert!(reply.starts_with('{') && reply.ends_with('}'), "{reply}");
    }
    assert!(replies[0].contains("\"protocolVersion\":\"2025-06-18\""));
    assert!(replies[1].contains("-32700"));
    assert!(replies[2].contains("-32603"));
    assert!(!replies[2].contains("secret"));
    assert!(replies[3].contains("\"text\":\"é\""));
    assert_eq!(errors, "mcp: tool fail failed: a secret\n");
}

#[test]
fn a_log_that_cannot_be_written_does_not_end_the_server() {
    let (replies, _) = serve(true);
    assert_eq!(replies.len(), 4, "{replies:?}");
}
