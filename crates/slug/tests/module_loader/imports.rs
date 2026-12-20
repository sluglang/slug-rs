//! What an import binds: types, enums, schemas, generics, and live exports.

use super::*;

#[test]
fn imported_bindings_preserve_inferred_value_and_function_results() {
    let root = root("imported-inferred-types");
    fs::create_dir_all(&root).expect("create inferred module directory");
    fs::write(
        root.join("values.slug"),
        "export val name = \"Slug\"\nexport val count = fn() { 10 }\n",
    )
    .expect("write inferred export module");

    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val values = import(\"values\")\n\
             val name:str = values.name\n\
             val count:num = values.count()\n\
             export val result = [name, count]\n",
        )
        .expect("type-check importer using inferred exports");
    let mut vm = Vm::with_module_loader(loader);
    vm.run_named(&program, "main")
        .expect("run importer using inferred exports");
    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"result\": [\"Slug\", 10]}"
    );

    fs::remove_dir_all(root).expect("remove inferred module directory");
}

#[test]
fn functions_index_destructured_imports_through_their_live_bindings() {
    let root = root("indexed-destructured-imports");
    fs::create_dir_all(&root).expect("create indexed import directory");
    fs::write(
        root.join("tables.slug"),
        "export val TABLE = {a: 1, b: 2}\nexport val ROWS = [10, 20]\n",
    )
    .expect("write table module");
    // A function in a library module reads the imported bindings by index:
    // a constant key, a computed key, dot access, and a list index.
    fs::write(
        root.join("lookups.slug"),
        "val {TABLE, ROWS} = import(\"tables\")\n\
         export val lookup = fn(key:str) { [TABLE[\"a\"], TABLE[key], TABLE.b, ROWS[1]] }\n",
    )
    .expect("write lookup module");

    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val lookups = import(\"lookups\")\nexport val result = lookups.lookup(\"b\")\n",
        )
        .expect("compile importer of destructured bindings");
    let mut vm = Vm::with_module_loader(loader);
    vm.run_named(&program, "main")
        .expect("index destructured imports inside a function");
    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"result\": [1, 2, 2, 20]}"
    );

    fs::remove_dir_all(root).expect("remove indexed import directory");
}

#[test]
fn imported_functions_run_in_their_defining_module_and_observe_live_exports() {
    let root = root("live-function-imports");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("counter.slug"),
        "export var count = 1\n\
         export val next = fn() { count = count + 1; count }\n",
    )
    .expect("write counter module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val counter = import(\"counter\")\n\
             export val total = counter.next() + counter.next() + counter.count\n",
        )
        .expect("compile importer");
    let mut vm = Vm::with_module_loader(loader);

    vm.run_named(&program, "main")
        .expect("run imported functions");

    assert_eq!(vm.exported_values(&program).to_string(), "{\"total\": 8}");
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn import_conflicts_keep_the_first_binding_and_report_a_warning() {
    let root = root("import-conflicts");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(root.join("first.slug"), "export val value = 1\n").expect("write first module");
    fs::write(root.join("second.slug"), "export val value = 2\n").expect("write second module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val imports = import(\"first\", \"second\")\nexport val value = imports.value\n",
        )
        .expect("compile importer");
    let mut vm = Vm::with_module_loader(loader.clone());

    vm.run_named(&program, "main").expect("run imports");

    assert_eq!(vm.exported_values(&program).to_string(), "{\"value\": 1}");
    assert_eq!(
        loader.take_warnings(),
        ["imported binding `value` was ignored because an earlier module provided it"]
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn imports_enum_namespaces_and_nominal_type_metadata() {
    let root = root("enum-imports");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("options.slug"),
        "export enum SeekFrom { Start, End }\n",
    )
    .expect("write enum module");
    fs::write(
        root.join("main.slug"),
        "val options = import(\"options\")\n\
         val from:options.SeekFrom = options.SeekFrom.Start\n\
         export val result = match from {\n\
           options.SeekFrom.Start => \"start\"\n\
           _ => \"other\"\n\
         }\n",
    )
    .expect("write importer");
    let loader = ModuleLoader::new(&root, None);
    let program = loader.compile(None, "main").expect("compile enum importer");
    let mut vm = Vm::with_module_loader(loader);
    vm.run_named(&program, "main").expect("run enum importer");
    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"result\": \"start\"}"
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn foreign_callbacks_can_inspect_checked_enum_cases() {
    let root = root("native-enum-cases");
    fs::create_dir_all(&root).expect("create enum module directory");
    fs::write(
        root.join("options.slug"),
        "export enum SeekFrom { Start, End }\n\
         export foreign describe = fn(value:SeekFrom):str\n",
    )
    .expect("write enum module");
    let loader = ModuleLoader::new(&root, None);
    let module = NativeModule::new("options", ()).expect("create native enum module");
    let mut vm = Vm::with_module_loader(loader.clone());
    vm.define_foreign(
        module
            .function("describe", NativeArity::Exact(1), describes_enum_case)
            .expect("register enum callback"),
    )
    .expect("install enum callback");
    let program = loader
        .compile_source(
            &root.join("main.slug").to_string_lossy(),
            "val options = import(\"options\")\n\
             export val description = options.describe(options.SeekFrom.Start)\n",
        )
        .expect("compile enum callback program");
    vm.run_named(&program, "main")
        .expect("run enum callback program");
    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"description\": \"SeekFrom.Start\"}"
    );
    fs::remove_dir_all(root).expect("remove enum module directory");
}

#[test]
fn nominal_types_remain_distinct_between_modules() {
    let root = root("nominal-module-identities");
    fs::create_dir_all(&root).expect("create nominal module directory");
    for module in ["a", "b"] {
        fs::write(
            root.join(format!("{module}.slug")),
            "export resource Handle\n\
             export foreign create = fn():Handle\n\
             export foreign accept = fn(handle:Handle):num\n\
             export enum Mode { Text, Binary }\n\
             export enum SchemaKind { Schema { value:num } }\n\
             export val acceptMode = fn(mode:Mode) { mode }\n\
             export val acceptSchema = fn(value:SchemaKind.Schema) { value }\n",
        )
        .expect("write nominal module");
    }
    let loader = ModuleLoader::new(&root, None);
    loader
        .compile_source(
            &root.join("same.slug").to_string_lossy(),
            "val a = import(\"a\")\n\
             a.accept(a.create())\n\
             a.acceptMode(a.Mode.Text)\n\
             a.acceptSchema(a.SchemaKind.Schema { value: 1 })\n",
        )
        .expect("same module nominal identities are accepted");

    for (source, expected) in [
        (
            "val a = import(\"a\")\nval b = import(\"b\")\nb.accept(a.create())\n",
            "expected b.Handle, got a.Handle",
        ),
        (
            "val a = import(\"a\")\nval b = import(\"b\")\nb.acceptMode(a.Mode.Text)\n",
            "expected b.Mode, got a.Mode",
        ),
        (
            "val a = import(\"a\")\nval b = import(\"b\")\nb.acceptSchema(a.SchemaKind.Schema { value: 1 })\n",
            "expected b.SchemaKind.Schema, got a.SchemaKind.Schema",
        ),
    ] {
        let error = loader
            .compile_source(&root.join("main.slug").to_string_lossy(), source)
            .expect_err("cross-module nominal identities must be rejected");
        assert!(error.to_string().contains(expected), "{error}");
    }
    fs::remove_dir_all(root).expect("remove nominal module directory");
}

#[test]
fn imports_transparent_type_aliases_through_module_type_paths() {
    let root = root("alias-imports");
    fs::create_dir_all(&root).expect("create alias module directory");
    fs::write(
        root.join("paths.slug"),
        "export type Path = str\nexport type Paths = list<Path>\n",
    )
    .expect("write alias module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val paths = import(\"paths\")\n\
             val values:paths.Paths = [\"Slug\"]\n\
             export val value:paths.Path = values[0]\n",
        )
        .expect("compile importer using aliases");
    let mut vm = Vm::with_module_loader(loader.clone());
    vm.run_named(&program, "main")
        .expect("run importer using aliases");
    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"value\": \"Slug\"}"
    );

    fs::write(
        root.join("database.slug"),
        "export resource Database\n\
         export type DatabaseHandle = Database\n\
         export foreign open = fn():Database\n\
         export foreign accept = fn(database:Database):num\n",
    )
    .expect("write database alias module");
    loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val database = import(\"database\")\n\
             val handle:database.DatabaseHandle = database.open()\n\
             database.accept(handle)\n",
        )
        .expect("imported nominal aliases retain their declared identity");
    fs::write(
        root.join("sockets.slug"),
        "export resource Database\nexport foreign open = fn():Database\n",
    )
    .expect("write unrelated resource module");
    let error = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val database = import(\"database\")\n\
             val sockets = import(\"sockets\")\n\
             val handle:database.DatabaseHandle = sockets.open()\n",
        )
        .expect_err("an imported alias must not adopt another module's resource identity");
    assert!(
        error
            .to_string()
            .contains("expected database.Database, got sockets.Database"),
        "{error}"
    );
    fs::remove_dir_all(root).expect("remove alias module directory");
}

#[test]
fn matches_enum_types_in_the_declaring_module_and_its_importers() {
    let root = root("enum-type-matches");
    fs::create_dir_all(&root).expect("create enum module directory");
    fs::write(
        root.join("colors.slug"),
        "export enum Color { Red, Blue }\n\
         export val kind = fn(value:any|nil):str { match value { _:Color => \"color\"; _ => \"other\" } }\n",
    )
    .expect("write enum module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);
    let program = loader
        .compile_source(
            &main_path.to_string_lossy(),
            "val colors = import(\"colors\")\n\
             val kind = fn(value:any|nil):str { match value { _:colors.Color => \"color\"; _ => \"other\" } }\n\
             export val value = [colors.kind(colors.Color.Red), colors.kind(3), kind(colors.Color.Blue), kind(3)]\n",
        )
        .expect("compile enum importer");
    let mut vm = Vm::with_module_loader(loader.clone());
    vm.run_named(&program, "main").expect("run enum importer");
    assert_eq!(
        vm.exported_values(&program).to_string(),
        "{\"value\": [\"color\", \"other\", \"color\", \"other\"]}"
    );

    let error = loader
        .compile_source(&main_path.to_string_lossy(), "@test\ntype Name = str\n")
        .expect_err("a tag cannot prefix a type alias");
    assert!(
        error
            .to_string()
            .contains("tags cannot prefix a type alias"),
        "{error}"
    );
    fs::remove_dir_all(root).expect("remove enum module directory");
}

#[test]
fn resolves_imported_nominal_aliases_inside_containers_and_unions() {
    let root = root("imported-nominal-annotation-resolution");
    fs::create_dir_all(&root).expect("create annotation-resolution module directory");
    fs::write(
        root.join("database.slug"),
        "export resource Database\n\
         export type Handle = Database;\n\
         export type MaybeHandle = Handle|nil;\n\
         export type Handles = list<Handle>;\n\
         export foreign open = fn():Database\n",
    )
    .expect("write database module");
    fs::write(
        root.join("socket.slug"),
        "export resource Database\nexport foreign open = fn():Database\n",
    )
    .expect("write socket module");
    compile(
        &root.join("database.slug").to_string_lossy(),
        "export resource Database\n\
         export type Handle = Database;\n\
         export type MaybeHandle = Handle|nil;\n\
         export type Handles = list<Handle>;\n\
         export foreign open = fn():Database\n",
    )
    .expect("database aliases compile independently");
    let loader = ModuleLoader::new(&root, None);
    let main = root.join("main.slug");
    loader
        .compile_source(
            &main.to_string_lossy(),
            "val database = import(\"database\")\n\
             val handle:database.Handle = database.open()\n\
             val maybe:database.MaybeHandle = nil\n\
             val handles:database.Handles = [handle]\n",
        )
        .expect("imported aliases resolve to canonical nominal identities");
    let error = loader
        .compile_source(
            &main.to_string_lossy(),
            "val database = import(\"database\")\n\
             val socket = import(\"socket\")\n\
             val handles:database.Handles = [socket.open()]\n",
        )
        .expect_err("nested imported nominal aliases retain their identity");
    assert!(
        error
            .to_string()
            .contains("expected list<database.Database>, got list<socket.Database>"),
        "{error}"
    );
    fs::remove_dir_all(root).expect("remove annotation-resolution module directory");
}

#[test]
fn local_bindings_shadow_all_imports_with_a_warning() {
    let root = root("import-shadowing");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(root.join("values.slug"), "export val value = 1\n").expect("write imported module");
    let main_path = root.join("main.slug");
    let program = compile(
        &main_path.to_string_lossy(),
        "val {*} = import(\"values\")\nval value = 2\nexport val result = value\n",
    )
    .expect("compile importer");
    let loader = ModuleLoader::new(&root, None);
    let mut vm = Vm::with_module_loader(loader.clone());

    vm.run_named(&program, "main").expect("run importer");

    assert_eq!(vm.exported_values(&program).to_string(), "{\"result\": 2}");
    assert_eq!(
        loader.take_warnings(),
        ["local binding `value` shadows an imported binding"]
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn generic_imports_preserve_exact_nominal_result_identity() {
    let root = root("generic-imported-nominal-identity");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("typed.slug"),
        "export resource File\n\
         export enum State { Ready }\n\
         export enum RecordKind { Record {} }\n\
         export val identity = fn<T>(value:T):T { value }\n",
    )
    .expect("write typed module");
    let main_path = root.join("main.slug");
    let loader = ModuleLoader::new(&root, None);

    for source in [
        "resource File\nval api = import(\"typed\")\nval check = fn(file:api.File) { val result = api.identity(file); val invalid:File = result }\n",
        "enum State { Ready }\nval api = import(\"typed\")\nval check = fn() { val result = api.identity(api.State.Ready); val invalid:State = result }\n",
        "enum RecordKind { Record {} }\nval api = import(\"typed\")\nval check = fn() { val result = api.identity(api.RecordKind.Record {}); val invalid:RecordKind.Record = result }\n",
    ] {
        let error = loader
            .compile_source(&main_path.to_string_lossy(), source)
            .expect_err("generic return retains imported nominal identity");
        assert!(error.to_string().starts_with("expected"));
    }

    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn generic_containers_retain_imported_resource_identity() {
    let root = root("generic-resource-containers");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(root.join("api.slug"), "export resource File\n").expect("write resource API");
    let main_path = root.join("main.slug");
    let error = ModuleLoader::new(&root, None)
        .compile_source(
            &main_path.to_string_lossy(),
            "resource File\n\
             val api = import(\"api\")\n\
             val check = fn(file:api.File) {\n\
               val values:list<api.File> = [file]\n\
               val entries:map<str, api.File> = {file: file}\n\
               val inbox:[sink<api.File>, source<api.File>] = chan()\n\
               val pending:task<api.File> = spawn { file }\n\
               val invalid:list<File> = values\n\
             }\n",
        )
        .expect_err("generic containers retain imported resource identity");
    assert!(
        error
            .to_string()
            .starts_with("expected list<main.File>, got list<api.File>"),
        "{error}"
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}
