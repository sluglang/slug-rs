//! The agent documentation `slug init` copies into a project: its language
//! guide's examples are programs this Slug runs.

use super::*;

#[test]
fn every_example_in_the_language_guide_runs() {
    let guide = fs::read_to_string(workspace_root().join("agent-docs/slug-lang/language.md"))
        .expect("read the language guide")
        // A Windows checkout ends its lines with CRLF.
        .replace("\r\n", "\n");
    let directory = std::env::temp_dir().join(format!("slug-agent-docs-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("create a directory for the examples");
    let examples = guide.split("\n```slug\n").skip(1);
    let mut ran = 0;
    for (index, rest) in examples.enumerate() {
        let source = rest.split("\n```").next().unwrap_or_default();
        let file = directory.join(format!("example{index}.slug"));
        fs::write(&file, source).expect("write an example");
        let output = slug().arg(&file).output().expect("run slug");
        assert!(
            output.status.success(),
            "example {index}:\n{source}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        ran += 1;
    }
    assert!(ran > 0, "the guide has no examples");
    fs::remove_dir_all(directory).expect("remove the examples");
}
