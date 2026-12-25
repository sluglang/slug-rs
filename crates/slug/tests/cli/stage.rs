//! `slug stage`: building a clutch directory's native library, outside any
//! checkout.

use super::clutch_programs::scratch;
use super::*;

use std::path::Path;

const HEADER: &str = "#include <stdint.h>\nint64_t demo_answer(void);\n";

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
        &[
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
        ],
    );
    succeed(&root, &["stage", "demo.clutch"]);
    assert_eq!(succeed(&root, &["demo.clutch"]), "42\n");
    let archive = succeed(&root, &["pack", "demo.clutch", "work"]);
    assert_eq!(succeed(&root, &[archive.trim()]), "42\n");
    fs::remove_dir_all(root).expect("remove scratch directory");
}

#[test]
fn stage_takes_only_clutch_directories() {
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
