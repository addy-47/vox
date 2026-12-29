//! `vox` headless CLI: bare banner, `serve`, `service`, `status`,
//! `models`, `session`. `run`/`pair`/`--tray` do not exist yet — unknown
//! args exit 2 via clap, by design.

mod boot;
mod client;
mod live;
mod models;
mod ports;
mod run;
mod serve;
mod service;
mod session;
mod status;

use std::{process::ExitCode, sync::Arc};

use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use vox_core::utils::paths::{HostPathsConfig, VoxPaths};

#[derive(Parser)]
#[command(name = "vox", version, about = "Vox headless runtime")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the headless dictation host in the foreground.
    Serve(ServeArgs),
    /// Manage a detached `vox serve` process.
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Report host status (live snapshot or stopped + model health).
    Status {
        /// Output format.
        #[arg(long, value_enum, default_value_t = StatusFormat::Text)]
        format: StatusFormat,
    },
    /// List or pull model weights.
    Models {
        #[command(subcommand)]
        action: ModelsAction,
    },
    /// Execute one headless agent turn.
    Run(RunArgs),
    /// Send text into the live host session over `vox.sock`.
    Send {
        /// Text to submit.
        #[arg(trailing_var_arg = true)]
        message: Vec<String>,
    },
    /// Resolve a pending `ask_user` question on the live host.
    Answer(AnswerArgs),
    /// Dump live snapshot plus persisted turns and timeline for a session.
    Dump {
        /// Session id (see `vox session list`).
        id: i64,
        /// Output format.
        #[arg(long, value_enum, default_value_t = DumpFormat::Json)]
        format: DumpFormat,
    },
    /// List, show, or delete persisted sessions.
    Session {
        /// Output format.
        #[arg(long, value_enum, default_value_t = SessionFormat::Text, global = true)]
        format: SessionFormat,
        #[command(subcommand)]
        action: SessionAction,
    },
}

#[derive(Subcommand)]
enum ServiceAction {
    /// Start a detached `vox serve`.
    Start(ServeArgs),
    /// Stop the running host via shutdown RPC.
    Stop,
    /// Report whether a host is running.
    Status,
    /// Stop (tolerating not-running), then start.
    Restart(ServeArgs),
}

#[derive(Subcommand)]
enum ModelsAction {
    /// List catalog models and installed state.
    List,
    /// Download one model group by catalog id.
    Pull {
        /// Catalog model id (see `vox models list`).
        model_id: String,
    },
}

#[derive(Subcommand)]
enum SessionAction {
    /// List active persisted sessions.
    List,
    /// Show one session with its turns.
    Show {
        /// Session id (see `vox session list`).
        id: i64,
    },
    /// Delete a session (soft by default).
    Delete {
        /// Session id (see `vox session list`).
        id: i64,
        /// Permanently delete: cascade turns and purge session artifact dirs.
        #[arg(long)]
        hard: bool,
    },
    /// Pause the live host session.
    Pause,
    /// Resume the live host session.
    Resume,
    /// End the live host session.
    End,
    /// Stop the active turn on the live host.
    StopTurn,
}

#[derive(Clone, Debug, clap::Args)]
pub struct AnswerArgs {
    /// Session owning the pending question.
    #[arg(long = "session-id")]
    pub session_id: i64,
    /// Turn that raised the pending question.
    #[arg(long = "turn-id")]
    pub turn_id: u32,
    /// Tool call id of the pending `ask_user` question.
    #[arg(long = "call-id")]
    pub call_id: String,
    /// Skip the question (submits no answers).
    #[arg(long, conflicts_with = "answers")]
    pub skip: bool,
    /// Answers as a JSON array of UserQuestionAnswer objects.
    #[arg(long, conflicts_with = "skip")]
    pub answers: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum DumpFormat {
    #[default]
    Json,
}

#[derive(Clone, Debug, clap::Args)]
pub struct RunArgs {
    /// Continue the most recently updated session.
    #[arg(short = 'c', long = "continue")]
    pub continue_session: bool,
    /// Run in an explicit session id.
    #[arg(short = 's', long = "session")]
    pub session: Option<i64>,
    /// Ephemeral model override for this run (never persisted).
    #[arg(short = 'm', long = "model")]
    pub model: Option<String>,
    /// Output format.
    #[arg(long, value_enum, default_value_t = RunFormat::Text)]
    pub format: RunFormat,
    /// Never prompt; skip `ask_user` questions immediately.
    #[arg(long = "non-interactive")]
    pub non_interactive: bool,
    /// Prompt text. Omitted reads piped stdin.
    #[arg(trailing_var_arg = true)]
    pub message: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum RunFormat {
    #[default]
    Text,
    Json,
    StreamJson,
}

#[derive(Clone, Debug, clap::Args)]
pub struct ServeArgs {
    /// Ephemeral dictation interaction mode for this run.
    #[arg(long, value_enum)]
    pub mode: Option<ModeArg>,
    /// Ephemeral dictation output for this run.
    #[arg(long, value_enum)]
    pub output: Option<OutputArg>,
    /// Boot even when dictation models are missing (warns instead of
    /// exiting 4); models still load lazily on first press.
    #[arg(long)]
    pub auto_setup: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ModeArg {
    Ptt,
    Passive,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum OutputArg {
    Paste,
    Clipboard,
    Stdout,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum StatusFormat {
    #[default]
    Text,
    Json,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum SessionFormat {
    #[default]
    Text,
    Json,
}

const BANNER: &str = r"
__   __  ____  __  __
\ \ / / / __ \ \ \/ /
 \ V / | |  | | >  <
  \_/  |_|  |_| /_/\_\
";

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            if e.kind() == clap::error::ErrorKind::DisplayHelp {
                print_banner();
            }
            e.exit();
        }
    };

    let code = match cli.command {
        None => {
            print_banner();
            let mut command = Cli::command();
            let _ = command.print_help();
            anstream::println!();
            0
        }
        Some(Command::Serve(args)) => serve::run(&args),
        Some(Command::Service {
            action: ServiceAction::Start(args),
        }) => service::start(&args),
        Some(Command::Service {
            action: ServiceAction::Stop,
        }) => service::stop(),
        Some(Command::Service {
            action: ServiceAction::Status,
        }) => service::status(),
        Some(Command::Service {
            action: ServiceAction::Restart(args),
        }) => service::restart(&args),
        Some(Command::Status { format }) => status::run(format),
        Some(Command::Models {
            action: ModelsAction::List,
        }) => models::list(),
        Some(Command::Models {
            action: ModelsAction::Pull { model_id },
        }) => models::pull(&model_id),
        Some(Command::Run(args)) => run::run(&args),
        Some(Command::Send { message }) => live::send(&message),
        Some(Command::Answer(args)) => live::answer(&args),
        Some(Command::Dump { id, format: _ }) => live::dump(id),
        Some(Command::Session { format, action }) => match action {
            SessionAction::List => session::list(format),
            SessionAction::Show { id } => session::show(id, format),
            SessionAction::Delete { id, hard } => session::delete(id, hard, format),
            SessionAction::Pause => session::pause(),
            SessionAction::Resume => session::resume(),
            SessionAction::End => session::end(),
            SessionAction::StopTurn => session::stop_turn(),
        },
    };
    ExitCode::from(code.clamp(0, 255) as u8)
}

fn print_banner() {
    let style = anstyle::Style::new()
        .bold()
        .fg_color(Some(anstyle::Color::Ansi(anstyle::AnsiColor::Green)));
    let reset = anstyle::Style::new();
    anstream::println!("{style}{BANNER}{reset}");
    anstream::println!(
        "vox {} — headless dictation & voice runtime",
        env!("CARGO_PKG_VERSION")
    );
}

/// Shared `VoxPaths` resolution (RULE-ARCH-08A via core).
pub fn resolve_paths() -> Arc<VoxPaths> {
    Arc::new(VoxPaths::resolve(HostPathsConfig::from_env()))
}
