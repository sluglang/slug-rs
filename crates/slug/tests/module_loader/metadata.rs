//! Declaration metadata: documentation, tags, and resource and enum declarations.

use super::*;

#[test]
fn retains_top_level_declaration_documentation_and_evaluated_tags() {
    let root = root("module-metadata");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("metadata.slug"),
        "/**\n * A public value.\n */\n@label(\"stable\", 2)\nexport val value = 1\n\n/**\n * A host callable.\n */\nexport foreign chan = fn(capacity:num = 0):chan<any|nil>\n",
    )
    .expect("write metadata module");
    let loader = ModuleLoader::new(&root, None);
    let module = NativeModule::new("metadata", ()).expect("native module is valid");
    let mut vm = Vm::with_module_loader(loader.clone());
    vm.define_foreign(
        module
            .function(
                "chan",
                NativeArity::Range {
                    minimum: 0,
                    maximum: 1,
                },
                returns_nil,
            )
            .expect("native function is valid"),
    )
    .expect("foreign binding is unique");

    let instance = loader
        .initialize(None, "metadata")
        .expect("initialize metadata module");

    assert_eq!(instance.metadata.len(), 2);
    let declaration = &instance.metadata[0];
    assert_eq!(declaration.bindings, ["value"]);
    assert!(declaration.exported);
    assert!(!declaration.mutable);
    assert_eq!(
        declaration.documentation.as_deref(),
        Some("\n * A public value.\n ")
    );
    assert_eq!(declaration.tags.len(), 1);
    assert_eq!(declaration.tags[0].name, "label");
    assert_eq!(
        declaration.tags[0].arguments,
        [Value::string("stable"), Value::Int(2)]
    );
    let foreign = &instance.metadata[1];
    assert_eq!(foreign.bindings, ["chan"]);
    assert!(foreign.exported);
    assert!(!foreign.mutable);
    assert_eq!(
        foreign.documentation.as_deref(),
        Some("\n * A host callable.\n ")
    );
    assert!(foreign.tags.is_empty());
    fs::remove_dir_all(root).expect("remove module test directory");
}

#[test]
fn retains_evaluated_resource_and_enum_declaration_metadata() {
    let root = root("resource-metadata");
    fs::create_dir_all(&root).expect("create module directory");
    fs::write(
        root.join("resources.slug"),
        "/**\n * An exported resource.\n */\n@native(\"sqlite3\")\nexport resource Handle\n\n/**\n * A local resource.\n */\n@private(2)\nresource Cache\n\n/**\n * An exported enum.\n */\n@stable\nexport enum OpenMode { Read, Write }\n\n/**\n * A local enum.\n */\n@internal(\"test\")\nenum State { Idle, Busy }\nexport foreign noop = fn()\n",
    )
    .expect("write resource module");
    let loader = ModuleLoader::new(&root, None);
    let module = NativeModule::new("resources", ()).expect("native module is valid");
    module
        .resource_type("Handle", |_payload: &mut ()| {}, |_payload: ()| {})
        .expect("native resource type is valid");
    module
        .resource_type("Cache", |_payload: &mut ()| {}, |_payload: ()| {})
        .expect("native resource type is valid");
    let mut vm = Vm::with_module_loader(loader.clone());
    vm.define_foreign(
        module
            .function("noop", NativeArity::Exact(0), returns_nil)
            .expect("native function is valid"),
    )
    .expect("foreign binding is unique");

    let instance = loader
        .initialize(None, "resources")
        .expect("initialize resource module");

    assert_eq!(instance.metadata.len(), 5);
    for (declaration, binding, exported, resource_type, documentation, tag, arguments) in [
        (
            &instance.metadata[0],
            "Handle",
            true,
            Some("Handle"),
            "\n * An exported resource.\n ",
            "native",
            vec![Value::string("sqlite3")],
        ),
        (
            &instance.metadata[1],
            "Cache",
            false,
            Some("Cache"),
            "\n * A local resource.\n ",
            "private",
            vec![Value::Int(2)],
        ),
        (
            &instance.metadata[2],
            "OpenMode",
            true,
            None,
            "\n * An exported enum.\n ",
            "stable",
            Vec::new(),
        ),
        (
            &instance.metadata[3],
            "State",
            false,
            None,
            "\n * A local enum.\n ",
            "internal",
            vec![Value::string("test")],
        ),
    ] {
        assert_eq!(declaration.bindings, [binding]);
        assert_eq!(declaration.exported, exported);
        assert_eq!(declaration.resource_type.as_deref(), resource_type);
        assert_eq!(declaration.documentation.as_deref(), Some(documentation));
        assert_eq!(declaration.tags.len(), 1);
        assert_eq!(declaration.tags[0].name, tag);
        assert_eq!(declaration.tags[0].arguments, arguments);
    }
    assert_eq!(
        instance.exports.to_string(),
        "{\"OpenMode\": {\"Read\": OpenMode.Read, \"Write\": OpenMode.Write}, \"noop\": <native resources.noop>}"
    );
    fs::remove_dir_all(root).expect("remove module test directory");
}
