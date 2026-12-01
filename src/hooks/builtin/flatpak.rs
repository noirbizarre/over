//! Scope-aware Flatpak declarations and reference-source installation.

use std::collections::BTreeMap;
use std::io::Write;
use std::time::Duration;

use anyhow::{Result, anyhow, bail, ensure};
use minijinja::{Environment, Value, value::ValueKind};
use serde::{Deserialize, Serialize};

use crate::exec::templates::typed::{NativeValue, TypedValue, private::Sealed};

use super::NativeCommand;

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum FlatpakScope {
    #[default]
    User,
    System,
}

impl FlatpakScope {
    pub(crate) fn flag(self) -> &'static str {
        match self {
            Self::User => "--user",
            Self::System => "--system",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FlatpakRemote {
    #[cfg_attr(feature = "schema", schemars(schema_with = "operand_schema"))]
    pub name: String,
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"^https?://[^\s]+$")))]
    pub url: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum FlatpakPackage {
    Simple(#[cfg_attr(feature = "schema", schemars(schema_with = "operand_schema"))] String),
    Explicit(FlatpakPackageDetails),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(extend("not" = {"required":["remote"],"properties":{"ref":{"pattern":"^https?://"}}})))]
pub struct FlatpakPackageDetails {
    #[cfg_attr(feature = "schema", schemars(schema_with = "operand_schema"))]
    pub r#ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(schema_with = "operand_schema"))]
    pub remote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "FlatpakScope"))]
    pub scope: Option<FlatpakScope>,
}

#[cfg(feature = "schema")]
fn operand_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type":"string", "allOf":[
        {"pattern":r"^[^-\u0000][^\u0000]*$"}, {"pattern":r"\S"}
    ]})
}

pub(super) fn empty_remotes() -> TypedValue<Vec<FlatpakRemote>> {
    TypedValue::Literal(Vec::new())
}

pub(super) fn empty_packages() -> TypedValue<Vec<FlatpakPackage>> {
    TypedValue::Literal(Vec::new())
}

pub(super) fn default_scope() -> TypedValue<FlatpakScope> {
    TypedValue::Literal(FlatpakScope::User)
}

fn operand(value: &str, field: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty() && !value.contains('\0') && !value.starts_with('-'),
        "{field}: operands must be nonempty, contain no NUL and not start with a hyphen"
    );
    Ok(())
}

fn is_url(value: &str) -> bool {
    value.starts_with("https://") || value.starts_with("http://")
}

fn url(value: &str, field: &str) -> Result<()> {
    operand(value, field)?;
    // Validate before remote setup, rather than discovering a malformed later URL after effects.
    let has_host = value
        .parse::<ureq::http::Uri>()
        .ok()
        .is_some_and(|uri| uri.host().is_some_and(|host| !host.is_empty()));
    ensure!(
        is_url(value) && has_host && !value.chars().any(char::is_whitespace),
        "{field}: expected an HTTP or HTTPS URL"
    );
    Ok(())
}

fn object(value: &Value, allowed: &[&str], field: &str) -> Result<()> {
    ensure!(
        value.kind() == ValueKind::Map,
        "{field}: expected an object"
    );
    for key in value
        .try_iter()
        .map_err(|_| anyhow!("{field}: invalid object"))?
    {
        // Unknown authored keys may be secrets; only closed, trusted labels enter diagnostics.
        ensure!(
            key.as_str().is_some_and(|key| allowed.contains(&key)),
            "{field}: unknown field"
        );
    }
    Ok(())
}

fn required(value: &Value, key: &str, field: &str) -> Result<String> {
    let item = value
        .get_attr(key)
        .map_err(|_| anyhow!("{field}.{key}: required string field"))?;
    let text = String::convert(item, &format!("{field}.{key}"))?;
    operand(&text, &format!("{field}.{key}"))?;
    Ok(text)
}

impl Sealed for FlatpakScope {}
impl NativeValue for FlatpakScope {
    fn convert(value: Value, field: &str) -> Result<Self> {
        match value.as_str() {
            Some("user") if value.kind() == ValueKind::String => Ok(Self::User),
            Some("system") if value.kind() == ValueKind::String => Ok(Self::System),
            _ => bail!("{field}: expected user or system"),
        }
    }
}

impl Sealed for FlatpakRemote {}
impl NativeValue for FlatpakRemote {
    fn convert(value: Value, field: &str) -> Result<Self> {
        object(&value, &["name", "url"], field)?;
        let name = required(&value, "name", field)?;
        let source = required(&value, "url", field)?;
        url(&source, &format!("{field}.url"))?;
        Ok(Self { name, url: source })
    }
}

impl Sealed for FlatpakPackage {}
impl NativeValue for FlatpakPackage {
    fn convert(value: Value, field: &str) -> Result<Self> {
        if value.kind() == ValueKind::String {
            let reference = String::convert(value, field)?;
            operand(&reference, field)?;
            return Ok(Self::Simple(reference));
        }
        object(&value, &["ref", "remote", "scope"], field)?;
        let reference = required(&value, "ref", field)?;
        let optional = |key| -> Result<Option<Value>> {
            // A present undefined value is an invalid expression result, not an omitted override.
            for name in value
                .try_iter()
                .map_err(|_| anyhow!("{field}: invalid object"))?
            {
                if name.as_str() == Some(key) {
                    return value
                        .get_attr(key)
                        .map(Some)
                        .map_err(|_| anyhow!("{field}: invalid object"));
                }
            }
            Ok(None)
        };
        let remote = optional("remote")?
            .map(|remote| {
                let text = String::convert(remote, &format!("{field}.remote"))?;
                operand(&text, &format!("{field}.remote"))?;
                Ok::<_, anyhow::Error>(text)
            })
            .transpose()?;
        let scope = optional("scope")?
            .map(|scope| FlatpakScope::convert(scope, &format!("{field}.scope")))
            .transpose()?;
        ensure!(
            !is_url(&reference) || remote.is_none(),
            "{field}: URL reference cannot also specify remote"
        );
        Ok(Self::Explicit(FlatpakPackageDetails {
            r#ref: reference,
            remote,
            scope,
        }))
    }
}

/// Parse fields individually so safe typed-conversion diagnostics survive hook deserialization.
pub(in crate::hooks) fn parse(
    fields: &serde_json::Map<String, serde_json::Value>,
) -> Result<super::Builtin> {
    fn field<T: NativeValue>(
        fields: &serde_json::Map<String, serde_json::Value>,
        name: &str,
        default: TypedValue<T>,
    ) -> Result<TypedValue<T>> {
        match fields.get(name) {
            Some(value) => {
                // Deserialize only our strict native destinations, never a Serde error quoting input.
                let value =
                    Value::deserialize(value).map_err(|_| anyhow!("{name}: invalid value"))?;
                if value.kind() == ValueKind::String
                    && let Some(source) = value.as_str()
                    && source.trim().starts_with("{{")
                    && source.trim().ends_with("}}")
                {
                    return Ok(TypedValue::Expression(source.to_owned()));
                }
                T::convert(value, name).map(TypedValue::Literal)
            }
            None => Ok(default),
        }
    }
    Ok(super::Builtin::Flatpak {
        remotes: field(fields, "remotes", empty_remotes())?,
        packages: field(fields, "packages", empty_packages())?,
        scope: field(fields, "scope", default_scope())?,
    })
}

pub(crate) struct ReferenceRequest {
    pub url: String,
    pub scope: FlatpakScope,
}

pub(in crate::hooks) fn command(args: Vec<String>) -> NativeCommand {
    NativeCommand {
        program: "flatpak",
        args,
        reference: None,
    }
}

pub(super) fn plan(
    remotes: &TypedValue<Vec<FlatpakRemote>>,
    packages: &TypedValue<Vec<FlatpakPackage>>,
    scope: &TypedValue<FlatpakScope>,
    environment: &Environment<'_>,
    state: &impl Serialize,
) -> Result<Vec<NativeCommand>> {
    let remotes = remotes
        .clone()
        .resolve_with_env(environment, state, "remotes")?;
    let packages = packages
        .clone()
        .resolve_with_env(environment, state, "packages")?;
    let default = scope
        .clone()
        .resolve_with_env(environment, state, "scope")?;
    let mut unique = BTreeMap::new();
    let mut sources = Vec::new();
    for (index, remote) in remotes.iter().enumerate() {
        operand(&remote.name, &format!("remotes[{index}].name"))?;
        url(&remote.url, &format!("remotes[{index}].url"))?;
        if let Some(previous) = unique.insert(&remote.name, &remote.url) {
            ensure!(
                previous == &remote.url,
                "remotes[{index}]: remote name conflicts with an earlier declaration"
            );
        } else {
            sources.push(remote);
        }
    }
    let mut scopes = vec![default];
    let mut installs = Vec::new();
    for (index, package) in packages.into_iter().enumerate() {
        let FlatpakPackageDetails {
            r#ref: reference,
            remote,
            scope,
        } = match package {
            FlatpakPackage::Simple(reference) => FlatpakPackageDetails {
                r#ref: reference,
                remote: None,
                scope: None,
            },
            FlatpakPackage::Explicit(details) => details,
        };
        let scope = scope.unwrap_or(default);
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
        operand(&reference, &format!("packages[{index}].ref"))?;
        if let Some(remote) = &remote {
            operand(remote, &format!("packages[{index}].remote"))?;
        }
        let mut args = vec!["install".into(), scope.flag().into(), "--".into()];
        let reference_request = if is_url(&reference) {
            url(&reference, &format!("packages[{index}].ref"))?;
            ensure!(
                remote.is_none(),
                "packages[{index}]: URL reference cannot also specify remote"
            );
            Some(ReferenceRequest {
                url: reference,
                scope,
            })
        } else {
            ensure!(
                !reference.contains("://"),
                "packages[{index}].ref: unsupported reference URL scheme"
            );
            args.extend(remote);
            args.push(reference);
            None
        };
        installs.push(NativeCommand {
            program: "flatpak",
            args,
            reference: reference_request,
        });
    }
    let mut commands = Vec::new();
    for scope in scopes {
        for remote in &sources {
            commands.push(command(vec![
                "remote-add".into(),
                scope.flag().into(),
                "--if-not-exists".into(),
                "--".into(),
                remote.name.clone(),
                remote.url.clone(),
            ]));
        }
    }
    commands.extend(installs);
    Ok(commands)
}

pub(crate) struct Reference {
    pub name: String,
    pub branch: String,
    pub kind: &'static str,
    pub repository: String,
    // Keep the exact downloaded bytes alive until Flatpak finishes consuming them.
    pub file: tempfile::NamedTempFile,
}

fn component(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

impl Reference {
    pub(crate) fn download(source: &str) -> Result<Self> {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .max_redirects(5)
            .build();
        let bytes = ureq::Agent::new_with_config(config)
            .get(source)
            .call()
            .and_then(|mut response| {
                response
                    .body_mut()
                    .with_config()
                    .limit(1024 * 1024)
                    .read_to_vec()
            })
            .map_err(|_| {
                anyhow!(
                    "reference: could not download descriptor; check URL, network and HTTP status"
                )
            })?;
        Self::from_bytes(&bytes)
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| anyhow!("reference: expected UTF-8 descriptor"))?;
        // GLib keyfiles do not strip shell-style quotes; identity escapes are rejected below.
        let document = ini::Ini::load_from_str_opt(
            text,
            ini::ParseOption {
                enabled_quote: false,
                enabled_escape: false,
                ..Default::default()
            },
        )
        .map_err(|_| anyhow!("reference: invalid INI descriptor"))?;
        ensure!(
            document.section_all(Some("Flatpak Ref")).count() == 1,
            "reference: expected exactly one Flatpak Ref section"
        );
        let section = document
            .section(Some("Flatpak Ref"))
            .ok_or_else(|| anyhow!("reference: missing Flatpak Ref section"))?;
        for key in ["Name", "Branch", "Url", "Version", "IsRuntime"] {
            // Ambiguous descriptors must not make Over check a different identity from Flatpak.
            ensure!(
                section.get_all(key).count() <= 1,
                "reference: duplicate identity field"
            );
            ensure!(
                section.get(key).is_none_or(|value| !value.contains('\\')),
                "reference: escaped identity fields are unsupported"
            );
        }
        let name = section
            .get("Name")
            .ok_or_else(|| anyhow!("reference.Name: required"))?;
        // Flatpak's descriptor default is master, unlike the common explicit stable branch.
        let branch = section.get("Branch").unwrap_or("master");
        ensure!(
            section.get("Version").is_none_or(|version| version == "1"),
            "reference.Version: expected version 1"
        );
        ensure!(
            component(name) && name.split('.').count() >= 3,
            "reference.Name: invalid application identifier"
        );
        ensure!(component(branch), "reference.Branch: invalid branch");
        let kind = match section.get("IsRuntime") {
            None | Some("false") => "app",
            Some("true") => "runtime",
            _ => bail!("reference.IsRuntime: expected true or false"),
        };
        let repository = section
            .get("Url")
            .ok_or_else(|| anyhow!("reference.Url: required"))?;
        url(repository, "reference.Url")?;
        let mut file = tempfile::Builder::new()
            .suffix(".flatpakref")
            .tempfile()
            .map_err(|_| anyhow!("reference: could not create temporary descriptor"))?;
        file.write_all(bytes)
            .map_err(|_| anyhow!("reference: could not write temporary descriptor"))?;
        Ok(Self {
            name: name.into(),
            branch: branch.into(),
            kind,
            repository: repository.into(),
            file,
        })
    }

    pub(crate) fn installed_origin<'a>(&self, listing: &'a str, arch: &str) -> Option<&'a str> {
        let reference = format!("{}/{}/{}", self.name, arch, self.branch);
        listing.lines().find_map(|line| {
            let (installed, origin) = line.split_once('\t')?;
            (installed == reference).then_some(origin)
        })
    }

    pub(crate) fn check_origin(&self, remotes: &str, origin: &str) -> Result<()> {
        let source = remotes.lines().find_map(|line| {
            let (name, source) = line.split_once('\t')?;
            (name == origin).then_some(source)
        });
        // OSTree treats a trailing slash as the same repository; never silently change origins.
        ensure!(
            source.is_some_and(
                |source| source.trim_end_matches('/') == self.repository.trim_end_matches('/')
            ),
            "reference: installed ref has a different repository origin"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    fn planned(value: serde_json::Value) -> Result<Vec<NativeCommand>> {
        let backend = parse(value.as_object().unwrap())?;
        backend.plan(&crate::exec::templates::create_env(), &())
    }

    #[test]
    fn remotes_are_deduplicated_in_each_used_scope_before_packages() {
        let commands = planned(json!({
            "remotes":[{"name":"flathub","url":"https://example.org/repo.flatpakrepo?token=x"},
                       {"name":"flathub","url":"https://example.org/repo.flatpakrepo?token=x"}],
            "packages":["org.example.One",{"ref":"org.example.Two","remote":"flathub","scope":"system"},
                        {"ref":"https://example.org/opaque","scope":"user"}]
        })).unwrap();
        assert_eq!(commands.len(), 5);
        assert_eq!(
            commands[0].args,
            [
                "remote-add",
                "--user",
                "--if-not-exists",
                "--",
                "flathub",
                "https://example.org/repo.flatpakrepo?token=x"
            ]
        );
        assert_eq!(commands[1].args[1], "--system");
        assert_eq!(
            commands[2].args,
            ["install", "--user", "--", "org.example.One"]
        );
        assert_eq!(
            commands[3].args,
            ["install", "--system", "--", "flathub", "org.example.Two"]
        );
        assert_eq!(
            commands[4].reference.as_ref().unwrap().url,
            "https://example.org/opaque"
        );
    }

    #[test]
    fn yaml_and_toml_support_mixed_package_forms_and_typed_data_bindings() {
        let yaml = "builtin: flatpak\nscope: system\nremotes:\n  - name: flathub\n    url: https://example.org/repo\npackages:\n  - org.example.One\n  - ref: org.example.Two\n    remote: flathub\n    scope: user\n";
        let toml = "builtin = 'flatpak'\nscope = 'system'\nremotes = [{ name = 'flathub', url = 'https://example.org/repo' }]\npackages = ['org.example.One', { ref = 'org.example.Two', remote = 'flathub', scope = 'user' }]\n";
        let yaml: super::super::Builtin = serde_json::from_value(
            noyalib::compat::serde_yaml::from_str::<serde_json::Value>(yaml).unwrap(),
        )
        .unwrap();
        let toml: super::super::Builtin = toml::from_str(toml).unwrap();
        let env = crate::exec::templates::create_env();
        let expected = yaml.plan(&env, &()).unwrap();
        let actual = toml.plan(&env, &()).unwrap();
        assert_eq!(
            expected
                .iter()
                .map(|command| &command.args)
                .collect::<Vec<_>>(),
            actual
                .iter()
                .map(|command| &command.args)
                .collect::<Vec<_>>()
        );
        let backend = parse(json!({"scope":"{{ data.scope }}", "remotes":"{{ data.remotes }}", "packages":"{{ data.packages }}"}).as_object().unwrap()).unwrap();
        let state = json!({"data":{"scope":"system","remotes":[{"name":"flathub","url":"https://example.org/repo"}],"packages":["org.example.One",{"ref":"org.example.Two","scope":"user","remote":"flathub"}]}});
        assert_eq!(
            backend
                .plan(&env, &state)
                .unwrap()
                .iter()
                .map(|command| &command.args)
                .collect::<Vec<_>>(),
            expected
                .iter()
                .map(|command| &command.args)
                .collect::<Vec<_>>()
        );
    }

    #[rstest]
    #[case(json!({"packages":[{}]}), "packages[0].ref")]
    #[case(json!({"packages":[{"ref":"org.example.App","scope":"SECRET"}]}), "packages[0].scope")]
    #[case(json!({"packages":[{"ref":"org.example.App","SECRET":true}]}), "packages[0]: unknown field")]
    #[case(json!({"packages":[{"ref":"https://example.org/ref","remote":"flathub"}]}), "URL reference cannot also specify remote")]
    #[case(json!({"packages":["--SECRET"]}), "packages[0]")]
    #[case(json!({"scope":null}), "scope")]
    #[case(json!({"packages":null}), "packages")]
    #[case(json!({"remotes":[{"name":"x","url":"SECRET"}]}), "remotes[0].url")]
    #[case(json!({"remotes":[{"name":"x","url":"https://"}]}), "remotes[0].url")]
    #[case(json!({"packages":["https://"]}), "packages[0].ref")]
    #[case(json!({"remotes":[{"name":"x","url":"https://one.org"},{"name":"x","url":"https://two.org"}]}), "conflicts")]
    fn invalid_declarations_identify_the_field_without_exposing_values(
        #[case] input: serde_json::Value,
        #[case] field: &str,
    ) {
        let error = planned(input).err().unwrap().to_string();
        assert!(error.contains(field), "{error}");
        assert!(!error.contains("SECRET"), "{error}");
    }

    #[test]
    fn remote_only_and_empty_declarations_do_not_invent_package_operations() {
        assert!(planned(json!({})).unwrap().is_empty());
        let commands = planned(json!({"scope":"system","remotes":[{"name":"custom","url":"https://example.org/repo"}]})).unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].args[1], "--system");
    }

    #[rstest]
    #[case("scope")]
    #[case("remote")]
    fn explicitly_undefined_package_overrides_fail_instead_of_using_defaults(#[case] field: &str) {
        let expression = format!("{{{{ [dict(ref='org.example.App', {field}=missing)] }}}}");
        let backend = parse(json!({"packages":expression}).as_object().unwrap()).unwrap();
        let error = backend
            .plan(&crate::exec::templates::create_env(), &())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(&format!("packages[0].{field}")), "{error}");
    }

    #[test]
    fn descriptor_identity_comes_from_contents_and_checks_exact_scope_listing_and_origin() {
        let reference = Reference::from_bytes(
            b"[Flatpak Ref]\nName=org.example.App\nUrl=https://example.org/repo/\nBranch=testing\n",
        )
        .unwrap();
        assert_eq!(reference.kind, "app");
        let listing = "org.example.App/aarch64/testing\twrong-arch\norg.example.App/x86_64/stable\twrong-branch\norg.example.App/x86_64/testing\tcustom\n";
        assert_eq!(
            reference.installed_origin(listing, "x86_64"),
            Some("custom")
        );
        reference
            .check_origin("custom\thttps://example.org/repo\n", "custom")
            .unwrap();
        assert!(
            reference
                .check_origin("custom\thttps://other.org/repo\n", "custom")
                .is_err()
        );
        let runtime = Reference::from_bytes(b"[Flatpak Ref]\nName=org.example.Platform\nUrl=https://example.org/repo\nIsRuntime=true\n").unwrap();
        assert_eq!(runtime.kind, "runtime");
        assert_eq!(runtime.branch, "master");
    }

    #[rstest]
    #[case(b"[Other]\nName=org.example.App\n".as_slice())]
    #[case(b"[Flatpak Ref]\nName=SECRET\nUrl=https://example.org\n".as_slice())]
    #[case(b"[Flatpak Ref]\nName=org.example.App\nUrl=SECRET\n".as_slice())]
    #[case(b"[Flatpak Ref]\nName=org.example.App\nUrl=https://example.org\nIsRuntime=SECRET\n".as_slice())]
    fn malformed_descriptors_fail_without_exposing_their_contents(#[case] bytes: &[u8]) {
        let error = Reference::from_bytes(bytes).err().unwrap().to_string();
        assert!(!error.contains("SECRET"));
    }
}
