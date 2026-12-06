//! Overloads and callable signatures across modules: selection, identity, and live bindings.

use super::*;

#[test]
fn imported_callable_snapshots_constrain_local_wrapper_signatures() {
    let root = root("imported-callable-wrapper-inference");
    fs::create_dir_all(&root).expect("create callable module directory");
    fs::write(
        root.join("numeric.slug"),
        "export val divide = fn(value) { value / 10 }\n",
    )
    .expect("write numeric export module");

    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val numeric = import(\"numeric\")\n\
             val apply = fn(value) { numeric.divide(value) }\n\
             export val result = apply(20)\n",
        )
        .expect("compile wrapper around imported numeric callable");
    let mut vm = Vm::with_module_loader(loader.clone());
    vm.run_named(&program, "main")
        .expect("run wrapper around imported numeric callable");
    assert_eq!(vm.exported_values(&program).to_string(), "{\"result\": 2}");

    let error = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val numeric = import(\"numeric\")\n\
             val apply = fn(value) { numeric.divide(value) }\n\
             apply(\"text\")\n",
        )
        .expect_err("wrapper retains the imported numeric input requirement");
    assert!(error.to_string().starts_with("expected num, got str"));

    fs::remove_dir_all(root).expect("remove callable module directory");
}

#[test]
fn imports_distinct_callable_signatures_as_an_overload_set() {
    let root = root("import-overloads");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("zero.slug"),
        "export val select = fn():num { 1 }\n",
    )
    .expect("write zero-argument module");
    fs::write(
        root.join("increment.slug"),
        "export val select = fn(value:num):num { value + 1 }\n",
    )
    .expect("write one-argument module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val values = import(\"zero\", \"increment\")\n\
         export val result = values.select() + values.select(4)\n",
        )
        .expect("compile overloaded import");
    let mut vm = Vm::with_module_loader(loader.clone());

    vm.run_named(&program, "main")
        .expect("run overloaded imports");

    assert_eq!(vm.exported_values(&program).to_string(), "{\"result\": 6}");
    assert!(loader.take_warnings().is_empty());
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn selected_foreign_and_local_overloads_dispatch_by_declared_identity() {
    let root = root("foreign-local-overloads");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("api.slug"),
        "export val render = fn(value:str):str { \"local\" }\n\
         export foreign render = fn(value:num):str\n",
    )
    .expect("write foreign overload module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val api = import(\"api\")\nexport val result = [api.render(1), api.render(\"x\")]\n",
        )
        .expect("compile foreign and local overloads");
    let mut vm = Vm::with_module_loader(loader.clone());
    let module = NativeModule::new("api", ()).expect("native module is valid");
    vm.define_foreign(
        module
            .function("render", NativeArity::Exact(1), returns_native)
            .expect("native function is valid"),
    )
    .expect("register foreign function");

    vm.run_named(&program, "main")
        .expect("run foreign and local overloads");

    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"result\": [\"native\", \"local\"]}"
    );
    assert!(loader.take_warnings().is_empty());
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn selected_foreign_overloads_retain_each_declaration_identity() {
    let root = root("foreign-overloads");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("api.slug"),
        "export foreign render = fn(value:num):str\n\
         export foreign render = fn(value:str):str\n",
    )
    .expect("write foreign overload module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val api = import(\"api\")\nexport val result = [api.render(1), api.render(\"x\")]\n",
        )
        .expect("compile foreign overloads");
    let mut vm = Vm::with_module_loader(loader.clone());
    let module = NativeModule::new("api", ()).expect("native module is valid");
    vm.define_foreign(
        module
            .function("render", NativeArity::Exact(1), returns_native)
            .expect("native function is valid"),
    )
    .expect("register foreign function");

    vm.run_named(&program, "main")
        .expect("run foreign overloads");

    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"result\": [\"native\", \"native\"]}"
    );
    assert!(loader.take_warnings().is_empty());
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn exports_local_callable_overloads_as_one_live_binding() {
    let root = root("local-export-overloads");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("api.slug"),
        "export val select = fn(value:num):str { \"number\" }\n\
         export val select = fn(value:str):str { \"text\" }\n",
    )
    .expect("write overloaded module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val api = import(\"api\")\nexport val result = [api.select(1), api.select(\"x\")]\n",
        )
        .expect("compile local exported overloads");
    let mut vm = Vm::with_module_loader(loader.clone());

    vm.run_named(&program, "main")
        .expect("run local exported overloads");

    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"result\": [\"number\", \"text\"]}"
    );
    assert!(loader.take_warnings().is_empty());
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn imported_callable_snapshots_preserve_access_paths_generics_and_cache_identity() {
    let root = root("imported-callable-snapshots");
    fs::create_dir_all(&root).expect("create module directory");
    let typed_path = root.join("typed.slug");
    fs::write(
        &typed_path,
        "export val render = fn(value:str):str { value }\n\
         export val identity = fn<T>(value:T):T { value }\n",
    )
    .expect("write typed module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);

    for source in [
        "val api = import(\"typed\")\napi.render(1)\n",
        "val { render } = import(\"typed\")\nrender(1)\n",
        "val {*} = import(\"typed\")\nrender(1)\n",
    ] {
        let error = loader
            .compile_source(&main_path.to_string_lossy(), source)
            .expect_err("imported signature rejects number argument");
        assert!(error.to_string().starts_with("expected str, got num"));
    }

    loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val { identity } = import(\"typed\")\nval n:nil = identity(nil)\n",
        )
        .expect("an imported generic infers a nilable type argument");

    fs::write(
        &typed_path,
        "export val render = fn(value:num):num { value }\n",
    )
    .expect("replace typed module after snapshot");
    let error = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val api = import(\"typed\")\napi.render(1)\n",
        )
        .expect_err("cached snapshot remains immutable");
    assert!(error.to_string().starts_with("expected str, got num"));

    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn exported_generic_signatures_remain_instantiable_in_import_snapshots() {
    let root = root("imported-generic-signature");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("api.slug"),
        "export val first = fn<T>(values:list<T>):T|nil { values[0] }\n",
    )
    .expect("write generic API");
    let main_path = root.join("main.slug");
    let error = ModuleLoader::new(&root, None)
        .compile_source(
            &main_path.to_string_lossy(),
            "val api = import(\"api\")\nval result = api.first([\"Slug\"])\nval invalid:num = result\n",
        )
        .expect_err("imported generic result retains inferred string type");
    assert!(error.to_string().starts_with("expected num, got str|nil"));
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn imported_aliases_and_destructuring_retain_generic_callables() {
    let root = root("imported-generic-aliases");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("api.slug"),
        "export val first = fn<T>(values:list<T>):T|nil { values[0] }\n",
    )
    .expect("write generic API");
    let main_path = root.join("main.slug");
    for source in [
        "val api = import(\"api\")\nval first = api.first\nval result = first([\"Slug\"])\nval invalid:num = result\n",
        "val { first } = import(\"api\")\nval result = first([\"Slug\"])\nval invalid:num = result\n",
    ] {
        let error = ModuleLoader::new(&root, None)
            .compile_source(&main_path.to_string_lossy(), source)
            .expect_err("imported generic alias retains result substitution");
        assert!(error.to_string().starts_with("expected num, got str|nil"));
    }
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn selected_signatures_dispatch_same_shape_typed_overloads() {
    let root = root("typed-overload-selection");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("strings.slug"),
        "export val render = fn(value:str):str { value }\n",
    )
    .expect("write string overload");
    fs::write(
        root.join("numbers.slug"),
        "export val render = fn(value:num):num { value }\n",
    )
    .expect("write number overload");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val api = import(\"strings\", \"numbers\")\n\
             val { render: destructured } = import(\"strings\", \"numbers\")\n\
             val {*} = import(\"strings\", \"numbers\")\n\
             export val text = api.render(\"ready\")\n\
             export val number = api.render(41)\n\
             export val piped = 42 /> api.render\n\
             export val destructuredResult = destructured(43)\n\
             export val selectedResult = render(44)\n",
        )
        .expect("compile typed same-shape overloads");
    let mut vm = Vm::with_module_loader(loader.clone());
    vm.run_named(&program, "main")
        .expect("run statically selected overloads");
    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"text\": \"ready\", \"number\": 41, \"piped\": 42, \"destructuredResult\": 43, \"selectedResult\": 44}"
    );
    assert!(loader.take_warnings().is_empty());
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn concrete_overloads_take_priority_over_generic_fallbacks() {
    let root = root("concrete-generic-overloads");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("generic.slug"),
        "export val choose = fn<T>(value:T):str { \"generic\" }\n",
    )
    .expect("write generic overload");
    fs::write(
        root.join("strings.slug"),
        "export val choose = fn(value:str):str { \"specific\" }\n",
    )
    .expect("write concrete overload");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val api = import(\"generic\", \"strings\")\n\
             export val text = api.choose(\"value\")\n\
             export val number = api.choose(1)\n",
        )
        .expect("compile concrete and generic overloads");
    let mut vm = Vm::with_module_loader(loader.clone());
    vm.run_named(&program, "main")
        .expect("run concrete and generic overloads");
    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"text\": \"specific\", \"number\": \"generic\"}"
    );
    assert!(loader.take_warnings().is_empty());
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn exported_overload_shapes_resolve_under_unified_compilation() {
    let root = root("overload-shape-conformance");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("api.slug"),
        "export val choose = fn<T>(value:T):str { \"generic\" }\n\
         export val choose = fn(value:str):str { \"concrete\" }\n\
         export val classify = fn(value:str):str { \"text\" }\n\
         export val classify = fn(value:str|nil):str { \"nilable\" }\n\
         export val join = fn(value:str, suffix:str = \"!\"):str { value + suffix }\n\
         export val join = fn(value:num, ...rest:num):str { \"numbers\" }\n",
    )
    .expect("write overloaded API");
    let main_path = root.join("main.slug");
    let source = "val api = import(\"api\")\n\
                  export val explicit = api.choose<str>(\"value\")\n\
                  export val concrete = api.choose(\"value\")\n\
                  export val text = api.classify(\"value\")\n\
                  export val nilable = api.classify(nil)\n\
                  export val named = api.join(value = \"named\")\n\
                  export val variadic = api.join(1, 2, 3)\n\
                  export val piped = \"pipe\" /> api.join\n";

    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(&main_path.to_string_lossy(), source)
        .expect("compile overload shapes");
    let mut vm = Vm::with_module_loader(loader.clone());
    vm.run_named(&program, "main").expect("run overload shapes");
    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"explicit\": \"generic\", \"concrete\": \"concrete\", \"text\": \"text\", \"nilable\": \"nilable\", \"named\": \"named!\", \"variadic\": \"numbers\", \"piped\": \"pipe!\"}"
    );
    assert!(loader.take_warnings().is_empty());
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn equal_and_incomparable_overload_candidates_remain_ambiguous() {
    let root = root("ambiguous-overload-candidates");
    fs::create_dir_all(&root).expect("create module directory");
    let main_path = root.join("main.slug");
    for source in [
        "val same = fn<T>(left:T, right:T) { left }\n\
         val same = fn<T>(left:T, right:str) { left }\n\
         same(\"a\", \"b\")\n",
        "val overlap = fn(value:str|num) { value }\n\
         val overlap = fn(value:str|bool) { value }\n\
         overlap(\"value\")\n",
    ] {
        let error = ModuleLoader::new(&root, None)
            .compile_source(&main_path.to_string_lossy(), source)
            .expect_err("ambiguous overloads are rejected");
        assert!(error.to_string().starts_with("ambiguous overload"));
    }
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn generic_and_variadic_overloads_resolve_without_declaration_order() {
    let root = root("generic-variadic-overloads");
    fs::create_dir_all(&root).expect("create module directory");
    let main_path = root.join("main.slug");
    let program = ModuleLoader::new(&root, None)
        .compile_source(
            &main_path.to_string_lossy(),
            "val choose = fn<T>(value:T):str { \"generic\" }\n\
             val choose = fn(value:str):str { \"concrete\" }\n\
             val choose = fn<T>(value:T, ...rest:T):str { \"variadic\" }\n\
             export val result = [choose(\"Slug\"), choose(1), choose(1, 2)]\n",
        )
        .expect("compile deterministic generic overloads");
    let mut vm = Vm::new();
    vm.run_named(&program, "main")
        .expect("run deterministic generic overloads");
    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"result\": [\"concrete\", \"generic\", \"variadic\"]}"
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn selected_defaulted_pipeline_rejects_a_replaced_live_binding() {
    let root = root("live-defaulted-pipeline-overload");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("mutable.slug"),
        "export var decorate = fn(value:str, suffix:str = \"!\"):str { value + suffix }\n\
         export val replace = fn() { decorate = fn(value:num, suffix:num = 0):num { value + suffix } }\n",
    )
    .expect("write mutable overload module");
    fs::write(
        root.join("numbers.slug"),
        "export val decorate = fn(value:num, suffix:num = 0):num { value + suffix }\n",
    )
    .expect("write numeric overload module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val api = import(\"mutable\", \"numbers\")\napi.replace()\n\"stale\" /> api.decorate\n",
        )
        .expect("compile selected defaulted pipeline");
    let error = Vm::with_module_loader(loader)
        .run_named(&program, "main")
        .expect_err("replaced selected pipeline rejects stale identity");
    assert_eq!(error.kind, RuntimeErrorKind::Module, "{error:?}");
    assert!(
        error
            .message
            .contains("expected fn<str, str, str>, got fn<num, num, num>")
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn selected_inferred_alternative_rejects_a_replaced_live_binding() {
    let root = root("live-inferred-alternative");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("mutable.slug"),
        "export var combine = fn(left, right) { left + right }\n\
         export val combine = fn(left:num, right:num):num { left + right }\n\
         export val replace = fn() { combine = fn(left, right) { left - right } }\n",
    )
    .expect("write mutable inferred alternative module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val api = import(\"mutable\")\napi.replace()\napi.combine(\"stale\", \"value\")\n",
        )
        .expect("compile live inferred alternative call");
    let error = Vm::with_module_loader(loader)
        .run_named(&program, "main")
        .expect_err("changed live inferred alternative rejects stale selection");
    assert_eq!(error.kind, RuntimeErrorKind::Module);
    // The replacement's wider parameters serve where `fn<num, num, num>` is
    // expected, but the later `val` shadows the `var`, so it cannot be
    // assigned at all.
    assert!(
        error
            .message
            .contains("cannot assign to immutable binding `combine`"),
        "{}",
        error.message
    );
    fs::remove_dir_all(root).expect("remove module directory");
}

#[test]
fn selected_signatures_guard_live_overload_bindings() {
    let root = root("live-overload-selection");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("mutable.slug"),
        "export var render = fn(value:str):str { value }\n\
         export val replace = fn() { render = fn(value:num):num { value } }\n",
    )
    .expect("write mutable overload");
    fs::write(
        root.join("numbers.slug"),
        "export val render = fn(value:num):num { value }\n",
    )
    .expect("write number overload");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val api = import(\"mutable\", \"numbers\")\n\
             api.replace()\n\
             api.render(\"stale\")\n",
        )
        .expect("compile live-binding overload call");
    let error = Vm::with_module_loader(loader)
        .run_named(&program, "main")
        .expect_err("changed live binding rejects stale selection");
    assert_eq!(error.kind, RuntimeErrorKind::Module);
    assert!(
        error
            .message
            .contains("expected fn<str, str>, got fn<num, num>")
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn duplicate_callable_signatures_keep_the_first_import_with_a_warning() {
    let root = root("duplicate-callable-imports");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("first.slug"),
        "export val select = fn(value:num):num { value + 1 }\n",
    )
    .expect("write first callable module");
    fs::write(
        root.join("second.slug"),
        "export val select = fn(value:num):num { value + 2 }\n",
    )
    .expect("write second callable module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val values = import(\"first\", \"second\")\n\
             export val result = values.select(4)\n",
        )
        .expect("compile duplicate callable import");
    let mut vm = Vm::with_module_loader(loader.clone());

    vm.run_named(&program, "main")
        .expect("run duplicate callable imports");

    assert_eq!(vm.exported_values(&program).to_string(), "{\"result\": 5}");
    assert_eq!(
        loader.take_warnings(),
        [
            "imported callable `select` with a duplicate signature was ignored because an earlier module provided it"
        ]
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}
