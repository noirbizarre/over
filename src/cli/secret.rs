use std::io::{IsTerminal, Read, Write};
use std::sync::Arc;

use anyhow::{Context as _, Result, ensure};
use clap::Subcommand;

use crate::secrets::{CryptoService, SecretBytes, SecretName, SecretStore};
use crate::ui::{prompt::CredentialContext, style};

#[derive(Debug, Clone, Subcommand)]
pub enum Commands {
    /// Read and encrypt a named secret
    Add {
        /// Name of the secret
        name: String,
        /// Replace the secret if it already exists
        #[arg(long)]
        replace: bool,
    },
    /// Read committed secrets to stdout, acquiring one invocation-only key if locked
    Get {
        #[arg(required = true, num_args = 1.., value_name = "NAME")]
        names: Vec<String>,
        /// Return a name-to-string object (requires UTF-8; required for multiple names)
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        credentials: super::crypt::Unlock,
    },
    /// List secret names using the repository unlock state
    List,
    /// Remove an encrypted secret
    Remove {
        /// Name of the secret
        name: String,
        #[arg(long, help = "Approve removal without prompting")]
        yes: bool,
    },
    /// Rename a secret without updating references
    Rename {
        /// Current name of the secret
        old_name: String,
        /// New name of the secret
        new_name: String,
    },
}

pub async fn execute(cli: &super::CLI, command: &Commands) -> Result<()> {
    let home = cli.resolve_home()?;
    let context = match command {
        Commands::Get { names, json, .. } => {
            ensure!(
                *json || names.len() == 1,
                "multiple secret names require --json"
            );
            for name in names {
                SecretName::parse(name)?;
            }
            CredentialContext::for_secrets(names)
        }
        _ => CredentialContext::default(),
    };
    let prompt_context = context.clone();
    let crypto = CryptoService::with_prompt(move || {
        crate::secrets::crypto::hidden_input(&prompt_context.label("Age passphrase"))
            .map(Into::into)
    });
    let store = SecretStore::new(&home, Arc::new(crypto))?;
    let command = command.clone();
    let verbose = cli.verbose;
    // Crypto and terminal input are blocking; keep them off the async executor.
    tokio::task::spawn_blocking(move || -> Result<()> {
        match command {
            Commands::Add { name, replace } => {
                let name = SecretName::parse(&name)?;
                store.check_add(&name, replace)?;
                let mut input = zeroize::Zeroizing::new(Vec::new());
                if !std::io::stdin().is_terminal() {
                    std::io::stdin()
                        .read_to_end(&mut input)
                        .context("could not read secret from stdin")?;
                }
                if input.is_empty() {
                    let value = zeroize::Zeroizing::new(crate::secrets::crypto::hidden_value(
                        &format!("Secret value for {}", name.as_str()),
                    )?);
                    input.extend_from_slice(value.as_bytes());
                }
                store.add(
                    &name,
                    &SecretBytes::new(std::mem::take(&mut *input)),
                    replace,
                    true,
                )?;
            }
            Commands::List => {
                for name in store.list()? {
                    crate::ui::literal(&name)?;
                }
            }
            Commands::Rename { old_name, new_name } => {
                store.rename(
                    &SecretName::parse(&old_name)?,
                    &SecretName::parse(&new_name)?,
                )?;
            }
            Commands::Get {
                names,
                json,
                credentials,
            } => {
                let parsed = names
                    .iter()
                    .map(|name| SecretName::parse(name))
                    .collect::<Result<Vec<_>>>()?;
                let acquire =
                    |repo: &git2::Repository, registry: &crate::crypt::access::Registry| {
                        // Acquisition returns a key without installing it or remembering its identity.
                        Ok(super::crypt::acquire_repository_key_policy(
                            repo,
                            registry,
                            &credentials,
                            false,
                            &context,
                        )?
                        .key)
                    };
                let values = if json {
                    store.get_many_one_shot(&parsed, acquire)?
                } else {
                    vec![(parsed[0].clone(), store.get_one_shot(&parsed[0], acquire)?)]
                };
                // Borrow validated strings so serialization makes no unwiped plaintext copies.
                let output = if json {
                    let mapping = values
                        .iter()
                        .map(|(name, value)| {
                            let text = std::str::from_utf8(value.expose()).map_err(|_| {
                                anyhow::anyhow!("secret {} is not valid UTF-8", name.as_str())
                            })?;
                            Ok((name.as_str(), text))
                        })
                        .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
                    // Batch output and JSON escaping can exceed the individual ciphertext limit.
                    Some(crate::crypt::buffer::to_json_with_limit(&mapping, None)?)
                } else {
                    None
                };
                let mut stdout = std::io::stdout().lock();
                stdout
                    .write_all(
                        output
                            .as_deref()
                            .map(Vec::as_slice)
                            .unwrap_or_else(|| values[0].1.expose()),
                    )
                    .context("could not write secret to stdout")?;
                stdout.flush().context("could not flush stdout")?;
                if verbose {
                    // Read confirmations belong on stderr so binary stdout remains byte-exact.
                    crate::ui::warn(format!(
                        "{} Secret {} read",
                        crate::ui::emojis::checkmark().for_stderr(),
                        crate::ui::style::yellow(names.join(", ")).for_stderr(),
                    ));
                }
            }
            Commands::Remove { name, yes } => {
                let parsed = SecretName::parse(&name)?;
                super::common::confirm_removal(
                    &format!(
                        "Remove secret {} from {} (history is retained)?",
                        style::yellow(&name).for_stderr(),
                        style::path(home.display()).for_stderr()
                    ),
                    yes,
                    false,
                )?;
                store.remove(&parsed)?;
            }
        }
        Ok(())
    })
    .await
    .context("secret operation failed")?
}
