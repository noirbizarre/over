//! Opt-in, deferred native configuration values.
//!
//! Consumers choose `TypedValue<T>` in their authored schema, then resolve it only
//! when the appropriate rendering context exists. No existing descriptor field
//! opts in automatically. Ordinary textual templates still use `super::render_string`.
//!
//! ```
//! use over::exec::templates::typed::TypedValue;
//! let packages: TypedValue<Vec<String>> =
//!     serde_json::from_str(r#""{{ ['git', 'a package'] }}""#)?;
//! assert_eq!(packages.resolve(&(), "hooks.install[0].packages")?,
//!            vec!["git", "a package"]);
//! # Ok::<(), anyhow::Error>(())
//! ```
//!
//! Only a complete `{{ expression }}` is a typed expression. Conversion never
//! parses strings as numbers, booleans, lists, or another layer of templates.
//! Authored `String` (including optional strings) is literal data, not a textual
//! renderer. Expressions are recognized only for the whole opted-in field, not
//! for individual strings inside literal containers.

use std::collections::BTreeMap;
use std::fmt;

use anyhow::{Result, anyhow};
use minijinja::value::{Serde, ValueKind};
use minijinja::{Environment, Value};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A literal native value or a deferred, complete `{{ expression }}` string.
#[derive(Clone)]
pub enum TypedValue<T> {
    /// An already validated native value, returned unchanged during resolution.
    Literal(T),
    /// A complete authored expression, compiled only during resolution.
    ///
    /// Deserialization selects this variant only for non-textual destinations;
    /// callers constructing it explicitly always request expression evaluation.
    Expression(String),
}

impl<T> fmt::Debug for TypedValue<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Both literals and expressions can contain private configuration inputs.
        f.write_str("TypedValue { .. }")
    }
}

impl<T: Serialize> Serialize for TypedValue<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Literal(value) => value.serialize(serializer),
            Self::Expression(source) => source.serialize(serializer),
        }
    }
}

impl<'de, T: NativeValue> Deserialize<'de> for TypedValue<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if T::EXPRESSIONS
            && value.kind() == ValueKind::String
            && let Some(source) = value.as_str()
            && expression_body(source).is_some()
        {
            return Ok(Self::Expression(source.to_owned()));
        }
        T::convert(value, "value")
            .map(Self::Literal)
            .map_err(serde::de::Error::custom)
    }
}

impl<T: NativeValue> TypedValue<T> {
    /// Resolve with the shared strict environment and a trusted diagnostic field label.
    pub fn resolve(self, context: &impl Serialize, field: &str) -> Result<T> {
        self.resolve_with_env(&super::create_env(), context, field)
    }

    /// Resolve using a caller-owned environment and already-prepared context.
    ///
    /// Prefer `create_env()` so undefined operations fail strictly and debug
    /// snapshots do not retain private inputs. This method does not modify the
    /// supplied environment. `field` must be a trusted label, not evaluated data.
    pub fn resolve_with_env(
        self,
        env: &Environment<'_>,
        context: &impl Serialize,
        field: &str,
    ) -> Result<T> {
        match self {
            Self::Literal(value) => Ok(value),
            Self::Expression(source) => {
                let body = expression_body(&source).ok_or_else(|| {
                    anyhow!("{field}: expected a complete typed template expression")
                })?;
                let value = env
                    .compile_expression(body)
                    .and_then(|expression| expression.eval(Serde(context)))
                    .map_err(|error| {
                        // User functions can place resolved secrets in any underlying error message.
                        anyhow!(
                            "{field}: expected {}; expression failed ({:?}, line {})",
                            std::any::type_name::<T>(),
                            error.kind(),
                            error.line().unwrap_or(0)
                        )
                    })?;
                T::convert(value, field)
            }
        }
    }
}

fn expression_body(source: &str) -> Option<&str> {
    // The expression parser validates the entire interior, including quoted delimiters.
    source.trim().strip_prefix("{{")?.strip_suffix("}}")
}

pub(crate) mod private {
    pub trait Sealed {}
}

/// Supported native destinations: integers, bool, String, Vec, Option, string-key maps,
/// and explicitly implemented crate-owned configuration types.
///
/// This trait is sealed so new destination kinds cannot silently introduce coercion.
pub trait NativeValue: private::Sealed + Sized {
    #[doc(hidden)]
    const EXPRESSIONS: bool = true;

    #[doc(hidden)]
    fn convert(value: Value, field: &str) -> Result<Self>;
}

fn mismatch<T>(field: &str, value: &Value) -> anyhow::Error {
    anyhow!(
        "{field}: expected {}, got {}",
        std::any::type_name::<T>(),
        value.kind()
    )
}

macro_rules! integers {
    ($($ty:ty),* $(,)?) => {$ (
        impl private::Sealed for $ty {}
        impl NativeValue for $ty {
            fn convert(value: Value, field: &str) -> Result<Self> {
                // MiniJinja's integer conversion also accepts bools and integral floats.
                if !value.is_integer() {
                    return Err(mismatch::<Self>(field, &value));
                }
                Self::try_from(value).map_err(|_| anyhow!(
                    "{field}: expected {}, got integer outside supported range", stringify!($ty)
                ))
            }
        }
    )*};
}

integers!(
    i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize
);

impl private::Sealed for bool {}
impl NativeValue for bool {
    fn convert(value: Value, field: &str) -> Result<Self> {
        if value.kind() != ValueKind::Bool {
            return Err(mismatch::<Self>(field, &value));
        }
        bool::try_from(value).map_err(|_| anyhow!("{field}: boolean conversion failed"))
    }
}

impl private::Sealed for String {}
impl NativeValue for String {
    const EXPRESSIONS: bool = false;

    fn convert(value: Value, field: &str) -> Result<Self> {
        // as_str also accepts UTF-8 bytes; authored string destinations require strings.
        if value.kind() != ValueKind::String {
            return Err(mismatch::<Self>(field, &value));
        }
        value
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| mismatch::<Self>(field, &value))
    }
}

impl<T: NativeValue> private::Sealed for Option<T> {}
impl<T: NativeValue> NativeValue for Option<T> {
    const EXPRESSIONS: bool = T::EXPRESSIONS;

    fn convert(value: Value, field: &str) -> Result<Self> {
        // Undefined must not be mistaken for a deliberate null/default suppression.
        if value.is_none() {
            Ok(None)
        } else {
            T::convert(value, field).map(Some)
        }
    }
}

impl<T: NativeValue> private::Sealed for Vec<T> {}
impl<T: NativeValue> NativeValue for Vec<T> {
    fn convert(value: Value, field: &str) -> Result<Self> {
        if !matches!(value.kind(), ValueKind::Seq | ValueKind::Iterable) {
            return Err(mismatch::<Self>(field, &value));
        }
        value
            .try_iter()
            .map_err(|_| anyhow!("{field}: sequence iteration failed"))?
            .checked()
            .enumerate()
            .map(|(index, item)| {
                let location = format!("{field}[{index}]");
                T::convert(
                    item.map_err(|_| anyhow!("{location}: sequence iteration failed"))?,
                    &location,
                )
            })
            .collect()
    }
}

impl<T: NativeValue> private::Sealed for BTreeMap<String, T> {}
impl<T: NativeValue> NativeValue for BTreeMap<String, T> {
    fn convert(value: Value, field: &str) -> Result<Self> {
        if value.kind() != ValueKind::Map {
            return Err(mismatch::<Self>(field, &value));
        }
        let mut result = BTreeMap::new();
        for (index, key) in value
            .try_iter()
            .map_err(|_| anyhow!("{field}: mapping iteration failed"))?
            .checked()
            .enumerate()
        {
            // Evaluated keys can contain secrets, so paths use positional entry labels.
            let location = format!("{field}[entry {index}]");
            let key = key.map_err(|_| anyhow!("{location}: mapping iteration failed"))?;
            let name = String::convert(key.clone(), &format!("{location}.key"))?;
            let item = value
                .get_item(&key)
                .map_err(|_| anyhow!("{location}: mapping lookup failed"))?;
            result.insert(name, T::convert(item, &location)?);
        }
        Ok(result)
    }
}

#[cfg(feature = "schema")]
impl<T: NativeValue + schemars::JsonSchema> schemars::JsonSchema for TypedValue<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        format!("TypedValue_{}", T::schema_name()).into()
    }

    fn schema_id() -> std::borrow::Cow<'static, str> {
        format!("{}<{}>", module_path!(), T::schema_id()).into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let literal = generator.subschema_for::<T>();
        if !T::EXPRESSIONS {
            return literal;
        }
        // JSON Schema recognizes the envelope; MiniJinja validates expression grammar.
        schemars::json_schema!({
            "anyOf": [literal, {
                "type": "string",
                "pattern": r"^\s*\{\{[\s\S]*\}\}\s*$"
            }]
        })
    }
}

#[cfg(test)]
mod tests {
    use minijinja::{Error, ErrorKind, context};
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    fn evaluate<T: NativeValue>(body: &str) -> Result<T> {
        TypedValue::Expression(format!("{{{{ {body} }}}}")).resolve(&(), "settings.value")
    }

    #[test]
    fn authored_values_round_trip_without_evaluating_expressions() {
        for authored in [json!(["a", "{{ missing }}"]), json!(" \n{{ missing }} \t")] {
            let value: TypedValue<Vec<String>> = serde_json::from_value(authored.clone()).unwrap();
            assert_eq!(serde_json::to_value(value).unwrap(), authored);
        }
        for authored in [json!(true), json!(false)] {
            let value: TypedValue<bool> = serde_json::from_value(authored.clone()).unwrap();
            assert_eq!(serde_json::to_value(value).unwrap(), authored);
        }
        let value: TypedValue<Option<i64>> = serde_json::from_value(json!(null)).unwrap();
        assert_eq!(value.resolve(&(), "optional").unwrap(), None);
    }

    #[test]
    fn authored_literals_use_the_same_strict_and_redacted_element_validation() {
        for invalid in [
            json!("SECRET_SENTINEL"),
            json!([1, "SECRET_SENTINEL"]),
            json!(null),
        ] {
            let error = serde_json::from_value::<TypedValue<Vec<i64>>>(invalid).unwrap_err();
            assert!(error.to_string().contains("expected"));
            assert!(!format!("{error:?}").contains("SECRET_SENTINEL"));
        }
        assert!(serde_json::from_value::<TypedValue<bool>>(json!("false")).is_err());
        assert!(serde_json::from_value::<TypedValue<i64>>(json!(1.0)).is_err());
        let literal: TypedValue<BTreeMap<String, Vec<bool>>> =
            serde_json::from_value(json!({"enabled": [true, false]})).unwrap();
        assert_eq!(
            literal.resolve(&(), "mapping").unwrap(),
            BTreeMap::from([("enabled".into(), vec![true, false])])
        );
    }

    #[test]
    fn strings_and_optional_strings_remain_literal_data() {
        let source = "{{ missing }}";
        let value: TypedValue<String> = serde_json::from_value(json!(source)).unwrap();
        assert_eq!(value.resolve(&(), "text").unwrap(), source);
        let value: TypedValue<Option<String>> = serde_json::from_value(json!(source)).unwrap();
        assert_eq!(value.resolve(&(), "text").unwrap().as_deref(), Some(source));
        assert_eq!(
            evaluate::<Vec<String>>("['{{ missing }}']").unwrap(),
            [source]
        );
    }

    #[test]
    fn native_lists_preserve_item_boundaries_order_duplicates_and_nesting() {
        assert!(evaluate::<Vec<String>>("[]").unwrap().is_empty());
        assert_eq!(
            evaluate::<Vec<String>>("['a b', 'a,b', '', 'a b']").unwrap(),
            ["a b", "a,b", "", "a b"]
        );
        assert_eq!(
            evaluate::<Vec<Vec<i64>>>("[[1], [], [2, 3]]").unwrap(),
            vec![vec![1], vec![], vec![2, 3]]
        );
        assert_eq!(evaluate::<Vec<i64>>("[1, 2] | map('int')").unwrap(), [1, 2]);
        assert_eq!(evaluate::<Vec<String>>("['}}']").unwrap(), ["}}"]);
    }

    #[test]
    fn package_aggregation_uses_the_real_shared_environment_without_stringification() {
        let state = json!({"allowOverlays": [
            {"data": {"packages": ["git", "a package"]}},
            {"data": {}},
            {"data": {"packages": []}},
            {"data": {"packages": ["git", "comma,package"]}}
        ]});
        for expression in [
            "{{ allowOverlays | map(attribute='data.packages', default=[]) | sum(start=[]) }}",
            "{{ _.data.collect('packages') }}",
            "{{ allowOverlays | map(attribute='data.packages', default=[]) | flatten }}",
        ] {
            let value: TypedValue<Vec<String>> = serde_json::from_value(json!(expression)).unwrap();
            assert_eq!(
                value.resolve(&state, "packages").unwrap(),
                ["git", "a package", "git", "comma,package"]
            );
        }
    }

    #[rstest]
    #[case("0", 0)]
    #[case("-42", -42)]
    #[case("127", 127)]
    #[case("-128", -128)]
    fn integers_preserve_native_values(#[case] source: &str, #[case] expected: i8) {
        assert_eq!(evaluate::<i8>(source).unwrap(), expected);
    }

    #[rstest]
    #[case("'42'")]
    #[case("42.0")]
    #[case("true")]
    #[case("128")]
    #[case("-129")]
    #[case("none")]
    fn integer_conversion_rejects_coercions_and_overflow(#[case] source: &str) {
        assert!(evaluate::<i8>(source).is_err());
    }

    #[test]
    fn unsigned_and_wide_integer_boundaries_are_checked() {
        assert!(evaluate::<u64>("-1").is_err());
        assert_eq!(evaluate::<u64>("18446744073709551615").unwrap(), u64::MAX);
        assert!(evaluate::<u64>("18446744073709551616").is_err());
        // JSON's default number representation cannot round-trip u128::MAX;
        // a native context exercises the full MiniJinja integer range instead.
        let value: TypedValue<u128> = TypedValue::Expression("{{ maximum }}".into());
        assert_eq!(
            value
                .resolve(&context!(maximum => u128::MAX), "wide")
                .unwrap(),
            u128::MAX
        );
    }

    #[rstest]
    #[case("true", true)]
    #[case("false", false)]
    fn booleans_preserve_native_values(#[case] source: &str, #[case] expected: bool) {
        assert_eq!(evaluate::<bool>(source).unwrap(), expected);
    }

    #[rstest]
    #[case("'true'")]
    #[case("'FALSE'")]
    #[case("'typo'")]
    #[case("1")]
    #[case("0")]
    #[case("[]")]
    #[case("none")]
    fn boolean_conversion_never_uses_truthiness(#[case] source: &str) {
        assert!(evaluate::<bool>(source).is_err());
    }

    #[test]
    fn null_is_optional_but_undefined_is_always_an_error() {
        assert_eq!(evaluate::<Option<i64>>("none").unwrap(), None);
        assert_eq!(evaluate::<Option<i64>>("3").unwrap(), Some(3));
        assert_eq!(
            evaluate::<Vec<Option<bool>>>("[none, false]").unwrap(),
            [None, Some(false)]
        );
        assert!(evaluate::<Option<i64>>("missing").is_err());
        assert!(evaluate::<Vec<Option<i64>>>("[missing]").is_err());
        assert!(evaluate::<BTreeMap<String, Option<i64>>>("{'key': missing}").is_err());
    }

    #[test]
    fn mappings_validate_string_keys_and_nested_destination_types() {
        assert_eq!(
            evaluate::<BTreeMap<String, Vec<i64>>>("{'one': [1], 'empty': []}").unwrap(),
            BTreeMap::from([("one".into(), vec![1]), ("empty".into(), vec![])])
        );
        assert!(evaluate::<BTreeMap<String, bool>>("{1: true}").is_err());
        assert!(evaluate::<BTreeMap<String, bool>>("{'one': 'true'}").is_err());
        assert!(evaluate::<BTreeMap<String, bool>>("[]").is_err());
    }

    #[rstest]
    #[case("'a b,c'")]
    #[case("'[1, 2]'")]
    #[case("{}")]
    #[case("none")]
    #[case("[1, '2']")]
    fn list_conversion_rejects_scalar_and_wrong_element_types(#[case] source: &str) {
        assert!(evaluate::<Vec<i64>>(source).is_err());
    }

    #[rstest]
    #[case("prefix {{ [] }}")]
    #[case("{{ [] }} suffix")]
    #[case("{{ [] }}{{ [] }}")]
    #[case("{{ [] }} trailing {{ [] }}")]
    #[case("{{ }}")]
    #[case("{{ [ }}")]
    #[case("{% if true %}{{ [] }}{% endif %}")]
    fn typed_destinations_reject_everything_except_a_complete_expression(#[case] source: &str) {
        let value = serde_json::from_value::<TypedValue<Vec<i64>>>(json!(source));
        assert!(
            value
                .and_then(|value| value.resolve(&(), "list").map_err(serde::de::Error::custom))
                .is_err()
        );
    }

    #[test]
    fn whitespace_around_a_complete_expression_is_accepted() {
        let value: TypedValue<Vec<i64>> =
            serde_json::from_value(json!(" \n {{ [1] }} \t")).unwrap();
        assert_eq!(value.resolve(&(), "list").unwrap(), [1]);
    }

    #[test]
    fn yaml_and_toml_preserve_literal_and_deferred_field_shapes() {
        #[derive(Deserialize, Serialize)]
        struct Settings {
            packages: TypedValue<Vec<String>>,
            enabled: TypedValue<bool>,
            count: TypedValue<i64>,
        }
        let yaml = "packages: \"{{ ['git'] }}\"\nenabled: false\ncount: 3\n";
        let toml = "packages = \"{{ ['git'] }}\"\nenabled = false\ncount = 3\n";
        let from_yaml: Settings = noyalib::compat::serde_yaml::from_str(yaml).unwrap();
        let from_toml: Settings = toml::from_str(toml).unwrap();
        assert_eq!(
            serde_json::to_value(&from_yaml).unwrap(),
            serde_json::to_value(&from_toml).unwrap()
        );
        for settings in [from_yaml, from_toml] {
            assert_eq!(settings.packages.resolve(&(), "packages").unwrap(), ["git"]);
            assert!(!settings.enabled.resolve(&(), "enabled").unwrap());
            assert_eq!(settings.count.resolve(&(), "count").unwrap(), 3);
        }
    }

    #[test]
    fn nested_failures_identify_field_expected_type_and_actual_kind() {
        let error = evaluate::<Vec<Vec<i64>>>("[[1], ['private']]")
            .unwrap_err()
            .to_string();
        assert!(error.contains("settings.value[1][0]"));
        assert!(error.contains("expected i64"));
        assert!(error.contains("string"));
        assert!(!error.contains("private"));
    }

    #[test]
    fn supplied_environment_capabilities_work_and_failures_are_redacted() {
        let mut env = super::super::create_env();
        env.add_function("answer", || 42);
        let value: TypedValue<i64> = TypedValue::Expression("{{ answer() }}".into());
        assert_eq!(value.resolve_with_env(&env, &(), "answer").unwrap(), 42);
        env.add_function("fail", || -> Result<Value, Error> {
            Err(Error::new(ErrorKind::InvalidOperation, "SECRET_SENTINEL"))
        });
        for expression in [
            "{{ fail() }}",
            "{{ {'SECRET_SENTINEL': 'SECRET_SENTINEL'} }}",
            "{{ SECRET_SENTINEL( }}",
        ] {
            let value: TypedValue<BTreeMap<String, i64>> =
                TypedValue::Expression(expression.into());
            assert!(!format!("{value:?}").contains("SECRET_SENTINEL"));
            let error = value
                .resolve_with_env(&env, &context!(), "settings")
                .unwrap_err();
            assert!(!format!("{error:#} {error:?}").contains("SECRET_SENTINEL"));
            assert!(error.to_string().contains("settings"));
        }
        let literal = TypedValue::Literal("SECRET_SENTINEL");
        assert!(!format!("{literal:?}").contains("SECRET_SENTINEL"));
    }

    #[cfg(feature = "schema")]
    #[test]
    fn schemas_accept_only_native_shapes_or_expression_envelopes() {
        let schema = schemars::schema_for!(TypedValue<Vec<i64>>);
        let schema = serde_json::to_value(schema).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        for valid in [json!([]), json!([1, 2]), json!(" \n{{ values }}\t")] {
            assert!(validator.is_valid(&valid), "{valid}");
        }
        for invalid in [json!(false), json!(["1"]), json!("1,2"), json!(null)] {
            assert!(!validator.is_valid(&invalid), "{invalid}");
        }
        let schema = serde_json::to_value(schemars::schema_for!(TypedValue<Option<bool>>)).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&json!(null)));
        assert!(validator.is_valid(&json!("{{ none }}")));
        assert!(!validator.is_valid(&json!("false")));

        let schema = serde_json::to_value(schemars::schema_for!(
            TypedValue<BTreeMap<String, Vec<bool>>>
        ))
        .unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&json!({"key": [true]})));
        assert!(validator.is_valid(&json!("{{ mapping }}")));
        assert!(!validator.is_valid(&json!({"key": ["true"]})));

        let schema =
            serde_json::to_value(schemars::schema_for!(TypedValue<Option<String>>)).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&json!("literal text")));
        assert!(validator.is_valid(&json!(null)));
        assert!(!validator.is_valid(&json!(true)));
    }
}
