//! What a checkout or a file from someone else must not be able to do.

use super::*;

use std::path::PathBuf;

fn scratch(name: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("slug-cli-untrusted-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create scratch directory");
    root
}

#[cfg(unix)]
#[test]
fn documentation_is_not_written_through_a_link() {
    use std::os::unix::fs::symlink;

    let root = scratch("documentation");
    let outside = root.join("outside");
    let project = root.join("project");
    for folder in ["docs", "docs.new"] {
        fs::create_dir_all(outside.join(folder)).expect("create folder");
        fs::write(outside.join(folder).join("keep.txt"), "kept").expect("write file");
    }
    fs::create_dir_all(&project).expect("create project");
    fs::write(project.join("project.toml"), "name = \"app\"\n").expect("write project");
    let sync = || {
        let output = slug()
            .current_dir(&project)
            .args(["init", "--sync"])
            .output()
            .expect("run slug");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    // The language documentation is replaced whole: a link in its place goes,
    // not what it points at.
    for link in ["slug-lang", ".slug-lang.new"] {
        symlink(&outside, project.join(link)).expect("link documentation");
    }
    sync();
    assert!(outside.join("docs/keep.txt").is_file());
    assert!(project.join("slug-lang").is_dir());
    assert!(!project.join("slug-lang").is_symlink());
    fs::remove_dir_all(project.join(".slug")).expect("remove .slug");

    symlink(&outside, project.join(".slug")).expect("link .slug");
    let said = sync();
    assert!(said.contains(".slug/docs/ is not written"), "{said}");
    assert!(outside.join("docs/keep.txt").is_file());
    assert!(outside.join("docs.new/keep.txt").is_file());
    assert!(!outside.join(".gitignore").exists());

    fs::remove_file(project.join(".slug")).expect("unlink .slug");
    fs::create_dir_all(project.join(".slug")).expect("create .slug");
    symlink(root.join("made"), project.join(".slug/.gitignore")).expect("link .gitignore");
    sync();
    assert!(!root.join("made").exists());
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn interpolations_nested_too_deep_are_an_error() {
    let root = scratch("nesting");
    let source = root.join("deep.slug");
    let depth = 100_000;
    fs::write(
        &source,
        format!("val x = {}1{}\n", "\"${".repeat(depth), "}\"".repeat(depth)),
    )
    .expect("write source");
    let output = slug().arg(&source).output().expect("run slug");
    assert_eq!(output.status.code(), Some(1), "{:?}", output.status);
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("nests more than"), "{said}");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[cfg(unix)]
#[test]
fn an_artifact_that_is_not_a_file_is_not_read() {
    let root = scratch("artifact");
    let pipe = root.join("pipe.cslug");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("run mkfifo");
    assert!(made.success());
    for command in ["run", "report"] {
        // Opening the pipe would wait for a writer for ever.
        let output = slug().arg(command).arg(&pipe).output().expect("run slug");
        assert_eq!(output.status.code(), Some(1), "{command}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("not a regular file"), "{command}: {said}");
    }
    fs::remove_dir_all(root).expect("remove scratch directory");
}
