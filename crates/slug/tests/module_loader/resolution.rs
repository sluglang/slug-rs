//! Resolving and loading modules: roots, resolvers, the module graph, caching, and failures.

use super::*;

#[test]
fn resolves_importer_relative_source_and_library_roots() {
    let root = root("resolution");
    let source = root.join("source");
    let library = root.join("library");
    fs::create_dir_all(source.join("local")).expect("create source module directory");
    fs::create_dir_all(library.join("slug")).expect("create library module directory");
    fs::write(source.join("local/math.slug"), "export val value = 1\n")
        .expect("write local module");
    fs::write(library.join("slug/std.slug"), "val value = 2\n").expect("write library module");

    let loader = ModuleLoader::new(&source, Some(library.clone()));
    assert_eq!(
        loader
            .resolve(ModuleRequest::new(None, "local.math"))
            .expect("load source module")
            .text,
        "export val value = 1\n"
    );
    assert_eq!(loader.initialized_module_count(), 0);
    loader
        .initialize(None, "local.math")
        .expect("reuse initialized module");
    assert_eq!(loader.initialized_module_count(), 1);
    assert_eq!(
        loader
            .load(None, "slug.std")
            .expect("load library module")
            .text,
        "val value = 2\n"
    );
    assert!(matches!(
        loader.load(None, "../escape"),
        Err(ModuleLoadError::InvalidName(_))
    ));
    let program = loader
        .compile(None, "local.math")
        .expect("compile source module");
    assert_eq!(program.chunk_count(), 1);
    assert_eq!(loader.cached_module_count(), 1);
    assert_eq!(
        loader
            .initialize(None, "local.math")
            .expect("initialize module")
            .exports
            .to_string(),
        "{\"value\": 1}"
    );
    loader
        .compile(None, "local.math")
        .expect("reuse cached module");
    assert_eq!(loader.cached_module_count(), 1);
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn source_imports_use_the_configured_library_fallback() {
    let root = root("library-fallback");
    let source = root.join("source");
    let library = root.join("library");
    fs::create_dir_all(&source).expect("create source directory");
    fs::create_dir_all(library.join("slug")).expect("create library module directory");
    fs::write(library.join("slug/std.slug"), "export val answer = 42\n")
        .expect("write library module");
    let main_path = source.join("main.slug");
    let loader = ModuleLoader::new(&source, Some(library));
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val std = import(\"slug.std\")\nexport val answer = std.answer\n",
        )
        .expect("compile library importer");
    let mut vm = Vm::with_module_loader(loader.clone());

    vm.run_named(&program, "main")
        .expect("import library fallback module");

    assert_eq!(loader.cached_module_count(), 1);
    assert_eq!(loader.initialized_module_count(), 1);
    assert_eq!(vm.exported_values(&program).to_string(), "{\"answer\": 42}");
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn baseline_graph_preserves_resolution_cache_liveness_and_import_snapshots() {
    let root = root("baseline-graph");
    let source = root.join("source");
    let library = root.join("library");
    fs::create_dir_all(source.join("feature")).expect("create feature module directory");
    fs::create_dir_all(library.join("slug")).expect("create library module directory");
    fs::write(source.join("feature/local.slug"), "export val base = 30\n")
        .expect("write importer-relative module");
    fs::write(
        source.join("feature/bridge.slug"),
        "val local = import(\"local\")\n\
         val standard = import(\"slug.std\")\n\
         export var count = 1\n\
         export val advance = fn() { count = count + 1; local.base + standard.offset + count }\n\
         export val divide = fn(value) { value / 10 }\n",
    )
    .expect("write bridge module");
    fs::write(library.join("slug/std.slug"), "export val offset = 10\n")
        .expect("write library fallback module");

    let main_path = source.join("main.slug");
    let loader = ModuleLoader::new(&source, Some(library));
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val bridge = import(\"feature.bridge\")\n\
             val again = import(\"feature.bridge\")\n\
             val apply = fn(value) { bridge.divide(value) }\n\
             export val result = [bridge.advance(), again.advance(), apply(20)]\n",
        )
        .expect("compile baseline module graph");
    let invalid = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val bridge = import(\"feature.bridge\")\n\
             val apply = fn(value) { bridge.divide(value) }\n\
             apply(\"text\")\n",
        )
        .expect_err("imported callable snapshot constrains local calls");
    assert!(invalid.to_string().starts_with("expected num, got str"));

    let mut vm = Vm::with_module_loader(loader.clone());
    vm.run_named(&program, "main")
        .expect("run baseline module graph");

    assert_eq!(loader.cached_module_count(), 3);
    assert_eq!(loader.initialized_module_count(), 3);
    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"result\": [42, 43, 2]}"
    );
    fs::remove_dir_all(root).expect("remove baseline module graph");
}

#[test]
fn in_memory_resolver_serves_static_and_runtime_imports() {
    let requests = Rc::new(RefCell::new(Vec::new()));
    let resolver = Rc::new(MemoryResolver {
        modules: [(
            "math".into(),
            "export val double = fn(value:num):num { value * 2 }\n".into(),
        )]
        .into_iter()
        .collect(),
        requests: requests.clone(),
    });
    let loader =
        FrontendModuleHost::with_resolver(resolver, Rc::new(slug_vm::EmptyVmConfiguration));
    let program = loader
        .compile_source(
            "memory:main",
            "val {*} = import(\"math\")\nexport val result = double(21)\n",
        )
        .expect("compile through the in-memory resolver");
    let mut vm = Vm::with_host(slug_vm::Shared::new(loader.clone()));

    vm.run_named(&program, "main")
        .expect("execute runtime import through the same resolver");

    assert_eq!(loader.cached_module_count(), 1);
    assert_eq!(loader.initialized_module_count(), 1);
    assert!(
        requests
            .borrow()
            .iter()
            .any(|(importer, name)| importer.as_deref() == Some("memory:main") && name == "math")
    );
    assert_eq!(
        vm.exported_values(&program),
        Value::map(vec![(Value::string("result"), Value::Int(42))])
    );
}

#[test]
fn compiling_a_module_preserves_an_opaque_resolver_key_for_runtime_imports() {
    let loader = FrontendModuleHost::with_resolver(
        Rc::new(OpaqueKeyResolver),
        Rc::new(slug_vm::EmptyVmConfiguration),
    );
    let program = loader
        .compile(None, "parent")
        .expect("compile parent module through opaque resolver");
    let mut vm = Vm::with_host(slug_vm::Shared::new(loader));

    vm.run_named(&program, "main")
        .expect("runtime import uses resolver key rather than diagnostic name");

    assert_eq!(vm.exported_values(&program).to_string(), "{\"value\": 42}");
}

#[test]
fn module_graph_compiles_entry_source_through_an_injected_resolver() {
    let resolver = MemoryResolver {
        modules: [("math".into(), "export val answer = 42\n".into())]
            .into_iter()
            .collect(),
        requests: Rc::new(RefCell::new(Vec::new())),
    };
    let graph = ModuleGraph::new();

    let program = graph
        .compile_source(
            &resolver,
            "memory:main",
            "val math = import(\"math\")\nexport val answer = math.answer\n",
        )
        .expect("compile entry source through injected resolver");

    assert_eq!(
        program.bindings(),
        &["answer".to_owned(), "math".to_owned()]
    );
    // The import compiled for its snapshot is kept for running it; the
    // entry is not.
    assert_eq!(graph.cached_module_count(), 1);
}

#[test]
fn in_memory_resolver_preserves_snapshots_cycles_and_checked_failures() {
    let requests = Rc::new(RefCell::new(Vec::new()));
    let resolver = Rc::new(MemoryResolver {
        modules: [
            (
                "a".into(),
                "val b = import(\"b\")\nexport val a = fn() { b.b() }\n".into(),
            ),
            (
                "b".into(),
                "val a = import(\"a\")\nexport val b = fn() { 7 }\n".into(),
            ),
            (
                "math".into(),
                "export val double = fn(value:num) { value * 2 }\n".into(),
            ),
        ]
        .into_iter()
        .collect(),
        requests: requests.clone(),
    });
    let loader =
        FrontendModuleHost::with_resolver(resolver, Rc::new(slug_vm::EmptyVmConfiguration));
    let program = loader
        .compile_source(
            "memory:main",
            "val a = import(\"a\")\nexport val output = a.a()\n",
        )
        .expect("compile an in-memory cycle");
    let mut vm = Vm::with_host(slug_vm::Shared::new(loader.clone()));

    vm.run_named(&program, "main")
        .expect("execute the in-memory cycle");
    assert_eq!(loader.cached_module_count(), 2);
    assert_eq!(loader.initialized_module_count(), 2);
    assert!(
        requests
            .borrow()
            .iter()
            .any(|(importer, name)| { importer.as_deref() == Some("memory:a") && name == "b" })
    );
    assert_eq!(vm.exported_values(&program).to_string(), "{\"output\": 7}");

    let error = loader
        .compile_source(
            "memory:typed-main",
            "val {*} = import(\"math\")\ndouble(\"no\")\n",
        )
        .expect_err("static imported signatures must come from the in-memory snapshot");
    assert!(
        error.to_string().contains("expected num, got str"),
        "{error}"
    );

    let missing = loader
        .compile_source("memory:missing", "import(\"missing\")\n")
        .expect("missing imports compile until runtime");
    let error = Vm::with_host(slug_vm::Shared::new(loader))
        .run_named(&missing, "main")
        .expect_err("missing in-memory imports must be checked runtime errors");
    assert_eq!(error.kind, RuntimeErrorKind::ModuleNotFound);
}

#[test]
fn source_imports_return_cached_export_maps_in_module_order() {
    let root = root("source-import");
    fs::create_dir_all(root.join("local")).expect("create module directory");
    fs::write(
        root.join("local/inner.slug"),
        "export val answer = 42\nexport val shared = \"inner\"\n",
    )
    .expect("write inner module");
    fs::write(
        root.join("local/outer.slug"),
        "val inner = import(\"inner\")\nexport val answer = inner.answer\nexport val shared = \"outer\"\n",
    )
    .expect("write outer module");
    fs::write(
        root.join("fallback.slug"),
        "export val shared = \"fallback\"\nexport val extra = 7\n",
    )
    .expect("write fallback module");
    let main_path = root.join("main.slug");
    let source =
        "export val modules = import(\"local.outer\", \"fallback\")\nimport(\"local.outer\")\n";
    let program = compile(&main_path.to_string_lossy(), source).expect("compile importer");
    let loader = ModuleLoader::new(&root, None);
    let mut vm = Vm::with_module_loader(loader.clone());

    vm.run_named(&program, "main").expect("execute imports");

    assert_eq!(loader.cached_module_count(), 3);
    assert_eq!(loader.initialized_module_count(), 3);
    assert_eq!(
        vm.global("modules"),
        Some(Value::map(vec![
            (Value::string("answer"), Value::Int(42)),
            (Value::string("shared"), Value::string("outer")),
            (Value::string("extra"), Value::Int(7)),
        ]))
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn imported_module_failures_retain_the_imported_source_location() {
    let root = root("failure-location");
    fs::create_dir_all(&root).expect("create module directory");
    let broken = root.join("broken.slug");
    fs::write(&broken, "???\n").expect("write broken module");
    let main_path = root.join("main.slug");
    let program =
        compile(&main_path.to_string_lossy(), "import(\"broken\")\n").expect("compile importer");
    let loader = ModuleLoader::new(&root, None);

    let error = Vm::with_module_loader(loader)
        .run_named(&program, "main")
        .expect_err("broken module must fail");

    assert_eq!(error.kind, RuntimeErrorKind::Module);
    assert!(error.message.contains("not implemented"), "{error}");
    let failure = error
        .initialization_failure()
        .expect("the import keeps the module's failure");
    let span = failure.span.as_ref().expect("the failure has a location");
    assert_eq!(
        (span.path.to_string(), span.line, span.column),
        (
            broken
                .canonicalize()
                .expect("canonical module path")
                .display()
                .to_string(),
            1,
            1
        )
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}
