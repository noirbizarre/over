use minijinja::{Environment, Error, ErrorKind, State, Value, context, value::ValueKind};

pub(super) fn register(env: &mut Environment<'_>) {
    env.add_global(
        "_",
        context! {
            data => context! { collect => Value::from_function(collect) },
            shell => context! {
                quote => Value::from_function(quote),
                args => Value::from_function(args),
            },
        },
    );
    env.add_filter("flatten", flatten);
}

fn defined(value: &Value) -> Result<(), Error> {
    if value.is_undefined() {
        return Err(Error::from(ErrorKind::UndefinedError));
    }
    Ok(())
}

fn sequence(value: &Value) -> Result<minijinja::value::ValueIter, Error> {
    defined(value)?;
    // Maps and strings are iterable too, but treating them as lists loses argument boundaries.
    if !matches!(value.kind(), ValueKind::Seq | ValueKind::Iterable) {
        return Err(Error::new(
            ErrorKind::InvalidOperation,
            "expected a sequence",
        ));
    }
    value.try_iter()
}

fn collect(state: &State<'_, '_>, key: Value) -> Result<Value, Error> {
    defined(&key)?;
    if key.as_str().is_none() {
        return Err(Error::new(
            ErrorKind::InvalidOperation,
            "expected a string key",
        ));
    }
    // The render snapshot already encodes selection, ordering, and --no-uses.
    let overlays = state.lookup("allowOverlays").unwrap_or(Value::UNDEFINED);
    let mut result = Vec::new();
    for overlay in sequence(&overlays)?.checked() {
        let data = overlay?.get_attr("data")?;
        if data.is_undefined() || data.is_none() {
            continue;
        }
        let contribution = data.get_item(&key)?;
        if contribution.is_undefined() || contribution.is_none() {
            continue;
        }
        for item in sequence(&contribution)?.checked() {
            let item = item?;
            defined(&item)?;
            result.push(item);
        }
    }
    Ok(Value::from(result))
}

fn quote(value: Value) -> Result<String, Error> {
    defined(&value)?;
    // String argument conversion would silently accept numbers and other unintended values.
    let text = value.as_str().ok_or_else(|| {
        Error::new(
            ErrorKind::InvalidOperation,
            "expected a string shell argument",
        )
    })?;
    if text.contains('\0') {
        return Err(Error::new(
            ErrorKind::InvalidOperation,
            "shell arguments cannot contain NUL",
        ));
    }
    Ok(shell_quote(text))
}

/// Callers validate NUL before constructing a process or an elevated script.
pub(crate) fn shell_quote(text: &str) -> String {
    // Closing the single-quoted segment is the only way to include a literal single quote in sh.
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn args(values: Value) -> Result<String, Error> {
    sequence(&values)?
        .checked()
        .map(|value| quote(value?))
        .collect::<Result<Vec<_>, _>>()
        .map(|arguments| arguments.join(" "))
}

fn flatten(value: Value) -> Result<Value, Error> {
    let mut result = Vec::new();
    for item in sequence(&value)?.checked() {
        let item = item?;
        defined(&item)?;
        if matches!(item.kind(), ValueKind::Seq | ValueKind::Iterable) {
            for nested in sequence(&item)?.checked() {
                let nested = nested?;
                defined(&nested)?;
                result.push(nested);
            }
        } else {
            result.push(item);
        }
    }
    Ok(Value::from(result))
}

#[cfg(test)]
mod tests {
    use minijinja::{ErrorKind, Value, context, value::ValueKind};
    use rstest::rstest;

    use crate::exec::templates::create_env;

    use super::{args, quote};

    #[rstest]
    #[case("[]", "[]")]
    #[case("[1, 2, 1]", "[1, 2, 1]")]
    #[case("[[1, [2]], [], [3]]", "[1, [2], 3]")]
    #[case(
        "['ab', {'x': 1}, none, [none, 'cd']]",
        "['ab', {'x': 1}, None, None, 'cd']"
    )]
    #[case("[range(3), [3]]", "[0, 1, 2, 3]")]
    #[case("range(3)", "[0, 1, 2]")]
    fn flatten_removes_exactly_one_level_and_preserves_other_values(
        #[case] input: &str,
        #[case] expected: &str,
    ) {
        assert_eq!(
            create_env()
                .render_str(&format!("{{{{ {input} | flatten }}}}"), ())
                .unwrap(),
            expected
        );
    }

    #[rstest]
    #[case("missing | flatten")]
    #[case("[missing] | flatten")]
    #[case("[[missing]] | flatten")]
    #[case("'abc' | flatten")]
    #[case("{} | flatten")]
    #[case("none | flatten")]
    #[case("1 | flatten")]
    #[case("_.shell.quote(missing)")]
    #[case("_.shell.quote(42)")]
    #[case("_.shell.quote(true)")]
    #[case("_.shell.quote(none)")]
    #[case("_.shell.quote([])")]
    #[case("_.shell.quote({})")]
    #[case("_.shell.args('abc')")]
    #[case("_.shell.args({})")]
    #[case("_.shell.args(none)")]
    #[case("_.shell.args(1)")]
    #[case("_.shell.args(missing)")]
    #[case("_.shell.args([missing])")]
    #[case("_.shell.args([42])")]
    #[case("_.shell.args([true])")]
    #[case("_.shell.args([none])")]
    #[case("_.shell.args([[]])")]
    #[case("_.shell.args([{}])")]
    #[case("_.data.collect('packages')")]
    fn invalid_helper_inputs_fail_instead_of_being_coerced(#[case] expression: &str) {
        assert!(
            create_env()
                .render_str(&format!("{{{{ {expression} }}}}"), ())
                .is_err()
        );
    }

    #[rstest]
    #[case(Value::from("nul\0sentinel"))]
    #[case(Value::from(vec!["nul\0sentinel"]))]
    fn shell_errors_do_not_disclose_invalid_argument_values(#[case] value: Value) {
        let error = if value.kind() == ValueKind::String {
            quote(value).unwrap_err()
        } else {
            args(value).unwrap_err()
        };
        assert!(!error.to_string().contains("sentinel"));
    }

    #[test]
    fn collection_preserves_order_and_literal_keys_without_deduplicating() {
        let overlays = serde_json::json!([
            {"data": {"a.b": ["first", ["nested"], null]}},
            {"data": {}}, {"data": {"a.b": null}},
            {"data": {"a.b": []}}, {"data": {"a.b": ["last", "first"]}}
        ]);
        assert_eq!(
            create_env()
                .render_str(
                    "{{ _.data.collect('a.b') }}",
                    context! {allowOverlays => minijinja::value::Serde(&overlays)}
                )
                .unwrap(),
            "['first', ['nested'], None, 'last', 'first']"
        );
    }

    #[rstest]
    #[case("[]", "[]")]
    #[case("[{'data': {}}]", "[]")]
    #[case("[{'data': {'packages': none}}]", "[]")]
    fn collection_without_contributions_returns_an_empty_list(
        #[case] overlays: &str,
        #[case] expected: &str,
    ) {
        assert_eq!(
            create_env()
                .render_str(
                    &format!(
                        "{{% set allowOverlays = {overlays} %}}{{{{ _.data.collect('packages') }}}}"
                    ),
                    ()
                )
                .unwrap(),
            expected
        );
    }

    #[rstest]
    #[case("'invalid'")]
    #[case("42")]
    #[case("true")]
    #[case("{}")]
    fn collection_rejects_non_list_contributions(#[case] contribution: &str) {
        let template = format!(
            "{{% set allowOverlays = [{{'data': {{'packages': {contribution}}}}}] %}}{{{{ _.data.collect('packages') }}}}"
        );
        assert!(create_env().render_str(&template, ()).is_err());
    }

    #[rstest]
    #[case("missing", ErrorKind::UndefinedError)]
    #[case("42", ErrorKind::InvalidOperation)]
    #[case("none", ErrorKind::InvalidOperation)]
    fn collection_requires_a_defined_string_key(#[case] key: &str, #[case] kind: ErrorKind) {
        let error = create_env()
            .render_str(
                &format!("{{% set allowOverlays = [] %}}{{{{ _.data.collect({key}) }}}}"),
                (),
            )
            .unwrap_err();
        assert_eq!(error.kind(), kind);
    }

    #[test]
    fn collected_arguments_can_be_explicitly_deduplicated_before_quoting() {
        assert_eq!(create_env().render_str(
            "{% set allowOverlays = [{'data': {'packages': ['a b', 'c', 'a b']}}] %}{{ _.shell.args(_.data.collect('packages') | unique) }}", ()
        ).unwrap(), "'a b' 'c'");
    }

    #[test]
    fn helpers_compose_and_preserve_empty_shell_arguments() {
        assert_eq!(
            create_env()
                .render_str("{{ _.shell.args([['a b'], [], ['']] | flatten) }}", ())
                .unwrap(),
            "'a b' ''"
        );
        assert_eq!(args(Value::from(Vec::<String>::new())).unwrap(), "");
        assert_eq!(quote(Value::from("it's")).unwrap(), "'it'\\''s'");
    }

    #[cfg(unix)]
    #[test]
    fn shell_quoting_round_trips_arguments_without_executing_their_contents() {
        let values = [
            "",
            "a b",
            "it's",
            "\\",
            "$(exit 31)",
            "`exit 32`",
            "; exit 33",
            "*?[abc]",
            "line\nbreak",
            "é 🦀",
        ];
        let rendered = create_env()
            .render_str(
                "printf '%s\\0' {{ _.shell.args(values) }}",
                context! {values => values},
            )
            .unwrap();
        let output = std::process::Command::new("sh")
            .args(["-c", &rendered])
            .output()
            .unwrap();
        assert!(output.status.success());
        let expected: Vec<u8> = values
            .iter()
            .flat_map(|value| value.bytes().chain([0]))
            .collect();
        assert_eq!(output.stdout, expected);
    }
}
