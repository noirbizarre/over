//! Explicit package-manager commands, without platform-based manager selection.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use minijinja::Environment;
use serde::{Deserialize, Serialize};

use crate::exec::templates::typed::TypedValue;

pub mod flatpak;
use flatpak::{FlatpakPackage, FlatpakRemote, FlatpakScope};

#[derive(Clone, Serialize)]
pub struct BuiltinHookDefinition {
    #[serde(flatten)]
    pub backend: Builtin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sudo: Option<bool>,
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for BuiltinHookDefinition {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "BuiltinHookDefinition".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut schema = Builtin::json_schema(generator);
        let common = super::HookDefinition::json_schema(generator);
        // Close each complete alternative; closing a flattened common object rejects backend keys.
        for variant in schema
            .get_mut("oneOf")
            .and_then(serde_json::Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let properties = variant["properties"]
                .as_object_mut()
                .expect("tagged builtin object");
            for (key, value) in common
                .get("properties")
                .expect("custom hook properties")
                .as_object()
                .expect("custom hook properties")
            {
                if key != "command" {
                    properties.insert(key.clone(), value.clone());
                }
            }
            properties.insert("sudo".into(), serde_json::json!({"type":"boolean"}));
            // Flatpak's string/object union must not be replaced by the string-only operand schema.
            let flatpak = properties["builtin"]["const"] == "flatpak";
            for field in ["packages", "taps", "casks"] {
                if flatpak {
                    continue;
                }
                if let Some(list) = properties.get_mut(field) {
                    // Literal operands can be checked by editors; expression results are checked at execution.
                    let mut shape = TypedValue::<Vec<String>>::json_schema(generator).to_value();
                    shape["anyOf"][0] = serde_json::json!({
                        "type":"array", "items": {"type":"string", "allOf":[
                            {"pattern":r"^[^-\u0000][^\u0000]*$"}, {"pattern":r"\S"}
                        ]}
                    });
                    shape["default"] = serde_json::json!([]);
                    *list = shape;
                }
            }
            variant["additionalProperties"] = false.into();
        }
        schema
    }
}

fn empty_packages() -> TypedValue<Vec<String>> {
    TypedValue::Literal(Vec::new())
}

macro_rules! options {
    ($name:ident { $($field:ident: $default:expr),* $(,)? }) => {
        #[derive(Clone, Deserialize, Serialize)]
        #[serde(default)]
        #[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
        #[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
        pub struct $name { $(pub $field: bool),* }

        impl Default for $name {
            fn default() -> Self { Self { $($field: $default),* } }
        }
    };
}

options!(AptOptions {
    assume_yes: false,
    no_install_recommends: false
});
options!(HomebrewOptions { force: false });
options!(PacmanOptions {
    needed: true,
    no_confirm: false
});
options!(ParuOptions {
    needed: true,
    skip_review: false,
    pgp_fetch: false,
    no_confirm: false
});
options!(YayOptions {
    needed: true,
    no_confirm: false
});
options!(DnfOptions { assume_yes: false });
options!(ApkOptions { no_cache: false });
options!(WingetOptions {
    silent: false,
    accept_package_agreements: false,
    accept_source_agreements: false
});

/// Each variant owns its CLI contract, including the three distinct Arch tools.
#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "builtin", rename_all = "lowercase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Builtin {
    Flatpak {
        #[serde(default = "flatpak::empty_remotes")]
        remotes: TypedValue<Vec<FlatpakRemote>>,
        #[serde(default = "flatpak::empty_packages")]
        packages: TypedValue<Vec<FlatpakPackage>>,
        #[serde(default = "flatpak::default_scope")]
        scope: TypedValue<FlatpakScope>,
    },
    Apt {
        #[serde(default = "empty_packages")]
        packages: TypedValue<Vec<String>>,
        #[serde(default)]
        options: AptOptions,
    },
    Homebrew {
        #[serde(default = "empty_packages")]
        packages: TypedValue<Vec<String>>,
        #[serde(default = "empty_packages")]
        taps: TypedValue<Vec<String>>,
        #[serde(default = "empty_packages")]
        casks: TypedValue<Vec<String>>,
        #[serde(default)]
        options: HomebrewOptions,
    },
    Pacman {
        #[serde(default = "empty_packages")]
        packages: TypedValue<Vec<String>>,
        #[serde(default)]
        options: PacmanOptions,
    },
    Paru {
        #[serde(default = "empty_packages")]
        packages: TypedValue<Vec<String>>,
        #[serde(default)]
        options: ParuOptions,
    },
    Yay {
        #[serde(default = "empty_packages")]
        packages: TypedValue<Vec<String>>,
        #[serde(default)]
        options: YayOptions,
    },
    Dnf {
        #[serde(default = "empty_packages")]
        packages: TypedValue<Vec<String>>,
        #[serde(default)]
        options: DnfOptions,
    },
    Apk {
        #[serde(default = "empty_packages")]
        packages: TypedValue<Vec<String>>,
        #[serde(default)]
        options: ApkOptions,
    },
    Winget {
        #[serde(default = "empty_packages")]
        packages: TypedValue<Vec<String>>,
        #[serde(default)]
        options: WingetOptions,
    },
}

// Prepared arguments can contain secrets, so these types intentionally lack Debug.
pub(super) struct NativeCommand {
    pub program: &'static str,
    pub args: Vec<String>,
    pub reference: Option<flatpak::ReferenceRequest>,
}

impl NativeCommand {
    pub fn script(&self) -> String {
        // exec preserves the manager's exit status and signal behavior through the sudo shell.
        format!(
            "exec {}",
            std::iter::once(self.program)
                .chain(self.args.iter().map(String::as_str))
                .map(crate::exec::templates::shell_quote)
                .collect::<Vec<_>>()
                .join(" ")
        )
    }
}

impl Builtin {
    pub(crate) fn option_fields(name: &str) -> &'static [&'static str] {
        match name {
            "apt" => &["assume_yes", "no_install_recommends"],
            "homebrew" => &["force"],
            "pacman" | "yay" => &["needed", "no_confirm"],
            "paru" => &["needed", "skip_review", "pgp_fetch", "no_confirm"],
            "dnf" => &["assume_yes"],
            "apk" => &["no_cache"],
            "winget" => &[
                "silent",
                "accept_package_agreements",
                "accept_source_agreements",
            ],
            _ => &[],
        }
    }

    pub(super) fn supports(&self, os: &str) -> bool {
        match self {
            Self::Homebrew { .. } => matches!(os, "linux" | "macos"),
            Self::Winget { .. } => os == "windows",
            _ => os == "linux",
        }
    }

    pub(super) fn sudo(&self) -> bool {
        matches!(
            self,
            Self::Apt { .. } | Self::Pacman { .. } | Self::Dnf { .. } | Self::Apk { .. }
        )
    }

    pub(super) fn plan(
        &self,
        environment: &Environment<'_>,
        state: &impl Serialize,
    ) -> Result<Vec<NativeCommand>> {
        let resolve = |value: &TypedValue<Vec<String>>, field: &str| -> Result<Vec<String>> {
            let values = value.clone().resolve_with_env(environment, state, field)?;
            for value in &values {
                // Native argv prevents shell interpretation, not manager option injection.
                if value.trim().is_empty() || value.contains('\0') || value.starts_with('-') {
                    bail!(
                        "{field}: operands must be nonempty, contain no NUL and not start with a hyphen"
                    );
                }
            }
            Ok(values)
        };
        let mut commands = Vec::new();
        let mut add = |program,
                       initial: &[&str],
                       flags: &[(bool, &str)],
                       values: Vec<String>,
                       terminator: bool| {
            if values.is_empty() {
                return;
            }
            let mut args: Vec<String> = initial.iter().map(|value| (*value).into()).collect();
            args.extend(
                flags
                    .iter()
                    .filter(|(enabled, _)| *enabled)
                    .map(|(_, flag)| (*flag).to_owned()),
            );
            if terminator {
                args.push("--".into());
            }
            args.extend(values);
            commands.push(NativeCommand {
                program,
                args,
                reference: None,
            });
        };
        match self {
            Self::Flatpak {
                remotes,
                packages,
                scope,
            } => {
                return flatpak::plan(remotes, packages, scope, environment, state);
            }
            Self::Apt { packages, options } => add(
                "apt-get",
                &["install"],
                &[
                    (options.assume_yes, "--assume-yes"),
                    (options.no_install_recommends, "--no-install-recommends"),
                ],
                resolve(packages, "packages")?,
                true,
            ),
            Self::Homebrew {
                packages,
                taps,
                casks,
                options,
            } => {
                // Resolve all phases before starting any child, so invalid later fields have no effects.
                let taps = resolve(taps, "taps")?;
                let packages = resolve(packages, "packages")?;
                let casks = resolve(casks, "casks")?;
                for tap in taps {
                    add("brew", &["tap"], &[], vec![tap], true);
                }
                add(
                    "brew",
                    &["install", "--formula"],
                    &[(options.force, "--force")],
                    packages,
                    true,
                );
                add(
                    "brew",
                    &["install", "--cask"],
                    &[(options.force, "--force")],
                    casks,
                    true,
                );
            }
            Self::Pacman { packages, options } => add(
                "pacman",
                &["-S"],
                &[
                    (options.needed, "--needed"),
                    (options.no_confirm, "--noconfirm"),
                ],
                resolve(packages, "packages")?,
                true,
            ),
            Self::Paru { packages, options } => add(
                "paru",
                &["-S"],
                &[
                    (options.needed, "--needed"),
                    (options.skip_review, "--skipreview"),
                    (options.pgp_fetch, "--pgpfetch"),
                    (options.no_confirm, "--noconfirm"),
                ],
                resolve(packages, "packages")?,
                true,
            ),
            Self::Yay { packages, options } => add(
                "yay",
                &["-S"],
                &[
                    (options.needed, "--needed"),
                    (options.no_confirm, "--noconfirm"),
                ],
                resolve(packages, "packages")?,
                true,
            ),
            Self::Dnf { packages, options } => add(
                "dnf",
                &["install"],
                &[(options.assume_yes, "--assumeyes")],
                resolve(packages, "packages")?,
                true,
            ),
            Self::Apk { packages, options } => add(
                "apk",
                &["add"],
                &[(options.no_cache, "--no-cache")],
                resolve(packages, "packages")?,
                true,
            ),
            Self::Winget { packages, options } => {
                for package in resolve(packages, "packages")? {
                    // One exact ID per invocation avoids ambiguous substring and multi-query matching.
                    add(
                        "winget",
                        &["install", "--exact"],
                        &[
                            (options.silent, "--silent"),
                            (
                                options.accept_package_agreements,
                                "--accept-package-agreements",
                            ),
                            (
                                options.accept_source_agreements,
                                "--accept-source-agreements",
                            ),
                        ],
                        vec!["--id".into(), package],
                        false,
                    );
                }
            }
        }
        Ok(commands)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    fn backend(value: serde_json::Value) -> Builtin {
        serde_json::from_value(value).unwrap()
    }

    #[rstest]
    #[case("apt", "apt-get", vec!["install", "--", "git"], true)]
    #[case("homebrew", "brew", vec!["install", "--formula", "--", "git"], false)]
    #[case("flatpak", "flatpak", vec!["install", "--user", "--", "git"], false)]
    #[case("pacman", "pacman", vec!["-S", "--needed", "--", "git"], true)]
    #[case("paru", "paru", vec!["-S", "--needed", "--", "git"], false)]
    #[case("yay", "yay", vec!["-S", "--needed", "--", "git"], false)]
    #[case("dnf", "dnf", vec!["install", "--", "git"], true)]
    #[case("apk", "apk", vec!["add", "--", "git"], true)]
    #[case("winget", "winget", vec!["install", "--exact", "--id", "git"], false)]
    fn each_manager_owns_its_default_command_and_elevation(
        #[case] name: &str,
        #[case] program: &str,
        #[case] args: Vec<&str>,
        #[case] sudo: bool,
    ) {
        let builtin = backend(json!({"builtin":name,"packages":["git"]}));
        let commands = builtin
            .plan(&crate::exec::templates::create_env(), &())
            .unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].program, program);
        assert_eq!(commands[0].args, args);
        assert_eq!(builtin.sudo(), sudo);
        for os in ["linux", "macos", "windows", "freebsd"] {
            assert_eq!(
                builtin.supports(os),
                match name {
                    "homebrew" => matches!(os, "linux" | "macos"),
                    "winget" => os == "windows",
                    _ => os == "linux",
                }
            );
        }
    }

    #[rstest]
    #[case("apt", json!({"assume_yes":true,"no_install_recommends":true}), vec!["install","--assume-yes","--no-install-recommends","--","git"])]
    #[case("pacman", json!({"needed":false,"no_confirm":true}), vec!["-S","--noconfirm","--","git"])]
    #[case("paru", json!({"skip_review":true,"pgp_fetch":true,"no_confirm":true}), vec!["-S","--needed","--skipreview","--pgpfetch","--noconfirm","--","git"])]
    #[case("yay", json!({"needed":false,"no_confirm":true}), vec!["-S","--noconfirm","--","git"])]
    #[case("dnf", json!({"assume_yes":true}), vec!["install","--assumeyes","--","git"])]
    #[case("apk", json!({"no_cache":true}), vec!["add","--no-cache","--","git"])]
    #[case("winget", json!({"silent":true,"accept_package_agreements":true,"accept_source_agreements":true}), vec!["install","--exact","--silent","--accept-package-agreements","--accept-source-agreements","--id","git"])]
    fn named_options_expand_only_into_their_managers_flags(
        #[case] name: &str,
        #[case] options: serde_json::Value,
        #[case] expected: Vec<&str>,
    ) {
        let commands = backend(json!({"builtin":name,"packages":["git"],"options":options}))
            .plan(&crate::exec::templates::create_env(), &())
            .unwrap();
        assert_eq!(commands[0].args, expected);
    }

    #[test]
    fn homebrew_taps_precede_formulae_and_casks_without_implicit_deduplication() {
        let commands = backend(json!({"builtin":"homebrew","taps":["sst/tap","other/tap"],"packages":["sst/tap/opencode","git","git"],"casks":["cursor"],"options":{"force":true}}))
            .plan(&crate::exec::templates::create_env(), &()).unwrap();
        let arguments: Vec<_> = commands
            .iter()
            .map(|command| command.args.clone())
            .collect();
        assert_eq!(
            arguments,
            vec![
                vec!["tap", "--", "sst/tap"],
                vec!["tap", "--", "other/tap"],
                vec![
                    "install",
                    "--formula",
                    "--force",
                    "--",
                    "sst/tap/opencode",
                    "git",
                    "git"
                ],
                vec!["install", "--cask", "--force", "--", "cursor"]
            ]
        );
    }

    #[test]
    fn typed_lists_preserve_argument_boundaries_and_literal_items_are_not_templates() {
        let values = vec![
            "a b",
            "'",
            "$(touch sentinel)",
            ";",
            "`command`",
            "line\nbreak",
            "雪",
            "{{ missing }}",
        ];
        for packages in [json!(values), json!("{{ data }}")] {
            let commands = backend(json!({"builtin":"paru","packages":packages}))
                .plan(
                    &crate::exec::templates::create_env(),
                    &json!({"data":values}),
                )
                .unwrap();
            assert_eq!(commands[0].args[3..], values);
        }
    }

    #[rstest]
    #[case("")]
    #[case("  ")]
    #[case("--dangerous")]
    #[case("nul\0value")]
    fn invalid_operands_never_become_manager_options(#[case] operand: &str) {
        assert!(
            backend(json!({"builtin":"apt","packages":[operand]}))
                .plan(&crate::exec::templates::create_env(), &())
                .is_err()
        );
    }

    #[test]
    fn empty_lists_never_plan_a_manager_invocation() {
        for name in [
            "apt", "homebrew", "pacman", "paru", "yay", "dnf", "apk", "winget",
        ] {
            assert!(
                backend(json!({"builtin":name,"packages":"{{ [] }}"}))
                    .plan(&crate::exec::templates::create_env(), &())
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
