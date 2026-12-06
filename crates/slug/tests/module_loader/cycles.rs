//! Import cycles: initialization order, predeclared bindings, and reads before a binding is set.

use super::*;

#[test]
fn clutch_modules_preserve_cyclic_import_initialization() {
    let root = root("clutch-cycle");
    fs::create_dir_all(&root).expect("create clutch cycle root");
    let clutch = write_source_clutch(
        &root,
        &[
            (
                "example.left",
                "left.slug",
                "val right = import(\"example.right\")\nexport val left = fn() { right.right() }\n",
            ),
            (
                "example.right",
                "right.slug",
                "val left = import(\"example.left\")\nexport val right = fn() { 7 }\n",
            ),
        ],
    );
    let repository = ClutchRepository::new(vec![
        ("example.left".into(), clutch.clone()),
        ("example.right".into(), clutch),
    ])
    .expect("create clutch repository");
    let loader = ModuleLoader::with_clutch_repository(&root, None, repository);
    let instance = loader
        .initialize(None, "example.left")
        .expect("initialize cyclic clutch module");
    let program = loader
        .compile_source(
            &root.join("main.slug").to_string_lossy(),
            "val left = import(\"example.left\")\nexport val value = left.left()\n",
        )
        .expect("compile cyclic clutch consumer");
    let mut vm = Vm::with_module_loader(loader.clone());

    vm.run_named(&program, "main")
        .expect("run cyclic clutch consumer");

    assert_eq!(instance.exports.to_string(), "{\"left\": <fn>}");
    assert_eq!(loader.initialized_module_count(), 2);
    assert_eq!(vm.exported_values(&program).to_string(), "{\"value\": 7}");
    fs::remove_dir_all(root).expect("remove clutch cycle root");
}

#[test]
fn a_module_in_an_import_cycle_sees_the_others_declared_types() {
    // `b` is compiled while `a` is, so it sees `a`'s interface: its types,
    // and its functions by their signatures.
    let modules = |b_extra: &str| -> std::collections::HashMap<String, String> {
        [
            (
                "a".into(),
                "val b = import(\"b\")\nexport type Point = {x: num}\n\
                 export val origin = fn():Point { b.make(0) }\n"
                    .into(),
            ),
            (
                "b".into(),
                format!(
                    "val a = import(\"a\")\nexport val make = fn(x:num):a.Point {{ {{x: x}} }}\n{b_extra}"
                ),
            ),
        ]
        .into_iter()
        .collect()
    };
    let host = |modules| {
        FrontendModuleHost::with_resolver(
            Rc::new(MemoryResolver {
                modules,
                requests: Rc::new(RefCell::new(Vec::new())),
            }),
            Rc::new(slug_vm::EmptyVmConfiguration),
        )
    };
    let loader = host(modules(""));
    let program = loader
        .compile_source(
            "memory:main",
            "val a = import(\"a\")\nexport val output = a.origin().x\n",
        )
        .expect("compile a typed cycle");
    let mut vm = Vm::with_host(slug_vm::Shared::new(loader.clone()));
    vm.run_named(&program, "main").expect("run a typed cycle");
    assert_eq!(vm.exported_values(&program).to_string(), "{\"output\": 0}");

    // An import that does not compile leaves its importer without its
    // types; loading it reports why.
    let loader = host(modules("export val wrong = fn():str { a.origin().x }\n"));
    let program = loader
        .compile_source(
            "memory:main",
            "val a = import(\"a\")\nexport val output = a.origin().x\n",
        )
        .expect("compile an importer of a cycle that does not compile");
    let mut vm = Vm::with_host(slug_vm::Shared::new(loader.clone()));
    let error = vm
        .run_named(&program, "main")
        .expect_err("b's use of a's type is checked");
    assert!(
        format!("{error:?}").contains("expected str, got num"),
        "{error:?}"
    );
}

#[test]
fn cyclic_imports_resolve_predeclared_function_bindings() {
    let root = root("cyclic-functions");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("a.slug"),
        "val b = import(\"b\")\nexport val a = fn() { b.b() }\n",
    )
    .expect("write first cyclic module");
    fs::write(
        root.join("b.slug"),
        "val a = import(\"a\")\nexport val b = fn() { 7 }\n",
    )
    .expect("write second cyclic module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val a = import(\"a\")\nexport val output = a.a()\n",
        )
        .expect("compile cycle importer");
    let mut vm = Vm::with_module_loader(loader.clone());

    vm.run_named(&program, "main")
        .expect("execute cyclic imports");

    assert_eq!(loader.initialized_module_count(), 2);
    assert_eq!(vm.exported_values(&program).to_string(), "{\"output\": 7}");
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn cyclic_imports_reject_calls_before_the_defining_binding_initializes() {
    let root = root("cyclic-uninitialized-call");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("a.slug"),
        "val b = import(\"b\")\nexport val f = fn() { 1 }\n",
    )
    .expect("write first cyclic module");
    fs::write(
        root.join("b.slug"),
        "val a = import(\"a\")\nexport val from_b = a.f()\n",
    )
    .expect("write second cyclic module");
    let loader = ModuleLoader::new(&root, None);

    let error = loader
        .initialize(None, "a")
        .expect_err("call before initialization must fail");

    assert!(
        error.to_string().contains("binding `f` is not initialized"),
        "unexpected error: {error}"
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn local_declarations_resolve_an_uninitialized_cyclic_binding() {
    let root = root("cyclic-local-declaration");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("a.slug"),
        "val b = import(\"b\")\nexport val from_a = b.from_b\n",
    )
    .expect("write first cyclic module");
    // `early` is never read, but declaring it still resolves the binding.
    fs::write(
        root.join("b.slug"),
        "val a = import(\"a\")\nval read = fn() {\n    val early = a.from_a\n    0\n}\nexport val from_b = read()\n",
    )
    .expect("write second cyclic module");
    let loader = ModuleLoader::new(&root, None);

    let error = loader
        .initialize(None, "a")
        .expect_err("a local declaration must resolve its value");

    assert!(
        error
            .to_string()
            .contains("binding `from_a` is not initialized"),
        "unexpected error: {error}"
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn cyclic_imports_reject_reads_before_the_defining_binding_initializes() {
    let root = root("cyclic-uninitialized");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("a.slug"),
        "val b = import(\"b\")\nexport val from_a = b.from_b\n",
    )
    .expect("write first cyclic module");
    fs::write(
        root.join("b.slug"),
        "val a = import(\"a\")\nexport val from_b = a.from_a\n",
    )
    .expect("write second cyclic module");
    let loader = ModuleLoader::new(&root, None);

    let error = loader
        .initialize(None, "a")
        .expect_err("use before initialization must fail");

    assert!(
        error
            .to_string()
            .contains("binding `from_a` is not initialized")
    );
    assert_eq!(loader.initialized_module_count(), 0);
    fs::remove_dir_all(root).expect("remove module test directory");
}
