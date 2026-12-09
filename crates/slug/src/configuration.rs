use std::{collections::HashMap, fs, path::Path};

use slug_vm::{Value, VmConfiguration};

/// A value retained by the immutable runtime configuration store.
#[derive(Clone, Debug, PartialEq)]
pub enum ConfigurationValue {
    /// A typed value read from TOML.
    Value(Value),
    /// An unconverted environment or command-line value.
    Text(String),
    /// Repeated command-line option values.
    TextList(Vec<String>),
}

/// Immutable configuration collected before any Slug source executes.
#[derive(Clone, Debug, Default)]
pub struct Configuration {
    values: HashMap<String, ConfigurationValue>,
    arguments: Vec<String>,
    entry_module: String,
}

impl Configuration {
    /// Creates configuration from values selected by the embedding host.
    ///
    /// This constructor performs no filesystem, environment, or argument
    /// discovery.
    #[must_use]
    pub fn from_values(values: impl IntoIterator<Item = (String, ConfigurationValue)>) -> Self {
        Self {
            values: values.into_iter().collect(),
            arguments: Vec::new(),
            entry_module: String::new(),
        }
    }

    /// Collects configuration using the portable source-precedence order.
    ///
    /// `slug_home` supplies the optional `$SLUG_HOME` directory; its library
    /// configuration is read from `lib/slug.toml`. `arguments` are the values
    /// after the entry program name, and `entry_module` scopes undotted options.
    #[must_use]
    pub fn load(
        module_root: &Path,
        slug_home: Option<&Path>,
        environment: impl IntoIterator<Item = (String, String)>,
        arguments: &[String],
        entry_module: &str,
    ) -> Self {
        let mut values = HashMap::new();
        if let Some(slug_home) = slug_home {
            merge_toml(&mut values, &slug_home.join("lib/slug.toml"));
        }
        merge_toml(&mut values, &module_root.join("slug.toml"));
        Self::complete(values, environment, arguments, entry_module)
    }

    /// Collects configuration for a program a clutch runs: the library
    /// TOML, then `clutch_toml`, the text of the clutch's own `slug.toml`,
    /// then the `slug.toml` at `project_root`, the configuration root of the
    /// working directory (its project root, or outside a project the
    /// directory itself), then the environment and `arguments`.
    #[must_use]
    pub fn load_for_clutch(
        clutch_toml: Option<&str>,
        project_root: Option<&Path>,
        slug_home: Option<&Path>,
        environment: impl IntoIterator<Item = (String, String)>,
        arguments: &[String],
        entry_module: &str,
    ) -> Self {
        let mut values = HashMap::new();
        if let Some(slug_home) = slug_home {
            merge_toml(&mut values, &slug_home.join("lib/slug.toml"));
        }
        if let Some(source) = clutch_toml {
            merge_toml_source(&mut values, source);
        }
        if let Some(project_root) = project_root {
            merge_toml(&mut values, &project_root.join("slug.toml"));
        }
        Self::complete(values, environment, arguments, entry_module)
    }

    /// Adds the environment and argument sources over the TOML `values`.
    fn complete(
        mut values: HashMap<String, ConfigurationValue>,
        environment: impl IntoIterator<Item = (String, String)>,
        arguments: &[String],
        entry_module: &str,
    ) -> Self {
        for (name, value) in environment {
            if let Some(key) = name.strip_prefix("SLUG__") {
                values.insert(key.replace("__", "."), ConfigurationValue::Text(value));
            }
        }
        for (key, value) in parse_arguments(arguments, entry_module).options {
            values.insert(key, value);
        }
        Self {
            values,
            arguments: arguments.to_vec(),
            entry_module: entry_module.into(),
        }
    }

    /// Returns the selected value for one fully-qualified configuration key.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&ConfigurationValue> {
        self.values.get(key)
    }

    /// Resolves a configured value using the supplied Slug fallback's shape.
    #[must_use]
    pub fn resolve(&self, key: &str, fallback: &Value) -> Value {
        self.values
            .get(key)
            .map_or_else(|| fallback.clone(), |value| resolve_value(value, fallback))
    }

    /// Returns the unmodified program arguments after the entry program name.
    #[must_use]
    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }

    /// Returns parsed program options and positional arguments as Slug values.
    #[must_use]
    pub fn argument_map(&self) -> Value {
        let parsed = parse_arguments(&self.arguments, &self.entry_module);
        let options = parsed
            .options
            .into_iter()
            .map(|(key, value)| (Value::string(key), stored_value(value)))
            .collect::<Vec<_>>();
        Value::Map(
            vec![
                (Value::string("options"), Value::Map(options.into())),
                (
                    Value::string("positional"),
                    Value::list(parsed.positional.into_iter().map(Value::string).collect()),
                ),
            ]
            .into(),
        )
    }
}

impl VmConfiguration for Configuration {
    fn resolve(&self, key: &str, fallback: &Value) -> Value {
        Self::resolve(self, key, fallback)
    }

    fn arguments(&self) -> &[String] {
        Self::arguments(self)
    }

    fn argument_map(&self) -> Value {
        Self::argument_map(self)
    }
}

fn resolve_value(value: &ConfigurationValue, fallback: &Value) -> Value {
    match value {
        ConfigurationValue::Value(value) => value.clone(),
        ConfigurationValue::Text(value) => convert_text(value, fallback),
        ConfigurationValue::TextList(values) => Value::list(
            values
                .iter()
                .map(|value| Value::string(value.as_str()))
                .collect(),
        ),
    }
}

fn stored_value(value: ConfigurationValue) -> Value {
    match value {
        ConfigurationValue::Value(value) => value,
        ConfigurationValue::Text(value) => Value::string(value),
        ConfigurationValue::TextList(values) => {
            Value::list(values.into_iter().map(Value::string).collect())
        }
    }
}

fn convert_text(value: &str, fallback: &Value) -> Value {
    match fallback {
        Value::Int(_) => value
            .parse::<i64>()
            .map_or_else(|_| Value::string(value), Value::Int),
        Value::Float(_) => value
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .map_or_else(|| Value::string(value), Value::Float),
        Value::Bool(_) => value
            .parse::<bool>()
            .map_or_else(|_| Value::string(value), Value::Bool),
        Value::List(_) => Value::list(vec![Value::string(value)]),
        _ => Value::string(value),
    }
}

fn merge_toml(values: &mut HashMap<String, ConfigurationValue>, path: &Path) {
    if let Ok(source) = fs::read_to_string(path) {
        merge_toml_source(values, &source);
    }
}

fn merge_toml_source(values: &mut HashMap<String, ConfigurationValue>, source: &str) {
    if let Ok(document) = source.parse::<toml::Value>() {
        flatten_toml(values, "", &document);
    }
}

fn flatten_toml(
    values: &mut HashMap<String, ConfigurationValue>,
    prefix: &str,
    value: &toml::Value,
) {
    match value {
        toml::Value::Table(entries) => {
            for (name, value) in entries {
                let key = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}.{name}")
                };
                flatten_toml(values, &key, value);
            }
        }
        _ => {
            if let Some(value) = toml_value(value) {
                values.insert(prefix.into(), ConfigurationValue::Value(value));
            }
        }
    }
}

fn toml_value(value: &toml::Value) -> Option<Value> {
    match value {
        toml::Value::String(value) => Some(Value::string(value.as_str())),
        toml::Value::Integer(value) => Some(Value::Int(*value)),
        toml::Value::Float(value) => value.is_finite().then_some(Value::Float(*value)),
        toml::Value::Boolean(value) => Some(Value::Bool(*value)),
        toml::Value::Array(values) => values
            .iter()
            .map(toml_value)
            .collect::<Option<Vec<_>>>()
            .map(Value::list),
        toml::Value::Datetime(_) | toml::Value::Table(_) => None,
    }
}

struct ParsedArguments {
    options: HashMap<String, ConfigurationValue>,
    positional: Vec<String>,
}

fn parse_arguments(arguments: &[String], entry_module: &str) -> ParsedArguments {
    let mut options = HashMap::<String, Vec<String>>::new();
    let mut positional = Vec::new();
    let mut index = 0;
    while let Some(argument) = arguments.get(index) {
        if argument == "--" {
            positional.extend(arguments[index + 1..].iter().cloned());
            break;
        }
        let Some((name, inline)) = option_name(argument) else {
            positional.push(argument.clone());
            index += 1;
            continue;
        };
        let value = if let Some(value) = inline {
            value.into()
        } else if let Some(value) = arguments
            .get(index + 1)
            .filter(|value| !value.starts_with('-'))
        {
            index += 1;
            value.clone()
        } else {
            "true".into()
        };
        let key = if name.contains('.') || entry_module.is_empty() {
            name.into()
        } else {
            format!("{entry_module}.{name}")
        };
        options.entry(key).or_default().push(value);
        index += 1;
    }
    let options = options
        .into_iter()
        .map(|(key, values)| {
            let value = match values.as_slice() {
                [value] => ConfigurationValue::Text(value.clone()),
                _ => ConfigurationValue::TextList(values),
            };
            (key, value)
        })
        .collect();
    ParsedArguments {
        options,
        positional,
    }
}

fn option_name(argument: &str) -> Option<(&str, Option<&str>)> {
    let name = argument
        .strip_prefix("--")
        .or_else(|| argument.strip_prefix('-'))?;
    if name.is_empty() {
        return None;
    }
    let (name, value) = name
        .split_once('=')
        .map_or((name, None), |(name, value)| (name, Some(value)));
    (!name.is_empty()).then_some((name, value))
}
