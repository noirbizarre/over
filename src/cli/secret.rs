use std::io::{IsTerminal, Read, Write};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use clap::Subcommand;

use crate::secrets::{CryptoService, SecretBytes, SecretName, SecretStore};
use crate::ui::{prompt::CredentialContext, style};

#[derive(Debug, Clone, Subcommand)]
pub enum Commands {
    /// Read and encrypt a named secret
    Add {
        name: String,
        #[arg(long)]
        replace: bool,
    },
    /// List secret names using the repository unlock state
    List,
    /// Read a committed secret to stdout, acquiring an invocation-only key if locked
    Get {
        name: String,
        #[command(flatten)]
        credentials: super::crypt::Unlock,
    },
    /// Remove an encrypted secret
    Remove {
        name: String,
        #[arg(long, help = "Approve removal without prompting")]
        yes: bool,
    },
    /// Rename a secret without updating references
    Rename { old_name: String, new_name: String },
}

pub async fn execute(cli: &super::CLI, command: &Commands) -> Result<()> {
    let home = cli.resolve_home()?;
    let context = match command {
        Commands::Get { name, .. } => {
            CredentialContext::for_secret(SecretName::parse(name)?.as_str())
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
                    let value = zeroize::Zeroizing::new(crate::secrets::crypto::hidden_input(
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
                    println!("{name}");
                }
            }
            Commands::Rename { old_name, new_name } => {
                store.rename(
                    &SecretName::parse(&old_name)?,
                    &SecretName::parse(&new_name)?,
                )?;
            }
            Commands::Get { name, credentials } => {
                let value = store.get_one_shot(&SecretName::parse(&name)?, |repo, registry| {
                    // Acquisition returns a key without installing it or remembering its identity.
                    Ok(super::crypt::acquire_repository_key_policy(
                        repo,
                        registry,
                        &credentials,
                        false,
                        &context,
                    )?
                    .key)
                })?;
                let mut stdout = std::io::stdout().lock();
                stdout
                    .write_all(value.expose())
                    .context("could not write secret to stdout")?;
                stdout.flush().context("could not flush stdout")?;
                if verbose {
                    // Read confirmations belong on stderr so binary stdout remains byte-exact.
                    crate::ui::warn(format!(
                        "{} Secret {} read",
                        crate::ui::emojis::checkmark().for_stderr(),
                        crate::ui::style::yellow(&name).for_stderr(),
                    ))?;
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
