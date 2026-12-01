use std::io::{self, Write};

use anyhow::Result;
use clap::Args;
use clap_complete::Shell;

use super::completion;

#[derive(Args, Debug)]
pub struct Params {
    /// Shell to generate integration for
    shell: Shell,
}

fn script(shell: Shell) -> Vec<u8> {
    let mut output = Vec::new();
    // Fish completion declarations append rather than replace existing definitions.
    if shell == Shell::Fish {
        output.extend_from_slice(b"complete -e -c over\n");
    }
    completion::write(shell, &mut output);
    let helper = match shell {
        Shell::Bash | Shell::Zsh => include_str!("shell/posix.sh"),
        Shell::Fish => include_str!("shell/fish.fish"),
        Shell::PowerShell => include_str!("shell/powershell.ps1"),
        Shell::Elvish => include_str!("shell/elvish.elv"),
        _ => unreachable!("all supported completion shells have helpers"),
    };
    output.extend_from_slice(b"\n");
    output.extend_from_slice(helper.as_bytes());
    output
}

pub fn execute(params: &Params) -> Result<()> {
    io::stdout().lock().write_all(&script(params.shell))?;
    Ok(())
}
