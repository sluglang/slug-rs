//! Types that come from other modules: imported schemas and aliases, and modules that do not compile or load.

use super::*;

/// Runs `main` beside `modules` in a fresh directory, and gives its stderr.
fn importer_stderr(name: &str, modules: &[(&str, &str)], main: &str) -> String {
    let directory = std::env::temp_dir().join(format!(
        "slug-cli-unavailable-{name}-{}",
        std::process::id()
    ));
    fs::create_dir_all(&directory).expect("make module directory");
    for (module, source) in modules {
        fs::write(directory.join(format!("{module}.slug")), source).expect("write module");
    }
    fs::write(directory.join("main.slug"), main).expect("write importer");
    let output = slug()
        .arg("main.slug")
        .current_dir(&directory)
        .env_remove("SLUG_HOME")
        .output()
        .expect("run importer");
    fs::remove_dir_all(&directory).expect("remove module directory");
    assert!(!output.status.success());
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// That `stderr` leads with the broken module's own error, at its line.
fn assert_reports_the_modules_error(stderr: &str, file: &str) {
    let first = stderr.lines().next().unwrap_or_default();
    assert!(
        first.starts_with("slug: semantic error: expected num, got str"),
        "{stderr}"
    );
    assert!(stderr.contains(&format!("{file}:2:")), "{stderr}");
    assert!(stderr.contains("export val f = fn():num"), "{stderr}");
    assert!(!stderr.contains("cannot be resolved"), "{stderr}");
}

#[test]
fn an_alias_names_an_imported_type_and_a_checked_var_stays_proven() {
    // An alias may name an imported module's type; a `var` assigned an
    // unproven value is checked there, and of its type after.
    let path = fixture_path("alias-import");
    fs::write(
        &path,
        "val test = import(\"slug.test\")\n\
         type Outcome = {failure: test.Failure|nil, n: num}\n\
         var current:Outcome = {failure: nil, n: 0}\n\
         val dyn = fn(x:any|nil):any|nil { x }\n\
         val bump = fn() {\n\
           current = dyn({failure: nil, n: current.n + 1}) as Outcome\n\
           current = current + {n: current.n + 1}\n\
         }\n\
         bump()\n\
         println(current.n)\n",
    )
    .expect("write alias import");
    let output = slug().arg(&path).output().expect("run alias import");
    fs::remove_file(&path).expect("remove alias import");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "2\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_type_from_a_module_that_does_not_compile_gives_its_error() {
    // A type named through an import that does not compile reports what is
    // wrong in that module, where it is.
    let directory =
        std::env::temp_dir().join(format!("slug-cli-unavailable-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("make module directory");
    fs::write(
        directory.join("broken.slug"),
        "export type T = {a: num}\nexport val f = fn():num { \"x\" }\n",
    )
    .expect("write broken module");
    fs::write(
        directory.join("main.slug"),
        "val broken = import(\"broken\")\ntype U = {t: broken.T}\nprintln(1)\n",
    )
    .expect("write importer");
    let output = slug()
        .arg("main.slug")
        .current_dir(&directory)
        .output()
        .expect("run importer");
    fs::remove_dir_all(&directory).expect("remove module directory");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_reports_the_modules_error(&stderr, "broken.slug");
}

#[test]
fn a_type_in_a_function_from_a_module_that_does_not_compile_gives_its_error() {
    // Named in a function body, after the import's declaration is checked,
    // the type still gives the module's error, not that the import is no
    // module.
    let stderr = importer_stderr(
        "body",
        &[(
            "broken",
            "export type T = {a: num}\nexport val f = fn():num { \"x\" }\n",
        )],
        "val broken = import(\"broken\")\nval g = fn(x) { match x { t: broken.T => 1\n _ => 2 } }\nprintln(g(1))\n",
    );
    assert_reports_the_modules_error(&stderr, "broken.slug");
    assert!(!stderr.contains("is not a module binding"), "{stderr}");
}

#[test]
fn a_broken_module_is_reported_through_the_modules_between() {
    // `main` imports `user`, which names a type of `broken`.
    let stderr = importer_stderr(
        "between",
        &[
            (
                "broken",
                "export type T = {a: num}\nexport val f = fn():num { \"x\" }\n",
            ),
            (
                "user",
                "val broken = import(\"broken\")\nexport val g = fn(t: broken.T) { t.a }\n",
            ),
        ],
        "val user = import(\"user\")\n",
    );
    let cause = stderr
        .split_once("caused by:")
        .map_or("", |(_, cause)| cause.trim_start());
    assert!(
        cause.starts_with("semantic error: expected num, got str"),
        "{stderr}"
    );
    assert!(cause.contains("broken.slug:2:"), "{stderr}");
    assert!(!stderr.contains("cannot be resolved"), "{stderr}");
}

#[test]
fn a_type_from_a_module_that_cannot_be_loaded_says_why() {
    // A module that cannot be loaded, as a clutch missing its native library
    // for this platform, reports its load error through the type named.
    let stderr = importer_stderr(
        "missing",
        &[],
        "val gone = import(\"gone\")\nval g = fn(x) { match x { t: gone.T => 1\n _ => 2 } }\nprintln(g(1))\n",
    );
    assert!(
        stderr.contains("`gone.T` cannot be resolved: module `gone`, imported as `gone`, has no types here, because it cannot be loaded: module `gone` was not found"),
        "{stderr}"
    );
}

#[test]
fn a_struct_type_names_a_schema_an_imported_module_exports() {
    let directory =
        std::env::temp_dir().join(format!("slug-cli-qualified-schema-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("make module directory");
    fs::write(
        directory.join("data.slug"),
        "export enum MonKind { Mon { name:str, level:num } }\n",
    )
    .expect("write schema module");
    fs::write(
        directory.join("main.slug"),
        "val data = import(\"data\")\n\
         enum OtherKind { Other { name:str, level:num } }\n\
         val f = fn(x:data.MonKind.Mon):num { x.level }\n\
         val dyn = fn(x:any|nil):any|nil { x }\n\
         println(f(data.MonKind.Mon { name: \"orc\", level: 2 }))\n\
         println(f(dyn(OtherKind.Other { name: \"elf\", level: 1 }) as data.MonKind.Mon))\n",
    )
    .expect("write importer");
    let output = slug()
        .arg("main.slug")
        .current_dir(&directory)
        .output()
        .expect("run importer");
    fs::remove_dir_all(&directory).expect("remove module directory");
    // Its own schema's struct passes; another schema's, of the same fields,
    // fails the check.
    assert_eq!(String::from_utf8_lossy(&output.stdout), "2\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("expected data.MonKind.Mon, got struct"),
        "{stderr}"
    );
}

#[test]
fn reading_an_export_a_module_lacks_is_an_error() {
    // `slug.std` does not export `keys`, a builtin: reading it from the
    // module is an error when the program compiles, not `nil` when it runs.
    let path = fixture_path("missing-export");
    fs::write(
        &path,
        "val std = import(\"slug.std\")\nprintln(std.keys == nil)\n",
    )
    .expect("write missing export source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run missing export source");
    fs::remove_file(&path).expect("remove missing export source");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("module `std` has no export `keys`"),
        "{stderr}"
    );
}
