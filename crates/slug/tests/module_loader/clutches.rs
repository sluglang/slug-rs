//! Clutches and host functions: repositories and manifests, the plugins they activate, and foreign registrations.

use super::*;

#[test]
fn foreign_batch_registration_does_not_partially_install_descriptors() {
    let loader = ModuleLoader::new(".", None);
    let mut vm = Vm::with_module_loader(loader);
    let module = NativeModule::new("atomic", ()).expect("native module is valid");
    let first = module
        .function("call", NativeArity::Exact(0), returns_nil)
        .expect("first native function is valid");
    let duplicate = module
        .function("call", NativeArity::Exact(1), returns_nil)
        .expect("second native function is valid");

    assert!(
        vm.define_foreign_batch(vec![first.clone(), duplicate])
            .is_err()
    );
    vm.define_foreign(first)
        .expect("failed batch must not register its first descriptor");
}

#[test]
fn imports_source_modules_from_an_explicit_clutch_repository() {
    let root = root("clutch-source");
    fs::create_dir_all(&root).expect("create source root");
    let clutch = write_source_clutch(
        &root,
        &[(
            "example.library",
            "library.slug",
            "export val answer = 42\n",
        )],
    );
    let repository = ClutchRepository::new(vec![("example.library".into(), clutch)])
        .expect("create clutch repository");
    let loader = ModuleLoader::with_clutch_repository(&root, None, repository);
    let main_path = root.join("main.slug");
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val library = import(\"example.library\")\nexport val answer = library.answer\n",
        )
        .expect("compile clutch importer");
    let mut vm = Vm::with_module_loader(loader.clone());

    vm.run_named(&program, "main").expect("run clutch importer");

    assert_eq!(loader.cached_module_count(), 1);
    assert_eq!(loader.initialized_module_count(), 1);
    assert_eq!(vm.exported_values(&program).to_string(), "{\"answer\": 42}");
    fs::remove_dir_all(root).expect("remove clutch source root");
}

#[test]
fn repository_manifest_selects_importable_clutches() {
    let root = root("clutch-repository-manifest");
    let repository_root = root.join("clutch");
    fs::create_dir_all(&repository_root).expect("create clutch repository root");
    let clutch = write_source_clutch(
        &repository_root,
        &[(
            "example.indexed",
            "indexed.slug",
            "export val answer = 42\n",
        )],
    );
    let hidden = repository_root.join("hidden.clutch");
    fs::create_dir_all(hidden.join("modules")).expect("create hidden clutch directory");
    fs::write(
        hidden.join("clutch.toml"),
        "[modules]\n\"example.hidden\" = { source = \"modules/hidden.slug\" }\n",
    )
    .expect("write hidden clutch manifest");
    fs::write(
        hidden.join("modules/hidden.slug"),
        "export val answer = 7\n",
    )
    .expect("write hidden clutch source");
    fs::write(
        repository_root.join("manifest.toml"),
        "[modules]\n\"example.indexed\" = \"example.clutch\"\n",
    )
    .expect("write repository manifest");

    let repository =
        ClutchRepository::from_manifest(&repository_root).expect("load repository manifest");
    let loader = ModuleLoader::with_clutch_repository(&root, None, repository);
    let main_path = root.join("main.slug");
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val indexed = import(\"example.indexed\")\nexport val answer = indexed.answer\n",
        )
        .expect("compile indexed clutch importer");
    let mut vm = Vm::with_module_loader(loader.clone());
    vm.run_named(&program, "main")
        .expect("run indexed clutch importer");
    assert_eq!(vm.exported_values(&program).to_string(), "{\"answer\": 42}");
    assert!(matches!(
        loader.load(None, "example.hidden"),
        Err(ModuleLoadError::NotFound { .. })
    ));
    drop(vm);
    fs::remove_dir_all(root).expect("remove clutch repository root");
    drop(clutch);
}

#[test]
fn repository_manifest_rejects_escaping_and_mismatched_clutch_entries() {
    let root = root("clutch-repository-manifest-invalid");
    fs::create_dir_all(root.join("clutch")).expect("create clutch repository root");
    fs::write(
        root.join("clutch/manifest.toml"),
        "[modules]\n\"example.invalid\" = \"../outside.clutch\"\n",
    )
    .expect("write escaping repository manifest");
    assert!(matches!(
        ClutchRepository::from_manifest(root.join("clutch")),
        Err(ClutchRepositoryError::Manifest { .. })
    ));

    let clutch = write_source_clutch(
        &root.join("clutch"),
        &[("example.actual", "actual.slug", "export val answer = 42\n")],
    );
    fs::write(
        root.join("clutch/manifest.toml"),
        "[modules]\n\"example.expected\" = \"example.clutch\"\n",
    )
    .expect("write mismatched repository manifest");
    assert!(matches!(
        ClutchRepository::from_manifest(root.join("clutch")),
        Err(ClutchRepositoryError::Manifest { .. })
    ));
    drop(clutch);
    fs::remove_dir_all(root).expect("remove invalid clutch repository root");
}

#[test]
fn existing_source_providers_take_precedence_over_clutches() {
    let root = root("clutch-precedence");
    fs::create_dir_all(root.join("example")).expect("create source module directory");
    fs::write(
        root.join("example/library.slug"),
        "export val source = \"local\"\n",
    )
    .expect("write local source module");
    let clutch = write_source_clutch(
        &root,
        &[(
            "example.library",
            "library.slug",
            "export val source = \"clutch\"\n",
        )],
    );
    let repository = ClutchRepository::new(vec![("example.library".into(), clutch)])
        .expect("create clutch repository");
    let loader = ModuleLoader::with_clutch_repository(&root, None, repository);

    assert_eq!(
        loader
            .load(None, "example.library")
            .expect("local module takes precedence")
            .text,
        "export val source = \"local\"\n"
    );
    fs::remove_dir_all(root).expect("remove clutch precedence root");
}

#[test]
fn clutch_resolution_rejects_invalid_manifests_without_caching_modules() {
    let root = root("clutch-invalid");
    fs::create_dir_all(&root).expect("create clutch test root");

    let loader = ModuleLoader::with_clutch_repository(
        &root,
        None,
        ClutchRepository::new(vec![(
            "example.missing".into(),
            root.join("missing.clutch"),
        )])
        .expect("create missing repository"),
    );
    assert!(matches!(
        loader.load(None, "example.missing"),
        Err(ModuleLoadError::Clutch { .. })
    ));
    assert_eq!(loader.cached_module_count(), 0);

    let malformed = root.join("malformed.clutch");
    fs::create_dir_all(&malformed).expect("create malformed clutch root");
    fs::write(malformed.join("clutch.toml"), "format = [\n").expect("write malformed manifest");
    let loader = ModuleLoader::with_clutch_repository(
        &root,
        None,
        ClutchRepository::new(vec![("example.malformed".into(), malformed)])
            .expect("create malformed repository"),
    );
    assert!(matches!(
        loader.load(None, "example.malformed"),
        Err(ModuleLoadError::Clutch { .. })
    ));
    assert_eq!(loader.cached_module_count(), 0);

    let escaping = write_source_clutch(
        &root,
        &[("example.escaping", "escape.slug", "export val value = 1\n")],
    );
    fs::write(
        escaping.join("clutch.toml"),
        "[modules]\n\
         \"example.escaping\" = { source = \"../escape.slug\" }\n",
    )
    .expect("write escaping manifest");
    let loader = ModuleLoader::with_clutch_repository(
        &root,
        None,
        ClutchRepository::new(vec![("example.escaping".into(), escaping)])
            .expect("create escaping repository"),
    );
    assert!(matches!(
        loader.load(None, "example.escaping"),
        Err(ModuleLoadError::Clutch { .. })
    ));

    let incompatible = write_source_clutch(
        &root,
        &[(
            "example.incompatible",
            "incompatible.slug",
            "export val value = 1\n",
        )],
    );
    fs::write(
        incompatible.join("clutch.toml"),
        "[modules]\n\
         \"example.incompatible\" = { source = \"modules/incompatible.slug\" }\n\
         unsupported = true\n",
    )
    .expect("write unsupported manifest field");
    let loader = ModuleLoader::with_clutch_repository(
        &root,
        None,
        ClutchRepository::new(vec![("example.incompatible".into(), incompatible)])
            .expect("create incompatible repository"),
    );
    assert!(matches!(
        loader.load(None, "example.incompatible"),
        Err(ModuleLoadError::Clutch { .. })
    ));

    fs::remove_dir_all(root).expect("remove invalid clutch root");
}

#[test]
fn clutch_repository_rejects_duplicate_module_providers() {
    let error = ClutchRepository::new(vec![
        (
            "example.library".into(),
            std::path::PathBuf::from("first.clutch"),
        ),
        (
            "example.library".into(),
            std::path::PathBuf::from("second.clutch"),
        ),
    ])
    .expect_err("duplicate providers must be rejected");
    assert_eq!(
        error,
        ClutchRepositoryError::DuplicateProvider {
            name: "example.library".into()
        }
    );
}

#[test]
fn clutch_plugins_bind_only_their_declared_module_foreign_functions() {
    ANSWER_PLUGIN_CLEANUPS.store(0, Ordering::SeqCst);
    let root = root("clutch-plugin-success");
    fs::create_dir_all(&root).expect("create plugin test root");
    let clutch = write_plugin_clutch(
        &root,
        "example.plugin",
        "export foreign answer = fn():num\n",
        "test.answer",
    );
    {
        let mut repository =
            ClutchRepository::new(vec![("example.plugin".into(), clutch)]).expect("repository");
        repository
            .define_plugin("test.answer", answer_plugin)
            .expect("configure plugin");
        let loader = ModuleLoader::with_clutch_repository(&root, None, repository);
        let program = loader
            .compile_source(
                &root.join("main.slug").to_string_lossy(),
                "val plugin = import(\"example.plugin\")\nexport val answer = plugin.answer()\n",
            )
            .expect("compile plugin consumer");
        let mut vm = Vm::with_module_loader(loader);

        vm.run_named(&program, "main").expect("run plugin consumer");

        assert_eq!(vm.exported_values(&program).to_string(), "{\"answer\": 7}");
        assert_eq!(ANSWER_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 0);
    }
    assert_eq!(ANSWER_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).expect("remove plugin test root");
}

#[test]
fn clutch_modules_activate_each_declared_host_plugin_once() {
    ALPHA_PLUGIN_CLEANUPS.store(0, Ordering::SeqCst);
    BETA_PLUGIN_CLEANUPS.store(0, Ordering::SeqCst);
    let root = root("clutch-multiple-host-plugins");
    fs::create_dir_all(&root).expect("create multi-plugin test root");
    let clutch = write_multi_plugin_clutch(&root, "test.alpha", "test.beta");
    {
        let mut repository = ClutchRepository::new(vec![
            ("example.alpha".into(), clutch.clone()),
            ("example.beta".into(), clutch),
        ])
        .expect("create repository");
        repository
            .define_plugin("test.alpha", alpha_plugin)
            .expect("configure alpha plugin");
        repository
            .define_plugin("test.beta", beta_plugin)
            .expect("configure beta plugin");
        let loader = ModuleLoader::with_clutch_repository(&root, None, repository);
        let program = loader
            .compile_source(
                &root.join("main.slug").to_string_lossy(),
                "val alpha = import(\"example.alpha\")\n\
                 val beta = import(\"example.beta\")\n\
                 export val result = alpha.value() + beta.value()\n",
            )
            .expect("compile multi-plugin consumer");
        let mut vm = Vm::with_module_loader(loader);

        vm.run_named(&program, "main")
            .expect("run multi-plugin consumer");

        assert_eq!(vm.exported_values(&program).to_string(), "{\"result\": 14}");
        assert_eq!(ALPHA_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 0);
        assert_eq!(BETA_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 0);
    }
    assert_eq!(ALPHA_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 1);
    assert_eq!(BETA_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).expect("remove multi-plugin test root");
}

#[test]
fn clutch_modules_share_one_host_plugin_activation_and_registration_scope() {
    SHARED_PLUGIN_CLEANUPS.store(0, Ordering::SeqCst);
    let root = root("clutch-shared-host-plugin");
    fs::create_dir_all(&root).expect("create shared-plugin test root");
    let clutch = write_multi_plugin_clutch(&root, "test.shared", "test.shared");
    {
        let mut repository = ClutchRepository::new(vec![
            ("example.alpha".into(), clutch.clone()),
            ("example.beta".into(), clutch),
        ])
        .expect("create repository");
        repository
            .define_plugin("test.shared", shared_plugin)
            .expect("configure shared plugin");
        let loader = ModuleLoader::with_clutch_repository(&root, None, repository);
        let program = loader
            .compile_source(
                &root.join("main.slug").to_string_lossy(),
                "val alpha = import(\"example.alpha\")\n\
                 val beta = import(\"example.beta\")\n\
                 export val result = alpha.value() + beta.value()\n",
            )
            .expect("compile shared-plugin consumer");
        let mut vm = Vm::with_module_loader(loader);

        vm.run_named(&program, "main")
            .expect("run shared-plugin consumer");

        assert_eq!(vm.exported_values(&program).to_string(), "{\"result\": 14}");
        assert_eq!(SHARED_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 0);
    }
    assert_eq!(SHARED_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).expect("remove shared-plugin test root");
}

#[test]
fn clutch_plugins_reject_unavailable_or_unrelated_registrations() {
    INVALID_PLUGIN_CLEANUPS.store(0, Ordering::SeqCst);
    let root = root("clutch-plugin-invalid");
    fs::create_dir_all(&root).expect("create plugin invalid root");
    let clutch = write_plugin_clutch(
        &root,
        "example.plugin",
        "export foreign answer = fn():num\n",
        "test.plugin",
    );
    let unavailable = ModuleLoader::with_clutch_repository(
        &root,
        None,
        ClutchRepository::new(vec![("example.plugin".into(), clutch.clone())]).expect("repository"),
    );
    assert!(matches!(
        unavailable.initialize(None, "example.plugin"),
        Err(ModuleLoadError::Clutch { .. })
    ));

    let mut repository =
        ClutchRepository::new(vec![("example.plugin".into(), clutch.clone())]).expect("repository");
    repository
        .define_plugin("test.plugin", failing_plugin)
        .expect("configure failing plugin");
    let failing = ModuleLoader::with_clutch_repository(&root, None, repository);
    assert!(matches!(
        failing.initialize(None, "example.plugin"),
        Err(ModuleLoadError::Clutch { .. })
    ));
    assert_eq!(INVALID_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 1);

    let mut repository =
        ClutchRepository::new(vec![("example.plugin".into(), clutch.clone())]).expect("repository");
    repository
        .define_plugin("test.plugin", missing_plugin)
        .expect("configure missing plugin");
    let missing = ModuleLoader::with_clutch_repository(&root, None, repository);
    assert!(matches!(
        missing.initialize(None, "example.plugin"),
        Err(ModuleLoadError::Initialization { .. })
    ));
    assert_eq!(INVALID_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 2);

    let mut repository =
        ClutchRepository::new(vec![("example.plugin".into(), clutch)]).expect("repository");
    repository
        .define_plugin("test.plugin", wrong_module_plugin)
        .expect("configure plugin");
    let loader = ModuleLoader::with_clutch_repository(&root, None, repository);
    assert!(matches!(
        loader.initialize(None, "example.plugin"),
        Err(ModuleLoadError::Clutch { .. })
    ));
    assert_eq!(loader.initialized_module_count(), 0);
    fs::remove_dir_all(root).expect("remove plugin invalid root");
}

#[test]
fn clutch_plugin_failures_cleanup_and_do_not_leak_foreign_registrations() {
    RETRY_PLUGIN_CLEANUPS.store(0, Ordering::SeqCst);
    RETRY_PLUGIN_CALLS.store(0, Ordering::SeqCst);
    let root = root("clutch-plugin-cleanup");
    fs::create_dir_all(&root).expect("create plugin cleanup root");
    let clutch = write_plugin_clutch(
        &root,
        "example.plugin",
        "export foreign answer = fn():num\n",
        "test.retry",
    );
    let mut repository =
        ClutchRepository::new(vec![("example.plugin".into(), clutch)]).expect("repository");
    repository
        .define_plugin("test.retry", retry_plugin)
        .expect("configure retry plugin");
    let loader = ModuleLoader::with_clutch_repository(&root, None, repository);

    assert!(matches!(
        loader.initialize(None, "example.plugin"),
        Err(ModuleLoadError::Initialization { .. })
    ));
    assert_eq!(loader.initialized_module_count(), 0);
    assert_eq!(RETRY_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 1);
    loader
        .initialize(None, "example.plugin")
        .expect("clean retry after arity validation failure");
    assert_eq!(RETRY_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 1);
    drop(loader);
    assert_eq!(RETRY_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 2);
    fs::remove_dir_all(root).expect("remove plugin cleanup root");
}

#[test]
fn clutch_plugins_validate_declared_resource_type_ownership() {
    RESOURCE_PLUGIN_CLEANUPS.store(0, Ordering::SeqCst);
    let root = root("clutch-plugin-resource");
    fs::create_dir_all(&root).expect("create plugin resource root");
    let clutch = write_plugin_clutch(
        &root,
        "example.resource",
        "export resource File\nexport foreign open = fn():File\n",
        "test.resource",
    );
    {
        let mut repository =
            ClutchRepository::new(vec![("example.resource".into(), clutch)]).expect("repository");
        repository
            .define_plugin("test.resource", resource_plugin)
            .expect("configure resource plugin");
        let loader = ModuleLoader::with_clutch_repository(&root, None, repository);
        loader
            .initialize(None, "example.resource")
            .expect("resource registration matches declaration");
    }
    assert_eq!(RESOURCE_PLUGIN_CLEANUPS.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(root).expect("remove plugin resource root");
}

#[test]
fn filesystem_clutch_provides_nominal_files_and_cleans_up_after_error_unwinding() {
    let root = root("clutch-filesystem");
    fs::create_dir_all(&root).expect("create filesystem clutch root");
    let repository = ClutchRepository::from_manifest(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root")
            .join("clutch"),
    )
    .expect("load filesystem clutch repository manifest");
    let loader = ModuleLoader::with_clutch_repository(&root, None, repository);
    let file = root.join("written.txt");
    let path = file.to_string_lossy();
    let program = loader
        .compile_source(
            &root.join("main.slug").to_string_lossy(),
            &format!(
                "val fs = import(\"slug.io.fs\")\n\
                 val output:fs.File = fs.openWrite(\"{path}\")\n\
                 defer fs.close(output)\n\
                 val written:num = fs.write(output, \"hello\")\n\
                 val input:fs.File = fs.openRead(\"{path}\")\n\
                 defer fs.close(input)\n\
                 export val line:str|nil = fs.readLine(input)\n\
                 export val count:num = written\n"
            ),
        )
        .expect("compile filesystem clutch consumer");
    let mut vm = Vm::with_module_loader(loader.clone());
    // The module waits for its I/O thread on channels. The builtin is the
    // loader's, so the later VMs here have it too.
    define_channel_builtin(&mut vm);

    vm.run_named(&program, "main")
        .expect("run filesystem clutch consumer");

    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"line\": \"hello\", \"count\": 5}"
    );
    drop(vm);

    let failing = loader
        .compile_source(
            &root.join("failing.slug").to_string_lossy(),
            &format!(
                "val fs = import(\"slug.io.fs\")\n\
                 val output:fs.File = fs.openAppend(\"{path}\")\n\
                 defer fs.close(output)\n\
                 fs.write(output, \"!\")\n\
                 throw \"expected\"\n"
            ),
        )
        .expect("compile error-unwinding filesystem consumer");
    let mut vm = Vm::with_module_loader(loader.clone());
    assert!(vm.run_named(&failing, "main").is_err());
    drop(vm);

    let shutdown_program = loader
        .compile_source(
            &root.join("shutdown.slug").to_string_lossy(),
            &format!(
                "val fs = import(\"slug.io.fs\")\n\
                 export val output:fs.File = fs.openAppend(\"{path}\")\n"
            ),
        )
        .expect("compile shutdown filesystem consumer");
    let mut vm = Vm::with_module_loader(loader);
    vm.run_named(&shutdown_program, "main")
        .expect("open file before shutdown");
    vm.shutdown();
    let error = vm
        .run_named(&shutdown_program, "main")
        .expect_err("shutdown VM rejects new execution");
    assert_eq!(error.kind, RuntimeErrorKind::InvalidCall);
    assert!(error.message.contains("has shut down"));

    assert_eq!(
        fs::read_to_string(&file).expect("read closed file"),
        "hello!"
    );
    fs::remove_dir_all(root).expect("remove filesystem clutch root");
}

#[test]
fn rejects_foreign_bindings_that_cannot_accept_the_declared_arity() {
    let root = root("foreign-arity");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("arity.slug"),
        "export foreign call = fn(capacity:num = 0, foo):nil\n",
    )
    .expect("write foreign module");
    let loader = ModuleLoader::new(&root, None);
    let module = NativeModule::new("arity", ()).expect("native module is valid");
    let mut vm = Vm::with_module_loader(loader.clone());
    vm.define_foreign(
        module
            .function(
                "call",
                NativeArity::Range {
                    minimum: 0,
                    maximum: 1,
                },
                returns_nil,
            )
            .expect("native function is valid"),
    )
    .expect("foreign binding is unique");

    let error = loader
        .initialize(None, "arity")
        .expect_err("incompatible foreign arity must fail");
    assert!(
        error
            .to_string()
            .contains("foreign function `arity.call` does not accept its declared arity")
    );
    fs::remove_dir_all(root).expect("remove module directory");
}

/// Writes `example.clutch` under `root` with two modules, `top` manifest
/// text before its `[modules]` table and `tables` after it, and returns the
/// clutch.
fn write_identity_clutch(root: &std::path::Path, top: &str, tables: &str) -> std::path::PathBuf {
    let clutch = root.join("example.clutch");
    fs::create_dir_all(clutch.join("modules")).expect("create clutch module directory");
    for module in ["play", "seed"] {
        fs::write(
            clutch.join(format!("modules/{module}.slug")),
            "val main = fn() { 0 }\n",
        )
        .expect("write clutch module");
    }
    fs::write(
        clutch.join("clutch.toml"),
        format!(
            "{top}\n[modules]\n\
             \"example.play\" = {{ source = \"modules/play.slug\" }}\n\
             \"example.seed\" = {{ source = \"modules/seed.slug\" }}\n\
             {tables}\n"
        ),
    )
    .expect("write clutch manifest");
    clutch
}

#[test]
fn clutch_manifest_declares_identity_and_programs() {
    use slug_desktop_loader::{ClutchVersion, read_clutch_info};

    let root = root("clutch-identity");
    let clutch = write_identity_clutch(
        &root,
        "name = \"example\"\nversion = \"1.20.3\"\nrequires-slug = \"0.1\"\ndefault-program = \"seed\"",
        "[programs]\nplay = \"example.play\"\nseed = \"example.seed\"",
    );
    let info = read_clutch_info(&clutch).expect("read clutch info");
    assert_eq!(info.name, "example");
    assert_eq!(
        info.version,
        Some(ClutchVersion {
            major: 1,
            minor: 20,
            patch: 3
        })
    );
    assert_eq!(
        info.requires_slug
            .map(|version| version.to_string())
            .as_deref(),
        Some("0.1.0")
    );
    assert_eq!(info.programs.len(), 2);
    assert_eq!(info.programs["play"], "example.play");
    assert_eq!(info.default_program.as_deref(), Some("seed"));

    // One program is the default; several without `default-program` have none.
    write_identity_clutch(&root, "", "[programs]\nplay = \"example.play\"");
    let info = read_clutch_info(&clutch).expect("read single-program clutch");
    assert_eq!(info.name, "example");
    assert_eq!(info.version, None);
    assert_eq!(info.default_program.as_deref(), Some("play"));
    write_identity_clutch(
        &root,
        "",
        "[programs]\nplay = \"example.play\"\nseed = \"example.seed\"",
    );
    assert_eq!(
        read_clutch_info(&clutch)
            .expect("read clutch")
            .default_program,
        None
    );
    fs::remove_dir_all(root).expect("remove identity clutch root");
}

#[test]
fn clutch_manifest_rejects_invalid_identity_and_programs() {
    use slug_desktop_loader::read_clutch_info;

    let root = root("clutch-identity-invalid");
    let cases = [
        (
            "name = \"other\"",
            "",
            "the clutch directory is `example.clutch`",
        ),
        ("name = \"not valid\"", "", "not a valid clutch name"),
        ("name = \"-example\"", "", "not a valid clutch name"),
        ("name = 3", "", "`name` must be a string"),
        ("version = \"1.0\"", "", "must be MAJOR.MINOR.PATCH"),
        ("version = \"01.0.0\"", "", "must be MAJOR.MINOR.PATCH"),
        ("version = \"1.0.0-beta\"", "", "must be MAJOR.MINOR.PATCH"),
        (
            "requires-slug = \"1\"",
            "",
            "must be MAJOR.MINOR or MAJOR.MINOR.PATCH",
        ),
        (
            "requires-slug = \"999.0\"",
            "",
            "requires Slug 999.0.0 or later; this is Slug",
        ),
        (
            "",
            "[programs]\nplay = \"example.missing\"",
            "which `modules` does not list",
        ),
        (
            "",
            "[programs]\n1play = \"example.play\"",
            "must start with a letter",
        ),
        (
            "",
            "[programs]\nplay = 3",
            "program `play` must name a module",
        ),
        (
            "default-program = \"play\"",
            "",
            "which `programs` does not list",
        ),
        ("description = \"x\"", "", "unknown key `description`"),
    ];
    for (top, tables, expected) in cases {
        let clutch = write_identity_clutch(&root, top, tables);
        let error = read_clutch_info(&clutch).expect_err(top);
        assert!(error.contains(expected), "{top} {tables}: {error}");
    }
    fs::remove_dir_all(root).expect("remove invalid identity clutch root");
}

#[test]
fn repository_checks_clutch_identity_when_indexing() {
    let root = root("clutch-identity-repository");
    let repository = root.join("clutch");
    fs::create_dir_all(&repository).expect("create clutch repository root");
    fs::write(
        repository.join("manifest.toml"),
        "[modules]\n\"example.play\" = \"example.clutch\"\n",
    )
    .expect("write repository manifest");
    for (top, expected) in [
        (
            "name = \"other\"",
            "the clutch directory is `example.clutch`",
        ),
        (
            "requires-slug = \"999.0\"",
            "requires Slug 999.0.0 or later",
        ),
    ] {
        write_identity_clutch(&repository, top, "");
        let error = ClutchRepository::from_manifest(&repository).expect_err(top);
        assert!(
            matches!(&error, ClutchRepositoryError::Manifest { message, .. } if message.contains(expected)),
            "{top}: {error}"
        );
    }
    write_identity_clutch(&repository, "name = \"example\"\nversion = \"0.1.0\"", "");
    ClutchRepository::from_manifest(&repository).expect("index a clutch with a matching name");
    fs::remove_dir_all(root).expect("remove identity repository root");
}

#[test]
fn standard_clutches_carry_the_workspace_version() {
    use slug_desktop_loader::{ClutchVersion, read_clutch_info};

    let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clutch");
    let mut checked = 0;
    // The firmware's clutch lives beside the firmware, outside the repository.
    let embedded = repository.join("../firmware/slug-embedded.clutch");
    let entries = fs::read_dir(&repository).expect("read the clutch repository");
    for path in entries
        .map(|entry| entry.expect("read a repository entry").path())
        .chain([embedded])
    {
        if path.extension().and_then(|extension| extension.to_str()) != Some("clutch") {
            continue;
        }
        let info = read_clutch_info(&path).expect("read a standard clutch");
        assert_eq!(
            info.version,
            Some(ClutchVersion::slug()),
            "{} should have the workspace version",
            path.display()
        );
        checked += 1;
    }
    assert!(checked > 0, "no clutches found in {}", repository.display());
}

#[test]
fn programs_import_modules_from_clutch_archives() {
    let root = root("clutch-archive-import");
    let repository = root.join("clutch");
    fs::create_dir_all(&repository).expect("create clutch repository root");
    let write = |library: &str| {
        let files = [
            (
                "clutch.toml",
                "name = \"example\"\nversion = \"0.1.0\"\n\n[modules]\n\
                 \"example.library\" = { source = \"modules/library.slug\" }\n",
            ),
            ("modules/library.slug", library),
        ]
        .into_iter()
        .map(|(name, contents)| (name.to_owned(), contents.as_bytes().to_vec()))
        .collect();
        fs::write(
            repository.join("example-0.1.0.clutch"),
            slug_desktop_loader::clutch::write_archive(b"", &files),
        )
        .expect("write clutch archive");
    };
    fs::write(
        repository.join("manifest.toml"),
        "[modules]\n\"example.library\" = \"example-0.1.0.clutch\"\n",
    )
    .expect("write repository manifest");
    let compile = || {
        let loader = ModuleLoader::with_clutch_repository(
            &root,
            None,
            ClutchRepository::from_manifest(&repository).expect("index the archive"),
        );
        let program = loader.compile_source(
            &root.join("main.slug").to_string_lossy(),
            "val library = import(\"example.library\")\nexport val answer = library.answer\n",
        );
        (loader, program)
    };

    write("export val answer = 40 + 2\n");
    let (loader, program) = compile();
    let program = program.expect("compile archive importer");
    let mut vm = Vm::with_module_loader(loader);
    vm.run_named(&program, "main")
        .expect("run archive importer");
    assert_eq!(vm.exported_values(&program).to_string(), "{\"answer\": 42}");

    // A compile error names the module's place in the archive.
    write("export val answer:num = \"forty-two\"\n");
    let (loader, program) = compile();
    let program = program.expect("compile archive importer");
    let mut vm = Vm::with_module_loader(loader);
    let message = vm
        .run_named(&program, "main")
        .expect_err("archive module does not compile")
        .to_string();
    assert!(
        message.contains("example-0.1.0.clutch!/modules/library.slug"),
        "{message}"
    );
    fs::remove_dir_all(root).expect("remove clutch archive root");
}
