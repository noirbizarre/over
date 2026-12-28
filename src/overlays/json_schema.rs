//! Editor schemas describe authored descriptors rather than resolved overlays.

use std::collections::BTreeMap;

use schemars::{JsonSchema, Schema, SchemaGenerator, generate::SchemaSettings, json_schema};
use serde_json::Value;

use crate::actions::git::config::AllGitForms;
use crate::hooks::Hooks;

use super::repository::RootConfig;
use super::{FileMode, MaterializationKind, Permissions, Rule};

// Keep existing public imports working while CLI generation avoids the optional schema feature.
pub use super::{CONFIG_SCHEMA_URL, OVERLAY_SCHEMA_URL};

// Resolved Overlay requires injected paths and defaults; those are not authored requirements.
#[expect(
    dead_code,
    reason = "these adapters are used only by the schema derive"
)]
#[derive(JsonSchema)]
#[schemars(deny_unknown_fields)]
struct OverlayDescriptor {
    /// Document-local editor schema association; ignored by Over and never inherited.
    #[schemars(
        rename = "$schema",
        default,
        with = "String",
        skip_serializing_if = "Option::is_none"
    )]
    schema: Option<String>,
    /// Human-readable description of this overlay.
    description: Option<String>,
    /// Source branch a virtual checkout tracks until `over switch` chooses one.
    #[schemars(default, with = "String", skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    /// Consumer-owned metadata; nested values are not interpreted by Over.
    #[schemars(
        default,
        with = "BTreeMap<String, Value>",
        skip_serializing_if = "Option::is_none"
    )]
    data: Option<BTreeMap<String, Value>>,
    /// Local host defaults, overridden by the configured host overlay's own host mapping.
    #[schemars(
        default,
        with = "BTreeMap<String, Value>",
        skip_serializing_if = "Option::is_none"
    )]
    host: Option<BTreeMap<String, Value>>,
    /// Destination directory. Omit to inherit the ancestor's target (default: ~).
    #[schemars(default, with = "String", skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    /// Compose these repository-relative overlay names in declaration order.
    uses: Option<Vec<String>>,
    /// Source patterns excluded from materialization; a string or a list.
    #[schemars(
        default,
        with = "StringOrList",
        skip_serializing_if = "Option::is_none"
    )]
    exclude: Option<StringOrList>,
    /// Clone one repository or map destination paths to repository declarations.
    git: Option<AllGitForms>,
    /// Git configuration import/diff exclusions, additive through inheritance.
    git_config: Option<crate::git_config::Policy>,
    /// Default materialization strategy for this scope.
    #[schemars(
        default,
        with = "MaterializationKind",
        skip_serializing_if = "Option::is_none"
    )]
    mode: Option<MaterializationKind>,
    /// Octal mode, or an object with mode, owner and group, for managed destinations.
    #[schemars(default, with = "Permissions", skip_serializing_if = "Option::is_none")]
    permissions: Option<Permissions>,
    #[schemars(default, with = "bool", skip_serializing_if = "Option::is_none")]
    sudo: Option<bool>,
    /// Ordered declaration-relative policy overrides.
    #[schemars(default, with = "Vec<Rule>", skip_serializing_if = "Option::is_none")]
    rules: Option<Vec<Rule>>,
    /// Local lifecycle commands. Hooks never inherit; post-clone, post-init and
    /// post-install only execute when declared in the repository-root descriptor.
    #[schemars(default, with = "Hooks", skip_serializing_if = "Option::is_none")]
    hooks: Option<Hooks>,
}

#[expect(
    dead_code,
    reason = "these adapters are used only by the schema derive"
)]
#[derive(JsonSchema)]
#[schemars(deny_unknown_fields)]
struct RootDescriptor {
    #[schemars(flatten)]
    policy: OverlayDescriptor,
    // Reuse the loader's root preferences so new settings also reach the published schema.
    #[schemars(flatten)]
    preferences: RootConfig,
}

#[expect(
    dead_code,
    reason = "these adapters are used only by the schema derive"
)]
#[derive(JsonSchema)]
#[serde(untagged)]
enum StringOrList {
    String(String),
    List(Vec<String>),
}

/// Generate both standalone draft-07 schemas, with no network-dependent references.
pub fn schemas() -> [(&'static str, Schema); 2] {
    [
        (
            "config.json",
            document::<RootDescriptor>(CONFIG_SCHEMA_URL, "Over repository configuration"),
        ),
        (
            "overlay.json",
            document::<OverlayDescriptor>(OVERLAY_SCHEMA_URL, "Over overlay configuration"),
        ),
    ]
}

fn document<T: JsonSchema>(id: &str, title: &str) -> Schema {
    let mut schema = SchemaSettings::draft07()
        .into_generator()
        .into_root_schema_for::<T>();
    schema.insert("$id".into(), id.into());
    schema.insert("title".into(), title.into());
    schema.insert("description".into(), "Configuration for Over. Filesystem, inheritance, and template validation is performed by over lint and runtime commands.".into());
    schema
}

pub(crate) fn file_mode(_: &mut SchemaGenerator) -> Schema {
    // Match the u32 parser's range while permitting leading zeroes, its optional plus sign,
    // and the repeated prefixes removed by trim_start_matches in FileMode::parse.
    json_schema!({"type": "string", "pattern": r"^(0o)*\+?0*([0-7]{1,10}|[0-3][0-7]{10})$"})
}

pub(crate) fn permissions(generator: &mut SchemaGenerator) -> Schema {
    let mode = generator.subschema_for::<FileMode>();
    let identity = json_schema!({"anyOf": [
        {"type": "integer", "minimum": 0, "maximum": 4294967294_u64},
        {"type": "string", "pattern": r"^[^\u0000]*[^\s\u0000][^\u0000]*$", "not": {"pattern": "^[0-9]+$"}},
        {"type": "string", "pattern": "^0*([0-9]{1,9}|[0-3][0-9]{9}|4[01][0-9]{8}|42[0-8][0-9]{7}|429[0-3][0-9]{6}|4294[0-8][0-9]{5}|42949[0-5][0-9]{4}|429496[0-6][0-9]{3}|4294967[01][0-9]{2}|42949672[0-8][0-9]|429496729[0-4])$"}
    ]});
    json_schema!({"anyOf": [mode.clone(), {
        "type": "object", "additionalProperties": false,
        "properties": {"mode": mode, "owner": identity.clone(), "group": identity},
        "anyOf": [{"required": ["mode"]}, {"required": ["owner"]}, {"required": ["group"]}]
    }]})
}

pub(crate) fn git_config(_: &mut SchemaGenerator) -> Schema {
    let leaf = serde_json::json!({"anyOf": [
        {"type": "string"}, {"type": "array", "items": {"type": "string"}, "minItems": 1}
    ]});
    let mut value = leaf.clone();
    // The custom loader flattens up to three levels; deeper objects would fail at runtime.
    for _ in 0..2 {
        value = serde_json::json!({"anyOf": [
            leaf, {"type": "object", "additionalProperties": value}
        ]});
    }
    json_schema!({"type": "object", "additionalProperties": value})
}

#[derive(JsonSchema)]
#[schemars(with = "String", extend("pattern" = r"^[^\u0000]*[^\s\u0000][^\u0000]*$"))]
pub(crate) struct HookCommand;

pub(crate) fn hook_env(_: &mut SchemaGenerator) -> Schema {
    // Mirror the recursion guards without making consumer environment names a closed namespace.
    let reserved: Vec<_> = crate::hooks::RESERVED_ENV
        .iter()
        .map(|name| {
            let insensitive: String = name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphabetic() {
                        format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase())
                    } else {
                        c.to_string()
                    }
                })
                .collect();
            serde_json::json!({"pattern": format!("^{insensitive}$")})
        })
        .collect();
    json_schema!({
        "type": "object",
        "propertyNames": {"minLength": 1, "pattern": r"^[^=\u0000]+$", "not": {"anyOf": reserved}},
        "additionalProperties": {"type": "string", "pattern": r"^[^\u0000]*$"}
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::LazyLock;

    use noyalib::compat::serde_yaml;
    use pretty_assertions::assert_eq;
    use rstest::rstest;
    use serde_json::json;

    use super::*;
    use crate::overlays::{Repository, schema};

    static DOCUMENTS: LazyLock<BTreeMap<&str, Value>> = LazyLock::new(|| {
        schemas()
            .into_iter()
            .map(|(name, schema)| (name, serde_json::to_value(schema).unwrap()))
            .collect()
    });
    static VALIDATORS: LazyLock<BTreeMap<&str, jsonschema::Validator>> = LazyLock::new(|| {
        DOCUMENTS
            .iter()
            .map(|(name, schema)| (*name, jsonschema::validator_for(schema).unwrap()))
            .collect()
    });

    fn properties(value: &Value) -> BTreeSet<&str> {
        value["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn generated_schemas_conform_to_the_json_schema_metaschema() {
        for (_, schema) in schemas() {
            let value = serde_json::to_value(&schema).unwrap();
            jsonschema::meta::validate(&value).unwrap();
        }
    }

    #[test]
    fn builtin_schema_properties_match_each_managers_runtime_fields() {
        let root = &DOCUMENTS["config.json"];
        let variants = root["definitions"]["BuiltinHookDefinition"]["oneOf"]
            .as_array()
            .unwrap();
        assert_eq!(variants.len(), 9);
        for variant in variants {
            let name = variant["properties"]["builtin"]["const"].as_str().unwrap();
            let expected = match name {
                "homebrew" => schema::HOMEBREW_HOOK_FIELDS,
                "flatpak" => schema::FLATPAK_HOOK_FIELDS,
                _ => schema::BUILTIN_HOOK_FIELDS,
            };
            assert_eq!(properties(variant), expected.iter().copied().collect());
            assert_eq!(variant["additionalProperties"], false);
            if name == "flatpak" {
                continue;
            }
            let authored_options = &variant["properties"]["options"];
            let options = authored_options
                .get("$ref")
                .or_else(|| authored_options.pointer("/allOf/0/$ref"))
                .and_then(Value::as_str)
                .map(|reference| root.pointer(reference.strip_prefix('#').unwrap()).unwrap())
                .unwrap_or(authored_options);
            assert_eq!(
                properties(options),
                crate::hooks::builtin::Builtin::option_fields(name)
                    .iter()
                    .copied()
                    .collect()
            );
            assert_eq!(options["additionalProperties"], false);
        }
    }

    #[test]
    fn schemas_accept_builtins_in_every_event_and_reject_ambiguous_or_malformed_shapes() {
        for validator in VALIDATORS.values() {
            for &event in schema::EVENTS {
                for name in [
                    "apt", "homebrew", "pacman", "paru", "yay", "dnf", "apk", "winget", "flatpak",
                ] {
                    for packages in [json!(["git"]), json!("{{ data.packages }}")] {
                        let value = json!({"hooks":{event:[{"builtin":name,"packages":packages,"sudo":false}]}});
                        assert!(
                            validator.is_valid(&value),
                            "{value}: {:?}",
                            validator.iter_errors(&value).collect::<Vec<_>>()
                        );
                    }
                }
            }
            for entry in [
                json!({"builtin":"unknown"}),
                json!({"builtin":"apt","command":"true"}),
                json!({"builtin":"apt","packages":null}),
                json!({"builtin":"apt","packages":[42]}),
                json!({"builtin":"apt","packages":[""]}),
                json!({"builtin":"apt","packages":["  "]}),
                json!({"builtin":"apt","packages":["--option"]}),
                json!({"builtin":"apt","packages":["nul\0value"]}),
                json!({"builtin":"apt","sudo":null}),
                json!({"builtin":"apt","options":{"skip_review":true}}),
                json!({"builtin":"apt","casks":[]}),
            ] {
                assert!(!validator.is_valid(&json!({"hooks":{"install":[entry]}})));
            }
        }
    }

    #[test]
    fn flatpak_schemas_accept_package_unions_and_reject_invalid_nested_declarations() {
        for validator in VALIDATORS.values() {
            for entry in [
                json!({"builtin":"flatpak","scope":"user","remotes":[{"name":"flathub","url":"https://dl.flathub.org/repo/flathub.flatpakrepo"}],"packages":["org.mozilla.firefox",{"ref":"org.gimp.GIMP","remote":"flathub","scope":"system"},"https://example.org/app.flatpakref"]}),
                json!({"builtin":"flatpak","scope":"{{ data.flatpak.scope }}","remotes":"{{ data.flatpak.remotes }}","packages":"{{ data.flatpak.packages }}"}),
            ] {
                let value = json!({"hooks":{"install":[entry]}});
                assert!(
                    validator.is_valid(&value),
                    "{:?}",
                    validator.iter_errors(&value).collect::<Vec<_>>()
                );
            }
            for entry in [
                json!({"builtin":"flatpak","scope":"invalid"}),
                json!({"builtin":"flatpak","packages":[{"remote":"flathub"}]}),
                json!({"builtin":"flatpak","packages":[{"ref":"org.example.App","scope":"invalid"}]}),
                json!({"builtin":"flatpak","packages":[{"ref":"org.example.App","unknown":true}]}),
                json!({"builtin":"flatpak","packages":[""]}),
                json!({"builtin":"flatpak","packages":["--option"]}),
                json!({"builtin":"flatpak","remotes":[{"name":"flathub"}]}),
            ] {
                assert!(!validator.is_valid(&json!({"hooks":{"install":[entry]}})));
            }
        }
    }

    #[test]
    fn documented_properties_match_runtime_recognized_keys_at_every_closed_location() {
        let root = &DOCUMENTS["config.json"];
        let child = &DOCUMENTS["overlay.json"];
        let root_only = [
            "crypt",
            "secrets",
            "format",
            "repository",
            "sync",
            "host_overlay",
            "apply",
            "overlays",
        ];
        assert_eq!(
            properties(root),
            schema::OVERLAY_KEYS.iter().copied().collect()
        );
        assert_eq!(
            properties(child),
            schema::OVERLAY_KEYS
                .iter()
                .copied()
                .filter(|key| !root_only.contains(key))
                .collect()
        );
        for (pointer, expected) in [
            ("/definitions/Hooks", schema::EVENTS),
            ("/definitions/HookDefinition", schema::HOOK_FIELDS),
            ("/definitions/SyncConfig", schema::SYNC_FIELDS),
            ("/definitions/ApplyConfig", schema::APPLY_FIELDS),
            ("/definitions/SecretsConfig", schema::SECRETS_FIELDS),
            ("/definitions/CryptConfig", schema::SECRETS_FIELDS),
            (
                "/definitions/AccessCommitMessages",
                schema::CRYPT_MESSAGE_FIELDS,
            ),
            ("/definitions/CommitMessages", schema::COMMIT_MESSAGE_FIELDS),
            ("/definitions/Rule", schema::RULE_FIELDS),
            (
                "/definitions/WorktreeEntry/anyOf/1",
                schema::WORKTREE_FIELDS,
            ),
            ("/definitions/GitRepoConfig/anyOf/1", schema::REPO_FIELDS),
        ] {
            let definition = root.pointer(pointer).unwrap();
            assert_eq!(
                properties(definition),
                expected.iter().copied().collect(),
                "{pointer}"
            );
            assert_eq!(definition["additionalProperties"], false, "{pointer}");
        }
        assert_eq!(root["additionalProperties"], false);
        assert_eq!(child["additionalProperties"], false);
    }

    #[rstest]
    #[case(json!({}))]
    #[case(json!({"sudo":true}))]
    #[case(json!({"sudo":false}))]
    #[case(json!({"permissions":{"mode":"0600","owner":"root","group":0}}))]
    #[case(json!({"permissions":{"owner":"0004294967294"}}))]
    #[case(json!({"rules":[{"path":"config","sudo":false}]}))]
    #[case(json!({"permissions":"0644","rules":[{"path":"config","permissions":{"owner":123}}]}))]
    #[case(json!({"hooks":{"post-apply":[{"command":"true","sudo":true}]}}))]
    #[case(json!({"$schema": CONFIG_SCHEMA_URL}))]
    #[case(json!({"$schema": OVERLAY_SCHEMA_URL}))]
    #[case(json!({"target":"~", "description":"Editor", "uses":["base"]}))]
    #[case(json!({"exclude":"*.tmp"}))]
    #[case(json!({"exclude":["*.tmp", "cache"]}))]
    #[case(json!({"data":{"custom":{"nested":[null, true, 1, "text"]}}}))]
    #[case(json!({"host":{"custom":{"nested":[null, true, 1, "text"]}}}))]
    #[case(json!({"rules":[{"path":"config","target":"~/.config"}]}))]
    #[case(json!({"mode":"checkout", "permissions":"0o600", "rules":[{"path":"config", "permissions":"0644"}]}))]
    #[case(json!({"rules":[{"path":"apps/*", "mode":"symlink-directory"}]}))]
    #[case(json!({"rules":[{"path":"config/*.pub", "permissions":"0666"}]}))]
    #[case(json!({"rules":[{"path":"config", "target":"~/settings", "mode":"checkout", "permissions":"0600"}]}))]
    #[case(json!({"rules":[{"path":"config", "mode":null, "permissions":"644"}]}))]
    #[case(json!({"rules":[{"path":"**/*.jinja", "template":true, "strip_extension":true}]}))]
    #[case(json!({"rules":[{"path":"config", "template":false}]}))]
    #[case(json!({"rules":[{"path":"config", "strip_extension":false}]}))]
    #[case(json!({"git":"git@example.com:repo.git"}))]
    #[case(json!({"git_config":{"ignore":["worktrunk.*"]}, "git":{"url":"../source", "config_ignore":["marker.*"], "config":{"wipe.command":["one", "one", "two"]}}}))]
    #[case(json!({"git":{"url":"../source", "branch":"main"}}))]
    #[case(json!({"git":{"vendor":"../source", "other":{"url":"https://example.com/r.git"}}}))]
    #[case(json!({"git":{"url":"../source", "worktrees":{"dev":"main", "test":{"branch":"test", "config":{"user.email":"me@example.com"}}}}}))]
    #[case(json!({"git":{"url":"../source", "config":{"user":{"email":"me@example.com"}, "remote":{"origin":{"fetch":"refs/*"}}}, "remotes":{"backup":{"url":"../backup", "custom":"value"}, "short":"../short"}}}))]
    #[case(json!({"hooks":{"install":["echo hello", {"command":"echo world", "env":{"CUSTOM":"value"}, "cwd":"~", "when":"{{ true }}"}], "post-apply":[]}}))]
    fn supported_authored_shapes_are_valid_in_both_scopes(#[case] value: Value) {
        for validator in VALIDATORS.values() {
            assert!(
                validator.is_valid(&value),
                "{:?}",
                validator.iter_errors(&value).collect::<Vec<_>>()
            );
        }
    }

    #[rstest]
    #[case(json!({"format":"yaml"}))]
    #[case(json!({"crypt":{"commit_messages":{"user_add":"chore: enroll {{ user }}"}}}))]
    #[case(json!({"secrets":{"commit_messages":{"add":"chore: added {{ name }}"}}}))]
    #[case(json!({"secrets":{"commit_messages":{"rename":"chore: {{ old_name }} -> {{ new_name }}"}}}))]
    #[case(json!({"repository":"git@example.com:dotfiles.git"}))]
    #[case(json!({"sync":{"pull":true}}))]
    #[case(json!({"sync":{"default_to_host":true}}))]
    #[case(json!({"host_overlay":"hosts/laptop"}))]
    #[case(json!({"apply":{}}))]
    #[case(json!({"apply":{"default_to_host":true}}))]
    #[case(json!({"apply":{"default_to_host":false}}))]
    #[case(json!({"overlays":["apps/*", "hosts/laptop"]}))]
    #[case(json!({"overlays":[]}))]
    fn repository_preferences_are_valid_only_at_the_root(#[case] value: Value) {
        assert!(VALIDATORS["config.json"].is_valid(&value));
        assert!(!VALIDATORS["overlay.json"].is_valid(&value));
    }

    #[rstest]
    #[case(json!({"name":"injected"}))]
    #[case(json!({"crypt":{"commit_messages":{"key_add":42}}}))]
    #[case(json!({"secrets":{"commit_messages":{"add":42}}}))]
    #[case(json!({"secrets":{"commit_messages":{"rename":42}}}))]
    #[case(json!({"secrets":{"commit_messages":{"unknown":"message"}}}))]
    #[case(json!({"root":"/injected"}))]
    #[case(json!({"scopes":[]}))]
    #[case(json!({"unknown":"~"}))]
    #[case(json!({"git_config":{"ignore":"worktrunk.*"}}))]
    #[case(json!({"git_config":{"unknown":[]}}))]
    #[case(json!({"git":{"url":"../source", "config_ignore":"marker.*"}}))]
    #[case(json!({"git":{"url":"../source", "config":{"wipe.command":[]}}}))]
    #[case(json!({"git":{"url":"../source", "config":{"wipe.command":[true]}}}))]
    #[case(json!({"default_overlay":"old"}))]
    #[case(json!({"host_overlay": ["host"]}))]
    #[case(json!({"apply":true}))]
    #[case(json!({"apply":{"default_to_host":"true"}}))]
    #[case(json!({"apply":{"unknown":true}}))]
    #[case(json!({"sync":{"default_to_host":"true"}}))]
    #[case(json!({"sync":{"default_to_host":1}}))]
    #[case(json!({"apply":{"default_to_host":1}}))]
    #[case(json!({"$schema":null}))]
    #[case(json!({"$schema":true}))]
    #[case(json!({"target":null}))]
    #[case(json!({"data":null}))]
    #[case(json!({"data":[]}))]
    #[case(json!({"host":null}))]
    #[case(json!({"host":[]}))]
    #[case(json!({"map":null}))]
    #[case(json!({"map":{"config":{}}}))]
    #[case(json!({"map":{"config":{"target":"~", "extra":true}}}))]
    #[case(json!({"uses":"base"}))]
    #[case(json!({"exclude":null}))]
    #[case(json!({"exclude":[true]}))]
    #[case(json!({"mode":"copy"}))]
    #[case(json!({"mode":null}))]
    #[case(json!({"permissions":644}))]
    #[case(json!({"permissions":"999"}))]
    #[case(json!({"permissions":null}))]
    #[case(json!({"sudo":null}))]
    #[case(json!({"sudo":"true"}))]
    #[case(json!({"permissions":{}}))]
    #[case(json!({"permissions":{"owner":4294967295_u64}}))]
    #[case(json!({"permissions":{"group":"4294967295"}}))]
    #[case(json!({"permissions":{"owner":""}}))]
    #[case(json!({"permissions":{"user":"root"}}))]
    #[case(json!({"hooks":{"install":[{"command":"true","sudo":"true"}]}}))]
    #[case(json!({"rules":null}))]
    #[case(json!({"rules":[{"path":"config"}]}))]
    #[case(json!({"rules":[{"path":".", "target":"~/redirected"}]}))]
    #[case(json!({"rules":[{"path":"./", "mode":"checkout"}]}))]
    #[case(json!({"rules":[{"path":"./.", "permissions":"0600"}]}))]
    #[case(json!({"rules":[{"path":"config", "mode":null}]}))]
    #[case(json!({"rules":[{"path":"config", "template":null}]}))]
    #[case(json!({"rules":[{"path":"config", "strip_extension":"true"}]}))]
    #[case(json!({"rules":[{"path":" ", "mode":"checkout"}]}))]
    #[case(json!({"rules":[{"mode":"checkout"}]}))]
    #[case(json!({"rules":[{"path":"apps/*", "target":"~/apps"}]}))]
    #[case(json!({"rules":[{"path":"config", "target":" "}]}))]
    #[case(json!({"rules":[{"path":"config", "mode":"checkout", "materialization":"checkout"}]}))]
    #[case(json!({"git":{"vendor":{"branch":"main"}}}))]
    #[case(json!({"git":{"url":{"url":"../source"}, "vendor":"../vendor"}}))]
    #[case(json!({"git":{"url":"../source", "unknown":"main"}}))]
    #[case(json!({"git":{"url":"../source", "worktrees":{"dev":{}}}}))]
    #[case(json!({"git":{"url":"../source", "config":{"a":{"b":{"c":{"d":"too deep"}}}}}}))]
    #[case(json!({"git":{"url":"../source", "remotes":{"backup":{"url":"../backup", "custom":true}}}}))]
    #[case(json!({"hooks":null}))]
    #[case(json!({"hooks":{"unknown":[]}}))]
    #[case(json!({"hooks":{"install":"echo hello"}}))]
    #[case(json!({"hooks":{"install":[{}]}}))]
    #[case(json!({"hooks":{"install":[""]}}))]
    #[case(json!({"hooks":{"install":["\u{0}"]}}))]
    #[case(json!({"hooks":{"install":[" \n\t "]}}))]
    #[case(json!({"hooks":{"install":[{"command":"echo hello", "extra":true}]}}))]
    #[case(json!({"hooks":{"install":[{"command":"echo hello", "env":{"CUSTOM":1}}]}}))]
    #[case(json!({"hooks":{"install":[{"command":"echo hello", "env":{"over_hook_active":"1"}}]}}))]
    #[case(json!({"hooks":{"install":[{"command":"echo hello", "env":{"BAD=NAME":"value"}}]}}))]
    #[case(json!({"hooks":{"install":[{"command":"echo hello", "cwd":null}]}}))]
    #[case(json!({"hooks":{"install":[{"command":"echo hello", "when":"\u{0}"}]}}))]
    fn invalid_shapes_are_rejected_in_both_scopes(#[case] value: Value) {
        for (name, validator) in VALIDATORS.iter() {
            assert!(!validator.is_valid(&value), "{name} accepted {value}");
        }
    }

    #[rstest]
    #[case(json!({"format":"yml"}))]
    #[case(json!({"repository":null}))]
    #[case(json!({"sync":{"pull":"yes"}}))]
    #[case(json!({"sync":{"extra":true}}))]
    #[case(json!({"overlays":[{}]}))]
    #[case(json!({"overlays":[{"path":"apps/*"}]}))]
    #[case(json!({"overlays":["shared", {"path":"apps/*"}]}))]
    #[case(json!({"overlays":[true]}))]
    #[case(json!({"overlays":[42]}))]
    #[case(json!({"overlays":"apps/*"}))]
    #[case(json!({"overlays":[{"path":"apps/*", "extra":true}]}))]
    fn malformed_root_preferences_are_rejected(#[case] value: Value) {
        assert!(!VALIDATORS["config.json"].is_valid(&value));
    }

    #[rstest]
    #[case("0", true)]
    #[case("37777777777", true)]
    #[case("0000000000037777777777", true)]
    #[case("0o37777777777", true)]
    #[case("+644", true)]
    #[case("0o0o644", true)]
    #[case("40000000000", false)]
    #[case("0o40000000000", false)]
    #[case("777777777777777777777777777777", false)]
    fn permission_boundaries_match_the_runtime_parser(#[case] input: &str, #[case] valid: bool) {
        assert_eq!(FileMode::parse(input).is_ok(), valid);
        let value = json!({"permissions": input});
        for validator in VALIDATORS.values() {
            assert_eq!(validator.is_valid(&value), valid, "{input}");
        }
    }

    #[rstest]
    #[case("toml")]
    #[case("yaml")]
    #[case("yml")]
    fn parsed_descriptors_validate_and_load_with_the_same_meaning(#[case] extension: &str) {
        let (root, child) = if extension == "toml" {
            (
                "format = 'yaml'\ntarget = '~/shared'\noverlays = ['app']\n[sync]\npull = false\n[hooks]\npost-install = ['echo finalized']\n",
                "exclude = ['*.tmp']\n[git.vendor]\nurl = '../source'\n[hooks]\npost-apply = ['echo ready']\n",
            )
        } else {
            (
                "format: yaml\ntarget: '~/shared'\noverlays: [app]\nsync: {pull: false}\nhooks: {post-install: ['echo finalized']}\n",
                "exclude: ['*.tmp']\ngit: {vendor: {url: ../source}}\nhooks: {post-apply: ['echo ready']}\n",
            )
        };
        let (root, child) = if extension == "toml" {
            (root.to_string(), child.to_string())
        } else {
            (
                format!("$schema: {CONFIG_SCHEMA_URL}\n{root}"),
                format!("$schema: {OVERLAY_SCHEMA_URL}\n{child}"),
            )
        };
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("app")).unwrap();
        for (source, scope, directory) in [
            (root, "config.json", temp.path().to_path_buf()),
            (child, "overlay.json", temp.path().join("app")),
        ] {
            let value = if extension == "toml" {
                serde_json::to_value(toml::from_str::<toml::Value>(&source).unwrap()).unwrap()
            } else {
                serde_yaml::from_str::<Value>(&source).unwrap()
            };
            assert!(VALIDATORS[scope].is_valid(&value));
            std::fs::write(directory.join(format!("over.{extension}")), source).unwrap();
        }
        let repo = Repository::new(temp.path().to_path_buf()).collecting_warnings();
        assert!(!repo.sync_config().unwrap().pull);
        assert_eq!(repo.hooks().unwrap().post_install.len(), 1);
        let overlay = repo.get("app").unwrap();
        assert_eq!(overlay.target, "~/shared");
        assert_eq!(overlay.exclude, Some(vec!["*.tmp".to_string()]));
        // Local remotes resolve from the declaring descriptor, not the caller's working directory.
        assert_eq!(
            std::path::Path::new(&overlay.git.unwrap()["vendor"].url),
            temp.path().join("source")
        );
        assert_eq!(overlay.hooks.post_apply.len(), 1);
        assert!(repo.warnings.warnings().is_empty());
    }
}
