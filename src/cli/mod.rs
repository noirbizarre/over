use std::path::PathBuf;

use anyhow::Result;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, crate_name};
use console_colors::{ColorArgs, Stream, exit_with_clap_error, set_color_choice};

use crate::ui::style::clap_styles;

pub mod add;
mod apply;
mod branch;
mod cd;
mod commit;
pub(crate) mod common;
mod completion;
mod crypt;
mod data;
mod diff;
mod doctor;
mod edit;
pub(crate) mod git;
mod init;
mod lint;
mod list;
mod log;
mod mv;
mod new;
mod prepare;
mod restore;
mod secret;
mod selection;
mod setup;
mod status;
mod switch;
mod sync;
mod unapply;

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about,
    name = crate_name!(),
    long_about = None,
    disable_help_subcommand = true,
    styles = clap_styles(),
    // `wrap_help` follows the terminal's width; very long lines are hard to read.
    max_term_width = 100,
	// after_help = "over allows you to version your configuration files and workspaces settings",
)]
pub struct CLI {
    #[arg(
        long,
        short = 'H',
        global = true,
        required = false,
        env = "OVER_HOME",
        value_parser = crate::cli::common::path_argument,
        help = "Configuration and overlays root"
    )]
    home: Option<PathBuf>,

    #[arg(long, short, global = true, help = "Toggle debug traces")]
    debug: bool,

    #[arg(long, short, global = true, help = "Toggle verbose output")]
    verbose: bool,

    #[arg(
        long,
        global = true,
        value_name = "PATH",
        value_parser = crate::cli::common::path_argument,
        help = "Append operation diagnostics to a private file"
    )]
    log_file: Option<PathBuf>,

    #[command(flatten)]
    color: ColorArgs,

    #[command(subcommand)]
    cmd: Option<Commands>,
}

fn interactive_command() -> clap::Command {
    let command = CLI::command();
    let Some(path) = std::env::var_os("OVER_HOME") else {
        return command;
    };
    // Keep completion descriptions static and keep the original parser value.
    command.mut_arg("home", |arg| {
        let path = crate::utils::short_path(&path.to_string_lossy());
        arg.hide_env(true).help(format!(
            "Configuration and overlays root [env: OVER_HOME={path}]"
        ))
    })
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    #[command(name = "add", about = "Add files or directories to an overlay")]
    Add(add::Params),
    #[command(name = "apply", about = "Apply a given overlay")]
    Apply(apply::Params),
    #[command(
        name = "branch",
        about = "List or create branches of the source repository"
    )]
    Branch(branch::Params),
    #[command(about = "Print the repository or explicit overlay directory")]
    Cd(cd::Params),
    #[command(
        name = "commit",
        about = "Commit staged or selected checkout changes to the host branch of the source repository"
    )]
    Commit(commit::Params),
    #[command(name = "completion", about = "Generate shell completion scripts")]
    Completion(completion::Params),
    #[command(subcommand, about = "Manage repository encryption and Git drivers")]
    Crypt(crypt::Commands),
    #[command(name = "data", about = "Export resolved overlay data as JSON")]
    Data(data::Params),
    #[command(name = "diff", about = "Show Git changes for managed overlay paths")]
    Diff(diff::Params),
    #[command(
        name = "doctor",
        about = "Summarize global environment and overlay health (use status or lint for details)"
    )]
    Doctor(doctor::Params),
    #[command(about = "Edit the root or an explicit overlay descriptor")]
    Edit(edit::Params),
    #[command(subcommand, about = "Manage git repository overlays")]
    Git(git::Commands),
    #[command(
        name = "init",
        about = "Initialize an Over repository from a Git source"
    )]
    Init(init::Params),
    #[command(subcommand, about = "Manage the repository encryption key")]
    Key(crypt::KeyCommands),
    #[command(
        name = "lint",
        about = "Check static overlay declarations and source content"
    )]
    Lint(lint::Params),
    #[command(name = "list", about = "List known overlays", alias = "ls")]
    List(list::Params),
    #[command(about = "Lock repository files and native secrets")]
    Lock,
    #[command(
        name = "log",
        about = "Show the git history behind a checkout-materialized overlay"
    )]
    Log(log::Params),
    #[command(
        name = "mv",
        about = "Move checkout files and stage the rename, like `git mv`"
    )]
    Mv(mv::Params),
    #[command(name = "new", about = "Create a new overlay")]
    New(new::Params),
    #[command(
        name = "restore",
        about = "Discard or recover selected virtual-checkout file changes"
    )]
    Restore(restore::Params),
    #[command(subcommand, about = "Manage repository-local encrypted secrets")]
    Secret(secret::Commands),
    #[command(
        hide = true,
        about = "Generate completions and interactive shell helpers"
    )]
    Setup(setup::Params),
    #[command(
        name = "status",
        visible_alias = "show",
        about = "Show resolved overlay configuration, deployment health and Git prerequisites"
    )]
    Status(status::Params),
    #[command(
        name = "switch",
        about = "Make virtual checkouts track another source branch, and synchronize them"
    )]
    Switch(switch::Params),
    #[command(
        name = "sync",
        about = "Bring applied overlays up to date, optionally pulling/pushing the Over source repository"
    )]
    Sync(sync::Params),
    #[command(
        name = "unapply",
        about = "Remove a given overlay's own entries from the target"
    )]
    Unapply(unapply::Params),
    #[command(about = "Unlock repository files and native secrets")]
    Unlock(crypt::Unlock),
    #[command(subcommand, about = "Manage repository users and their Age keys")]
    User(crypt::UserCommands),
}

impl CLI {
    /// Resolve the home directory: flag/env > default (~/.dotfiles)
    pub fn resolve_home(&self) -> Result<PathBuf> {
        crate::utils::resolve_home(self.home.as_ref())
    }
}

/// A nonzero status result whose diagnostics have already been displayed.
#[doc(hidden)]
#[derive(Debug)]
pub struct StatusReportDisplayed;

impl std::fmt::Display for StatusReportDisplayed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("status check incomplete")
    }
}

impl std::error::Error for StatusReportDisplayed {}

pub async fn main() -> Result<()> {
    // The subcommand names as typed (aliases resolved), for the diagnostic file.
    let mut command_path = Vec::new();
    let args = match interactive_command()
        .try_get_matches()
        .and_then(|mut matches| {
            let mut current = &matches;
            while let Some((name, sub)) = current.subcommand() {
                command_path.push(name.to_owned());
                current = sub;
            }
            // Options written on both sides of a subcommand only conflict here, without usage.
            CLI::from_arg_matches_mut(&mut matches)
                .map_err(|error| error.format(&mut interactive_command()))
        }) {
        Ok(args) => args,
        Err(mut error) => {
            // Clap's automatic exit bypasses our presentation boundary, including env paths in help.
            use clap::error::{ContextKind, ContextValue, ErrorKind};
            if error.kind() == ErrorKind::UnknownArgument
                && let Some(ContextValue::String(argument)) = error.get(ContextKind::InvalidArg)
                && std::path::Path::new(argument).is_absolute()
            {
                error.insert(
                    ContextKind::InvalidArg,
                    ContextValue::String(crate::utils::short_path(argument)),
                );
            }
            exit_with_clap_error(error);
        }
    };
    set_color_choice(args.color.choice());
    crate::ui::style::apply_color_support();

    // Open the file before tracing starts, so the subscriber can write to it from
    // the first event.
    let diagnostic = args
        .log_file
        .as_deref()
        .map(crate::ui::diagnostic::Diagnostic::open)
        .transpose()?;
    crate::ui::log::init_tracing_with_file(args.verbose, args.debug, diagnostic.as_ref());

    let command = if command_path.is_empty() {
        "help".to_owned()
    } else {
        command_path.join(" ")
    };
    if let Some(log) = &diagnostic {
        let arguments = std::env::args_os()
            .skip(1)
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        log.event(&format!(
            "run start command={command} version={}",
            env!("CARGO_PKG_VERSION")
        ))?;
        log.event(&format!(
            "command line: over {}",
            crate::ui::diagnostic::command_line(&command_path, &arguments)
        ))?;
        // Selection can depend on the working directory, so a failure there is
        // only explainable with it.
        match std::env::current_dir() {
            Ok(cwd) => log.event(&format!("working directory: {}", cwd.display()))?,
            Err(error) => log.event(&format!("working directory unavailable: {error}"))?,
        }
    }

    let progress_message = match &args.cmd {
        Some(Commands::Apply(_)) => Some("Preparing overlays"),
        Some(Commands::Lint(_)) => Some("Checking overlays"),
        Some(Commands::Doctor(_)) => Some("Checking overlay health"),
        Some(Commands::Status(_)) => Some("Inspecting overlays"),
        Some(Commands::Sync(_)) => Some("Synchronizing overlays"),
        Some(Commands::Switch(_)) => Some("Switching overlays"),
        Some(Commands::Unapply(_)) => Some("Unapplying overlay"),
        Some(Commands::Restore(_)) => Some("Restoring overlay files"),
        Some(Commands::Commit(_)) => Some("Recording overlay changes"),
        Some(Commands::Init(_)) => Some("Initializing repository"),
        Some(Commands::Add(_)) => Some("Adding overlay files"),
        Some(Commands::Mv(_)) => Some("Moving overlay files"),
        Some(Commands::New(_)) => Some("Creating overlay"),
        Some(Commands::Diff(_)) => Some("Comparing overlay files"),
        Some(Commands::Log(_)) => Some("Reading overlay history"),
        Some(Commands::Git(
            git::Commands::Filter(_)
            | git::Commands::FilterProcess
            | git::Commands::Textconv { .. },
        )) => None,
        Some(Commands::Git(_)) => Some("Inspecting git overlay"),
        _ => None,
    };
    let _progress = progress_message.map(crate::ui::progress::Command::start);

    let result: Result<()> = async {
        // Credential commands prompt and derive keys synchronously: `block_in_place`
        // lets the runtime move other work off this thread meanwhile.
        match args.cmd {
            Some(Commands::Cd(ref opt)) => cd::execute(&args, opt).await?,
            Some(Commands::Setup(ref opt)) => setup::execute(opt)?,
            Some(Commands::Crypt(ref command)) => {
                tokio::task::block_in_place(|| crypt::execute(&args, command))?
            }
            Some(Commands::User(ref command)) => {
                tokio::task::block_in_place(|| crypt::user(&args, command))?
            }
            Some(Commands::Key(ref command)) => {
                tokio::task::block_in_place(|| crypt::key(&args, command))?
            }
            Some(Commands::Unlock(ref opt)) => {
                tokio::task::block_in_place(|| crypt::unlock(&args, opt))?
            }
            Some(Commands::Lock) => tokio::task::block_in_place(|| crypt::lock(&args))?,
            Some(Commands::Secret(ref command)) => secret::execute(&args, command).await?,
            Some(Commands::Init(ref opt)) => {
                init::execute(&args, opt).await?;
            }
            Some(Commands::Add(ref opt)) => {
                add::execute(&args, opt).await?;
            }

            Some(Commands::New(ref opt)) => {
                new::execute(&args, opt).await?;
            }
            Some(Commands::Edit(ref opt)) => {
                edit::execute(&args, opt).await?;
            }

            Some(Commands::List(ref opt)) => {
                list::execute(&args, opt).await?;
            }
            Some(Commands::Apply(ref opt)) => {
                apply::execute(&args, opt, diagnostic.as_ref()).await?;
            }
            Some(Commands::Lint(ref opt)) => {
                lint::execute(&args, opt).await?;
            }
            Some(Commands::Doctor(ref opt)) => {
                doctor::execute(&args, opt).await?;
            }
            Some(Commands::Completion(ref opt)) => {
                completion::execute(&args, opt).await?;
            }
            Some(Commands::Data(ref opt)) => {
                data::execute(&args, opt).await?;
            }
            Some(Commands::Status(ref opt)) => {
                status::execute_with_diagnostic(&args, opt, diagnostic.as_ref()).await?;
            }
            Some(Commands::Diff(ref opt)) => {
                diff::execute(&args, opt).await?;
            }
            Some(Commands::Restore(ref opt)) => {
                restore::execute(&args, opt).await?;
            }
            Some(Commands::Mv(ref opt)) => {
                mv::execute(&args, opt).await?;
            }
            Some(Commands::Branch(ref opt)) => {
                branch::execute(&args, opt).await?;
            }
            Some(Commands::Switch(ref opt)) => {
                switch::execute(&args, opt).await?;
            }
            Some(Commands::Sync(ref opt)) => {
                sync::execute(&args, opt).await?;
            }
            Some(Commands::Unapply(ref opt)) => {
                unapply::execute(&args, opt).await?;
            }
            Some(Commands::Commit(ref opt)) => {
                commit::execute(&args, opt).await?;
            }
            Some(Commands::Log(ref opt)) => {
                log::execute(&args, opt).await?;
            }
            Some(Commands::Git(ref cmd)) => {
                git::execute(&args, cmd).await?;
            }
            None => {
                print_help()?;
            }
        }
        Ok(())
    }
    .await;
    if let Err(error) = &result {
        crate::target_fs::suggest_sudo(error);
    }
    if let Some(log) = &diagnostic {
        let outcome = if result.is_ok() { "success" } else { "failure" };
        // A status report has already explained itself; any other failure is
        // recorded with its full chain, which is what the terminal shows.
        let recorded = (|| -> Result<()> {
            if let Err(operation_error) = &result
                && !operation_error.is::<StatusReportDisplayed>()
            {
                for line in crate::ui::diagnostic::error_lines(operation_error) {
                    log.event(&line)?;
                }
            }
            log.event(&format!("run end command={command} outcome={outcome}"))
        })();
        // A log failure must not hide the operation's own error from the terminal.
        if let Err(log_error) = recorded {
            if let Err(operation_error) = &result
                && !operation_error.is::<StatusReportDisplayed>()
            {
                crate::ui::display_error(operation_error);
            }
            return Err(log_error);
        }
    }
    result
}

fn print_help() -> Result<()> {
    let help = interactive_command().render_help();
    let rendered = if crate::ui::style::colors_enabled(Stream::Stdout) {
        help.ansi().to_string()
    } else {
        help.to_string()
    };
    // Clap supplies its own trailing newline; write_str preserves its output layout.
    console::Term::stdout().write_str(&rendered)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use rstest::rstest;
    use std::path::PathBuf;

    #[test]
    fn every_visible_command_explains_its_purpose() {
        fn check(command: &clap::Command) {
            assert!(
                command
                    .get_about()
                    .is_some_and(|about| !about.to_string().trim().is_empty()),
                "missing description for {}",
                command.get_name()
            );
            for child in command
                .get_subcommands()
                .filter(|child| !child.is_hide_set())
            {
                check(child);
            }
        }
        let mut command = CLI::command();
        command.build();
        check(&command);
        command.debug_assert();
    }

    #[rstest]
    #[case(vec!["laptop"], true)]
    #[case(vec!["--name", "laptop"], true)]
    #[case(vec![], true)]
    #[case(vec!["--name-prefix", "imported"], true)]
    #[case(vec!["laptop", "--name", "other"], false)]
    #[case(vec!["laptop", "--name-prefix", "imported"], false)]
    #[case(vec!["--name", "laptop", "--name-prefix", "imported"], false)]
    #[case(vec!["laptop", "extra"], false)]
    fn enrollment_accepts_one_explicit_name_or_an_import_prefix(
        #[case] options: Vec<&str>,
        #[case] valid: bool,
    ) {
        for command in [
            vec!["over", "user", "add", "alice"],
            vec!["over", "user", "key", "add", "alice"],
        ] {
            let result = CLI::try_parse_from(command.into_iter().chain(options.iter().copied()));
            assert_eq!(result.is_ok(), valid, "{result:?}");
        }
    }

    #[rstest]
    #[case("add")]
    #[case("apply")]
    #[case("diff")]
    #[case("doctor")]
    #[case("lint")]
    #[case("log")]
    #[case("mv")]
    #[case("restore")]
    #[case("status")]
    #[case("show")]
    #[case("sync")]
    #[case("unapply")]
    fn every_destination_option_respects_flag_environment_and_default_precedence(
        #[case] command: &str,
        #[values("environment", "flag", "short_flag", "default")] selection: &str,
    ) {
        // Clap reads the process environment: isolate each parse so parallel tests
        // never race over environment mutations (which are unsafe in edition 2024).
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "cli::tests::destination_selection_is_checked_in_an_isolated_process",
                "--nocapture",
            ])
            .env("OVER_TEST_COMMAND", command)
            .env("OVER_TEST_SELECTION", selection)
            .env_remove("OVER_TARGET");
        if selection != "default" {
            child.env(
                "OVER_TARGET",
                std::env::temp_dir().join("environment-target"),
            );
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn destination_selection_is_checked_in_an_isolated_process() {
        let Ok(command) = std::env::var("OVER_TEST_COMMAND") else {
            return;
        };
        let selection = std::env::var("OVER_TEST_SELECTION").unwrap();
        let environment_target = std::env::temp_dir().join("environment-target");
        let flag_target = std::env::temp_dir().join("flag-target");
        let mut args = vec![std::ffi::OsString::from("over"), command.clone().into()];
        // Doctor always checks everything, so it accepts no overlay or path operand.
        if command != "doctor" {
            args.push("file".into());
        }
        // A move names a destination after its source.
        if command == "mv" {
            args.push("renamed".into());
        }
        let expected = match selection.as_str() {
            "flag" | "short_flag" => {
                args.push(
                    if selection == "flag" {
                        "--target"
                    } else {
                        "-r"
                    }
                    .into(),
                );
                args.push(flag_target.clone().into());
                Some(flag_target)
            }
            "environment" => Some(environment_target),
            "default" => None,
            _ => panic!("unknown target selection"),
        };
        let matches = CLI::command().try_get_matches_from(args).unwrap();
        let (_, matches) = matches.subcommand().unwrap();
        assert_eq!(matches.get_one::<PathBuf>("root"), expected.as_ref());
    }

    #[test]
    fn resolve_home_with_flag() {
        let expected = std::env::temp_dir().join("test-home");
        let args = CLI::parse_from(["over", "--home", expected.to_str().unwrap()]);
        let home = args.resolve_home().unwrap();
        assert_eq!(home, expected);
    }

    #[test]
    fn resolve_home_with_short_flag() {
        let expected = std::env::temp_dir().join("short-home");
        let args = CLI::parse_from(["over", "-H", expected.to_str().unwrap()]);
        let home = args.resolve_home().unwrap();
        assert_eq!(home, expected);
    }

    #[test]
    fn resolve_home_default_uses_home_dir() {
        // Note: if OVER_HOME env var is set, it will be used instead of default
        let args = CLI::parse_from(["over"]);
        let home = args.resolve_home().unwrap();
        assert!(home.is_absolute());
        if std::env::var_os("OVER_HOME").is_none() {
            assert!(home.ends_with(".dotfiles"));
        }
    }

    #[test]
    fn cli_debug_flag() {
        let args = CLI::parse_from(["over", "--debug"]);
        assert!(args.debug);
    }

    #[test]
    fn cli_short_debug_flag() {
        let args = CLI::parse_from(["over", "-d"]);
        assert!(args.debug);
    }

    #[test]
    fn cli_verbose_flag() {
        let args = CLI::parse_from(["over", "--verbose"]);
        assert!(args.verbose);
    }

    #[test]
    fn cli_short_verbose_flag() {
        let args = CLI::parse_from(["over", "-v"]);
        assert!(args.verbose);
    }

    #[test]
    fn cli_no_subcommand() {
        let args = CLI::parse_from(["over"]);
        assert!(args.cmd.is_none());
    }

    #[test]
    fn cli_add_subcommand() {
        let args = CLI::parse_from(["over", "add", "file.txt", "-o", "myoverlay"]);
        assert!(matches!(args.cmd, Some(Commands::Add(_))));
    }

    #[test]
    fn cli_new_subcommand() {
        let args = CLI::parse_from(["over", "new", "myoverlay", "~"]);
        assert!(matches!(args.cmd, Some(Commands::New(_))));
    }

    #[test]
    fn cli_list_subcommand() {
        let args = CLI::parse_from(["over", "list"]);
        assert!(matches!(args.cmd, Some(Commands::List(_))));
    }

    #[test]
    fn cli_list_alias_ls() {
        let args = CLI::parse_from(["over", "ls"]);
        assert!(matches!(args.cmd, Some(Commands::List(_))));
    }

    #[test]
    fn cli_show_subcommand() {
        let args = CLI::parse_from(["over", "show", "myoverlay"]);
        assert!(matches!(args.cmd, Some(Commands::Status(_))));
    }

    #[test]
    fn cli_apply_subcommand() {
        let args = CLI::parse_from(["over", "apply", "myoverlay"]);
        assert!(matches!(args.cmd, Some(Commands::Apply(_))));
    }

    #[test]
    fn cli_lint_subcommand() {
        let args = CLI::parse_from(["over", "lint"]);
        assert!(matches!(args.cmd, Some(Commands::Lint(_))));
    }

    #[test]
    fn lint_accepts_an_overlay_and_no_uses_and_json_flags() {
        let args = CLI::parse_from(["over", "lint", "myoverlay", "--no-uses", "--json"]);
        let Some(Commands::Lint(params)) = args.cmd else {
            panic!("expected lint command");
        };
        assert_eq!(params.overlay.as_deref(), Some("myoverlay"));
        assert!(params.no_uses);
        assert!(params.json);
    }

    #[test]
    fn cli_doctor_subcommand() {
        let args = CLI::parse_from(["over", "doctor"]);
        assert!(matches!(args.cmd, Some(Commands::Doctor(_))));
    }

    #[test]
    fn cli_status_subcommand() {
        let args = CLI::parse_from(["over", "status"]);
        assert!(matches!(args.cmd, Some(Commands::Status(_))));
    }

    #[test]
    fn cli_diff_subcommand() {
        let args = CLI::parse_from(["over", "diff"]);
        assert!(matches!(args.cmd, Some(Commands::Diff(_))));
    }

    #[test]
    fn cli_unapply_subcommand() {
        let args = CLI::parse_from(["over", "unapply", "myoverlay"]);
        assert!(matches!(args.cmd, Some(Commands::Unapply(_))));
    }

    #[test]
    fn cli_commit_subcommand() {
        let args = CLI::parse_from(["over", "commit", "myoverlay"]);
        assert!(matches!(args.cmd, Some(Commands::Commit(_))));
    }

    #[test]
    fn cli_log_subcommand() {
        let args = CLI::parse_from(["over", "log"]);
        assert!(matches!(args.cmd, Some(Commands::Log(_))));
    }

    #[test]
    fn cli_log_subcommand_with_overlay_name() {
        let args = CLI::parse_from(["over", "log", "myoverlay"]);
        assert!(matches!(args.cmd, Some(Commands::Log(_))));
    }

    #[test]
    fn cli_git_subcommand() {
        let args = CLI::parse_from(["over", "git", "status"]);
        assert!(matches!(args.cmd, Some(Commands::Git(_))));
    }

    #[test]
    fn cli_completion_subcommand() {
        let args = CLI::parse_from(["over", "completion", "bash"]);
        assert!(matches!(args.cmd, Some(Commands::Completion(_))));
    }

    #[test]
    fn cli_global_flags_with_subcommand() {
        let args = CLI::parse_from([
            "over",
            "--home",
            "/tmp/test",
            "--debug",
            "--verbose",
            "list",
        ]);
        assert_eq!(args.home, Some(PathBuf::from("/tmp/test")));
        assert!(args.debug);
        assert!(args.verbose);
        assert!(matches!(args.cmd, Some(Commands::List(_))));
    }
}
