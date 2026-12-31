//! `slug stage`: building the native library of a clutch directory or a
//! project, outside any checkout.

use super::clutch_programs::scratch;
use super::*;

use std::path::Path;

const HEADER: &str = "#include <stdint.h>\nint64_t demo_answer(void);\n";

/// A crate whose `demo_answer` returns 42.
const RUST_CRATE: &[(&str, &str)] = &[
    (
        "native/rs/Cargo.toml",
        "[workspace]\n\n[package]\nname = \"demo-rs\"\nversion = \"0.1.0\"\n\
         edition = \"2024\"\n\n[lib]\ncrate-type = [\"staticlib\"]\n",
    ),
    (
        "native/rs/Cargo.lock",
        "version = 4\n\n[[package]]\nname = \"demo-rs\"\nversion = \"0.1.0\"\n",
    ),
    (
        "native/rs/src/lib.rs",
        "#[unsafe(no_mangle)]\npub extern \"C\" fn demo_answer() -> i64 {\n    42\n}\n",
    ),
];

/// Writes a clutch at `root` whose program prints what `demo_answer` returns,
/// with `native` as the rest of its `[native]` table.
fn write_clutch(root: &Path, native: &str, files: &[(&str, &str)]) {
    // Only this platform's: `pack` requires every library listed to be built.
    let platform = slug_desktop_loader::clutch::current_platform().expect("a desktop platform");
    let file = match std::env::consts::OS {
        "macos" => "libdemo.dylib",
        "windows" => "demo.dll",
        _ => "libdemo.so",
    };
    let libraries = format!("\"{platform}\" = \"native/{platform}/{file}\"\n");
    let manifest = format!(
        "name = \"demo\"\nversion = \"0.1.0\"\ndefault-program = \"answer\"\n\n\
         [modules]\n\"demo.answer\" = {{ source = \"modules/answer.slug\" }}\n\
         \"demo.native\" = {{ source = \"modules/native.slug\" }}\n\n\
         [programs]\nanswer = \"demo.answer\"\n\n\
         [native]\nprofile = \"core\"\nheaders = [\"native/source/demo.h\"]\n{native}\n\
         [native.libraries]\n{libraries}\n\
         [native.functions.\"demo.native\"]\n\
         answerRaw = {{ symbol = \"demo_answer\", signature = \"() -> i64\" }}\n"
    );
    // A program's own module cannot declare foreign functions.
    let program = "val {answer} = import(\"demo.native\")\nval main = fn() { println(answer()) }\n";
    let module = "foreign answerRaw = fn():num\nexport val answer = fn():num { answerRaw() }\n";
    for (name, contents) in [
        ("clutch.toml", manifest.as_str()),
        ("modules/answer.slug", program),
        ("modules/native.slug", module),
        ("native/source/demo.h", HEADER),
    ]
    .iter()
    .chain(files)
    {
        let file = root.join(name);
        fs::create_dir_all(file.parent().unwrap()).expect("create clutch folder");
        fs::write(file, contents).expect("write clutch file");
    }
}

/// Runs slug in `directory`, which must succeed, and returns what it printed.
fn succeed(directory: &Path, arguments: &[&str]) -> String {
    let output = slug()
        .current_dir(directory)
        .args(arguments)
        .output()
        .expect("run slug");
    assert!(
        output.status.success(),
        "{arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn stages_a_clutch_of_c_sources() {
    let root = scratch("stage-c");
    write_clutch(
        &root.join("demo.clutch"),
        "sources = [\"native/source/demo.c\"]\n",
        &[(
            "native/source/demo.c",
            "#include \"demo.h\"\nint64_t demo_answer(void) { return 41; }\n",
        )],
    );
    assert!(succeed(&root, &["stage", "demo.clutch"]).starts_with("staged "));
    assert_eq!(succeed(&root, &["demo.clutch"]), "41\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn stages_a_clutch_with_a_rust_crate_and_packs_it() {
    let root = scratch("stage-rust");
    write_clutch(
        &root.join("demo.clutch"),
        "\n[native.rust]\ncrate = \"native/rs\"\n",
        RUST_CRATE,
    );
    succeed(&root, &["stage", "demo.clutch"]);
    assert_eq!(succeed(&root, &["demo.clutch"]), "42\n");
    let archive = succeed(&root, &["pack", "demo.clutch", "work"]);
    assert_eq!(succeed(&root, &[archive.trim()]), "42\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// Writes a project named `demo` at `root` whose native code is at its root.
fn write_project(root: &Path) {
    let platform = slug_desktop_loader::clutch::current_platform().expect("a desktop platform");
    let file = match std::env::consts::OS {
        "macos" => "libdemo.dylib",
        "windows" => "demo.dll",
        _ => "libdemo.so",
    };
    let manifest = format!(
        "name = \"demo\"\nversion = \"0.1.0\"\n\n\
         [native]\nprofile = \"core\"\nheaders = [\"native/source/demo.h\"]\n\
         sources = [\"native/source/demo.c\"]\n\n\
         [native.libraries]\n\"{platform}\" = \"native/{platform}/{file}\"\n\n\
         [native.functions.\"demo.native\"]\n\
         answerRaw = {{ symbol = \"demo_answer\", signature = \"() -> i64\" }}\n"
    );
    let program = "val {answer} = import(\"demo.native\")\nval main = fn() { println(answer()) }\n";
    for (name, contents) in [
        ("project.toml", manifest.as_str()),
        ("src/main.slug", program),
        ("tests/answer.slug", program),
        (
            "src/demo/native.slug",
            "foreign answerRaw = fn():num\nexport val answer = fn():num { answerRaw() }\n",
        ),
        ("native/source/demo.h", HEADER),
        (
            "native/source/demo.c",
            "#include \"demo.h\"\nint64_t demo_answer(void) { return 43; }\n",
        ),
    ] {
        let file = root.join(name);
        fs::create_dir_all(file.parent().unwrap()).expect("create project folder");
        fs::write(file, contents).expect("write project file");
    }
}

#[test]
fn a_project_with_native_code_stages_runs_and_packs() {
    // A checkout's folder need not be named as its project is.
    let root = scratch("stage-project");
    let project = root.join("some-checkout");
    write_project(&project);

    let unstaged = slug()
        .current_dir(&project)
        .arg(".")
        .output()
        .expect("run slug");
    assert!(!unstaged.status.success());
    let stderr = String::from_utf8_lossy(&unstaged.stderr);
    assert!(stderr.contains("cannot access native library"), "{stderr}");

    assert!(succeed(&project, &["stage", "."]).starts_with("staged "));
    assert_eq!(succeed(&project, &["."]), "43\n");
    assert_eq!(succeed(&project, &["tests/answer.slug"]), "43\n");
    succeed(&project, &["compile", "src/main.slug", "answer.cslug"]);
    assert_eq!(succeed(&project, &["answer.cslug"]), "43\n");
    let archive = succeed(&project, &["pack", ".", "../work"]);
    assert_eq!(succeed(&project, &[archive.trim()]), "43\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_project_with_a_rust_crate_stages_runs_and_packs() {
    let root = scratch("stage-project-rust");
    let project = root.join("demo");
    write_project(&project);
    let file = project.join("project.toml");
    let manifest = fs::read_to_string(&file).expect("read project.toml");
    let manifest = manifest.replace("sources = [\"native/source/demo.c\"]\n", "")
        + "\n[native.rust]\ncrate = \"native/rs\"\n";
    fs::write(&file, manifest).expect("write project.toml");
    for (name, contents) in RUST_CRATE {
        let file = project.join(name);
        fs::create_dir_all(file.parent().unwrap()).expect("create crate folder");
        fs::write(file, contents).expect("write crate file");
    }
    succeed(&project, &["stage", "."]);
    assert_eq!(succeed(&project, &["."]), "42\n");
    let archive = succeed(&project, &["pack", ".", "../work"]);
    assert_eq!(succeed(&project, &[archive.trim()]), "42\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

/// A project at `root` that depends on nothing but what it is forked into:
/// it runs the `demo` project at `root/some-checkout`.
fn write_fork_user(root: &Path) -> std::path::PathBuf {
    let user = root.join("user");
    let dependency = succeed(&root.join("some-checkout"), &["pack", ".", "../work"]);
    fs::create_dir_all(user.join("src")).expect("create project folder");
    fs::write(user.join("project.toml"), "name = \"user\"\n").expect("write project.toml");
    fs::write(
        user.join("src/main.slug"),
        "val {answer} = import(\"demo.native\")\nval main = fn() { println(answer()) }\n",
    )
    .expect("write program");
    succeed(&user, &["add", dependency.trim()]);
    user
}

/// A platform this one is not, with a library nothing builds here.
fn add_another_platform(project: &Path) {
    let file = project.join("project.toml");
    let other = if std::env::consts::OS == "linux" {
        "\"windows-x86_64\" = \"native/windows-x86_64/demo.dll\""
    } else {
        "\"linux-x86_64\" = \"native/linux-x86_64/libdemo.so\""
    };
    let manifest = fs::read_to_string(&file).expect("read project.toml");
    let manifest = manifest.replace(
        "[native.libraries]\n",
        &format!("[native.libraries]\n{other}\n"),
    );
    fs::write(&file, manifest).expect("write project.toml");
}

#[test]
fn a_fork_needs_only_this_platform_s_library() {
    let root = scratch("fork-one-platform");
    let project = root.join("some-checkout");
    write_project(&project);
    succeed(&project, &["stage", "."]);
    let user = write_fork_user(&root);
    add_another_platform(&project);

    let fork = "demo=../some-checkout";
    assert_eq!(succeed(&user, &["--fork", fork, "."]), "43\n");

    // Publishing still needs every library.
    let packed = slug()
        .current_dir(&project)
        .args(["pack", ".", "../work"])
        .output()
        .expect("run slug");
    assert!(!packed.status.success());
    let stderr = String::from_utf8_lossy(&packed.stderr);
    assert!(stderr.contains("before packing"), "{stderr}");

    // And a fork needs this platform's.
    fs::remove_dir_all(
        project
            .join("native")
            .join(slug_desktop_loader::clutch::current_platform().expect("a desktop platform")),
    )
    .expect("remove the library");
    let unstaged = slug()
        .current_dir(&user)
        .args(["--fork", fork, "."])
        .output()
        .expect("run slug");
    assert!(!unstaged.status.success());
    let stderr = String::from_utf8_lossy(&unstaged.stderr);
    assert!(stderr.contains("slug stage"), "{stderr}");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn fork_native_builds_only_when_a_source_has_changed() {
    let root = scratch("fork-native");
    let project = root.join("some-checkout");
    write_project(&project);
    succeed(&project, &["stage", "."]);
    let user = write_fork_user(&root);
    // What a build script writes beside the library is not a source, so it
    // does not have the next run build again.
    fs::write(
        project.join("native/stage-prerequisites.sh"),
        "mkdir -p \"native/$1\" && echo built > \"native/$1/prerequisite\"\n",
    )
    .expect("write the build script");
    let built = project.join("native");
    let built = built.join(slug_desktop_loader::clutch::current_platform().expect("a platform"));
    fs::remove_dir_all(&built).expect("remove the library");

    let run = || {
        let output = slug()
            .current_dir(&user)
            .args(["--fork-native", "demo=../some-checkout", "."])
            .output()
            .expect("run slug");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    // Built because it is missing, then left alone.
    let (ok, stdout, stderr) = run();
    assert!(ok && stdout == "43\n", "{stdout}{stderr}");
    assert!(stderr.contains("building native code"), "{stderr}");
    let (ok, stdout, stderr) = run();
    assert!(ok && stdout == "43\n", "{stdout}{stderr}");
    assert!(!stderr.contains("building native code"), "{stderr}");

    // Built again when a source changes.
    let source = project.join("native/source/demo.c");
    let changed = fs::read_to_string(&source)
        .expect("read demo.c")
        .replace("43", "44");
    fs::write(&source, changed).expect("write demo.c");
    let (ok, stdout, stderr) = run();
    assert!(ok && stdout == "44\n", "{stdout}{stderr}");

    // And a build that fails says why.
    fs::write(&source, "not C\n").expect("write demo.c");
    let (ok, _, stderr) = run();
    assert!(!ok && stderr.contains("--fork-native demo:"), "{stderr}");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_project_s_native_table_needs_a_profile() {
    let root = scratch("stage-project-profile");
    write_project(&root.join("demo"));
    let file = root.join("demo/project.toml");
    let manifest = fs::read_to_string(&file).expect("read project.toml");
    fs::write(&file, manifest.replace("profile = \"core\"\n", "")).expect("write project.toml");
    let output = slug()
        .current_dir(root.join("demo"))
        .arg(".")
        .output()
        .expect("run slug");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("native: missing `profile`"), "{stderr}");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn stage_takes_only_clutch_directories_and_projects() {
    let root = scratch("stage-usage");
    for arguments in [&["stage"][..], &["stage", "work"], &["stage", "no.clutch"]] {
        let output = slug()
            .current_dir(&root)
            .args(arguments)
            .output()
            .expect("run slug");
        assert_eq!(output.status.code(), Some(1), "{arguments:?}");
    }
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[cfg(feature = "threads")]
#[test]
fn a_profile_counts_a_call_declared_to_only_wait_as_idle() {
    // Linux declares `nanosleep` only when POSIX is asked for, before any
    // header.
    let source = "#define _POSIX_C_SOURCE 200809L\n\
                  #include \"demo.h\"\n\
                  #ifdef _WIN32\n\
                  #include <windows.h>\n\
                  static void nap(void) { Sleep(200); }\n\
                  #else\n\
                  #include <time.h>\n\
                  static void nap(void) { struct timespec t = {0, 200000000}; nanosleep(&t, 0); }\n\
                  #endif\n\
                  int64_t demo_answer(void) { nap(); return 41; }\n";
    for (name, waits) in [("busy", false), ("waiting", true)] {
        let root = scratch(&format!("stage-waits-{name}"));
        let clutch = root.join("demo.clutch");
        write_clutch(
            &clutch,
            "sources = [\"native/source/demo.c\"]\n",
            &[("native/source/demo.c", source)],
        );
        if waits {
            let manifest = clutch.join("clutch.toml");
            let text = fs::read_to_string(&manifest).expect("read manifest");
            let text = text.replace("\"() -> i64\" }", "\"() -> i64\", waits = true }");
            fs::write(&manifest, text).expect("write manifest");
        }
        succeed(&root, &["stage", "demo.clutch"]);
        let folded = root.join("out.folded");
        let output = slug()
            .current_dir(&root)
            .env("SLUG_PROFILE", &folded)
            .arg("demo.clutch")
            .output()
            .expect("run slug");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let folded = fs::read_to_string(folded).expect("read profile");
        let named = folded.contains("answerRaw");
        let idle = folded.lines().any(|line| line.starts_with("(idle) "));
        assert_eq!((named, idle), (!waits, waits), "{folded}");
        fs::remove_dir_all(root).expect("remove scratch directory");
    }
}

#[test]
fn an_unknown_function_setting_is_warned_about_once_and_the_function_runs() {
    let root = scratch("stage-unknown-setting");
    let clutch = root.join("demo.clutch");
    write_clutch(
        &clutch,
        "sources = [\"native/source/demo.c\"]\n",
        &[(
            "native/source/demo.c",
            "#include \"demo.h\"\nint64_t demo_answer(void) { return 41; }\n",
        )],
    );
    let manifest = clutch.join("clutch.toml");
    let text = fs::read_to_string(&manifest).expect("read manifest");
    let text = text.replace("\"() -> i64\" }", "\"() -> i64\", later = true }");
    fs::write(&manifest, text).expect("write manifest");
    for arguments in [&["stage", "demo.clutch"][..], &["demo.clutch"]] {
        let output = slug()
            .current_dir(&root)
            .args(arguments)
            .output()
            .expect("run slug");
        assert!(output.status.success(), "{arguments:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            stderr.matches("unknown setting `later` ignored").count(),
            1,
            "{stderr}"
        );
    }
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn a_clutch_that_needs_a_later_slug_is_not_built() {
    let root = scratch("stage-later-slug");
    let clutch = root.join("demo.clutch");
    write_clutch(
        &clutch,
        "sources = [\"native/source/demo.c\"]\n",
        &[(
            "native/source/demo.c",
            "#include \"demo.h\"\nint64_t demo_answer(void) { return 41; }\n",
        )],
    );
    let manifest = clutch.join("clutch.toml");
    let text = fs::read_to_string(&manifest).expect("read manifest");
    let text = text.replace("\"() -> i64\" }", "\"() -> i64\", later = true }");
    fs::write(&manifest, format!("requires-slug = \"999.0\"\n{text}")).expect("write manifest");
    let output = slug()
        .current_dir(&root)
        .args(["stage", "demo.clutch"])
        .output()
        .expect("run slug");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("requires Slug 999.0.0 or later"),
        "{stderr}"
    );
    let staged = String::from_utf8_lossy(&output.stdout);
    assert!(!staged.contains("staged"), "{staged}");
    fs::remove_dir_all(root).expect("remove scratch directory");
}
