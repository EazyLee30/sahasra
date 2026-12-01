//! `clap` derive CLI specification for `sahasra` (`docs/05-mvp-specification.md` §2).

use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use sahasra_core::{ActKind, EngineMode, InteractionMode};

/// Sahasra — The Agent Runtime for the Web.
///
/// One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.
#[derive(Parser, Debug, Clone)]
#[command(
    name = "sahasra",
    version,
    about = "Sahasra CLI — control sahasrad Hands, Swarms, MCP bridge, and terminal dashboard",
    propagate_version = true
)]
#[allow(clippy::struct_excessive_bools)]
pub struct Cli {
    /// Path to the `sahasrad` Unix Domain Socket (overrides default `~/.sahasra/sahasrad.sock`).
    #[arg(long, global = true, env = "SAHASRA_SOCKET", value_name = "PATH")]
    pub socket: Option<PathBuf>,

    /// Emit machine-readable JSON envelopes on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    /// Suppress non-essential human-readable output.
    #[arg(short, long, global = true)]
    pub quiet: bool,

    /// Increase diagnostic logging verbosity (`-v` debug, `-vv` trace) on stderr.
    #[arg(short, long, global = true, action = ArgAction::Count)]
    pub verbose: u8,

    /// Disable ANSI color formatting (also honors the `NO_COLOR` environment variable).
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: Command,
}

/// Top-level `sahasra` subcommands (MVP + Phase 4–6 reserved placeholders).
#[derive(Subcommand, Debug, Clone)]
pub enum Command {
    /// Start the local `sahasrad` Runtime Supervisor / Control Plane daemon.
    Start(StartArgs),

    /// Query `sahasrad` health, version, edition, active Hands, and RAM budget.
    Status,

    /// Gracefully stop the running `sahasrad` daemon and its managed Hands.
    Stop(StopArgs),

    /// Manage isolated Sahasra Enclaves.
    Enclave(EnclaveArgs),

    /// Create, inspect, hibernate, and close managed browser Hands.
    Hand(HandArgs),

    /// Navigate an existing Hand to a URL.
    Open(OpenArgs),

    /// Capture a compact AXTree snapshot or incremental Delta Diff from a Hand.
    Snapshot(SnapshotArgs),

    /// Execute an atomic browser action on a Hand (`click`, `type`, `key`, `wait`, `eval`).
    Act(ActArgs),

    /// Execute a bounded concurrent Swarm manifest (`tasks.toml`).
    Swarm(SwarmArgs),

    /// Trigger Zero-restart human Takeover on a Hand (freezes Agent write queue).
    Takeover(TakeoverArgs),

    /// Hand control back to Agents or wake a Hand from hibernation.
    Resume(ResumeArgs),

    /// Launch the interactive Ratatui terminal control deck (`sahasra top`).
    Top(TopArgs),

    /// Inspect local Open-Core edition status or verify an offline Ed25519 license key.
    License(LicenseArgs),

    /// Run the Agent-Agnostic JSON-RPC 2.0 stdio MCP bridge or print client config.
    Mcp(McpArgs),

    /// [Phase 4 — Reserved] Run a petgraph DAG hybrid Browser + CLI workflow.
    Orchestrate(OrchestrateArgs),

    /// [Phase 4 — Reserved] Execute a CLI Hand / subprocess inside an Enclave.
    Exec(ExecArgs),

    /// [Phase 4 — Reserved] Print shell environment exports bound to an Enclave.
    Env(EnvArgs),

    /// [Phase 6 — Reserved] Launch semantic Human Multi-Cursor multi-window sync.
    Sync(SyncArgs),
}

/// Arguments for `sahasra start`.
#[derive(Args, Debug, Clone)]
pub struct StartArgs {
    /// Run `sahasrad` in the foreground with logs streaming directly to stderr.
    #[arg(long)]
    pub foreground: bool,

    /// Global browser RSS budget in MiB (also accepts `2048MiB`, `4GiB`, etc.).
    #[arg(long, value_name = "MB", value_parser = parse_ram_budget_mb)]
    pub ram_budget: Option<u64>,

    /// Maximum simultaneously active (non-hibernated) Hands.
    #[arg(long, value_name = "N")]
    pub max_hands: Option<usize>,

    /// Path to `config.toml` (defaults to `~/.sahasra/config.toml`).
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
}

/// Arguments for `sahasra stop`.
#[derive(Args, Debug, Clone)]
pub struct StopArgs {
    /// Force immediate termination of active Hands without waiting for graceful close.
    #[arg(long)]
    pub force: bool,
}

/// Arguments for `sahasra enclave`.
#[derive(Args, Debug, Clone)]
pub struct EnclaveArgs {
    #[command(subcommand)]
    pub command: EnclaveCommand,
}

/// Subcommands under `sahasra enclave`.
#[derive(Subcommand, Debug, Clone)]
pub enum EnclaveCommand {
    /// List configured Enclaves and their policy/isolation modes.
    List,
}

/// Arguments for `sahasra hand`.
#[derive(Args, Debug, Clone)]
pub struct HandArgs {
    #[command(subcommand)]
    pub command: HandCommand,
}

/// Subcommands under `sahasra hand`.
#[derive(Subcommand, Debug, Clone)]
pub enum HandCommand {
    /// Create and launch a new managed Hand.
    Create(HandCreateArgs),

    /// List managed Hands with optional state and Enclave filters.
    List(HandListArgs),

    /// Inspect full metadata and runtime metrics for a single Hand.
    Inspect {
        /// Hand ID (e.g. `h1`) or unique Hand name.
        hand: String,
    },

    /// Save a Session Resume checkpoint and terminate the Hand's browser process.
    Hibernate {
        /// Hand ID (e.g. `h1`) or unique Hand name.
        hand: String,
    },

    /// Close a Hand and terminate its backing process.
    Close {
        /// Hand ID (e.g. `h1`) or unique Hand name.
        hand: String,
    },
}

/// Engine mode flag accepted by `sahasra hand create`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliEngineMode {
    /// Full Chromium engine controlled via CDP (MVP default).
    #[default]
    Full,
    /// Lightweight headless engine family (planned for Phase 5; rejected in MVP).
    Eco,
}

impl From<CliEngineMode> for EngineMode {
    fn from(value: CliEngineMode) -> Self {
        match value {
            CliEngineMode::Full => Self::Full,
            CliEngineMode::Eco => Self::Eco,
        }
    }
}

/// Initial interaction mode flag accepted by `sahasra hand create`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliInteractionMode {
    /// Autonomous headless execution with zero screencast overhead.
    #[default]
    Headless,
    /// Live read-only observation mode with low-FPS CDP Screencast.
    Observe,
}

impl From<CliInteractionMode> for InteractionMode {
    fn from(value: CliInteractionMode) -> Self {
        match value {
            CliInteractionMode::Headless => Self::Headless,
            CliInteractionMode::Observe => Self::Observe,
        }
    }
}

/// Arguments for `sahasra hand create`.
#[derive(Args, Debug, Clone)]
pub struct HandCreateArgs {
    /// Human-readable unique Hand name.
    #[arg(long, value_name = "NAME")]
    pub name: String,

    /// Target Enclave name (defaults to `default`).
    #[arg(long, default_value = "default", value_name = "ENCLAVE")]
    pub enclave: String,

    /// Browser engine mode (`full` in MVP; `eco` is reserved for Phase 5).
    #[arg(long, value_enum, default_value_t = CliEngineMode::Full)]
    pub engine: CliEngineMode,

    /// Initial observation / interaction mode.
    #[arg(long, value_enum, default_value_t = CliInteractionMode::Headless)]
    pub interaction: CliInteractionMode,

    /// Optional initial URL to open after launch.
    #[arg(long, value_name = "URL")]
    pub url: Option<String>,
}

/// Arguments for `sahasra hand list`.
#[derive(Args, Debug, Clone)]
pub struct HandListArgs {
    /// Filter Hands by lifecycle state (e.g. `running`, `paused`, `hibernated`).
    #[arg(long, value_name = "STATE")]
    pub state: Option<String>,

    /// Filter Hands by Enclave name.
    #[arg(long, value_name = "ENCLAVE")]
    pub enclave: Option<String>,
}

/// Arguments for `sahasra open`.
#[derive(Args, Debug, Clone)]
pub struct OpenArgs {
    /// Target Hand ID or name.
    pub hand: String,

    /// Destination URL.
    pub url: String,
}

/// Arguments for `sahasra snapshot`.
#[derive(Args, Debug, Clone)]
pub struct SnapshotArgs {
    /// Target Hand ID or name.
    pub hand: String,

    /// Request an incremental Delta Diff instead of a full pruned AXTree.
    #[arg(long)]
    pub diff: bool,

    /// Baseline snapshot revision to diff against.
    #[arg(long, value_name = "REV")]
    pub since_rev: Option<u64>,

    /// Maximum number of interactive nodes to include.
    #[arg(long, value_name = "N")]
    pub max_nodes: Option<usize>,
}

/// Arguments for `sahasra act`.
#[derive(Args, Debug, Clone)]
pub struct ActArgs {
    /// Target Hand ID or name.
    pub hand: String,

    /// Atomic action to perform.
    #[command(subcommand)]
    pub action: ActSubcommand,
}

/// Atomic browser action subcommands under `sahasra act <HAND>`.
#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum ActSubcommand {
    /// Click a compact element handle (e.g. `@h1:e5`).
    Click {
        /// Compact element handle from `sahasra snapshot`.
        handle: String,
    },

    /// Type text into an input element handle.
    Type {
        /// Compact element handle from `sahasra snapshot`.
        handle: String,
        /// Text string to enter.
        text: String,
        /// Submit the form / press Enter after typing.
        #[arg(long)]
        submit: bool,
    },

    /// Dispatch a keyboard key press (e.g. `Enter`, `Escape`, `Tab`).
    Key {
        /// Key name to dispatch.
        key: String,
    },

    /// Pause execution for the specified duration in milliseconds.
    Wait {
        /// Duration to wait in milliseconds.
        ms: u64,
    },

    /// Evaluate a JavaScript expression in the active page context.
    Eval {
        /// JavaScript expression string.
        expression: String,
    },
}

impl From<ActSubcommand> for ActKind {
    fn from(value: ActSubcommand) -> Self {
        match value {
            ActSubcommand::Click { handle } => Self::Click { handle },
            ActSubcommand::Type {
                handle,
                text,
                submit,
            } => Self::Type {
                handle,
                text,
                submit,
            },
            ActSubcommand::Key { key } => Self::Key { key },
            ActSubcommand::Wait { ms } => Self::WaitMs { ms },
            ActSubcommand::Eval { expression } => Self::Eval { expression },
        }
    }
}

/// Arguments for `sahasra swarm`.
#[derive(Args, Debug, Clone)]
pub struct SwarmArgs {
    /// Path to the declarative Swarm manifest (`tasks.toml`).
    #[arg(long, value_name = "FILE")]
    pub task: PathBuf,

    /// Override maximum concurrent Hands for this Swarm run.
    #[arg(long, value_name = "N")]
    pub concurrency: Option<usize>,

    /// Override default Enclave for tasks that do not specify one.
    #[arg(long, value_name = "ENCLAVE")]
    pub enclave: Option<String>,

    /// Submit the Swarm and return immediately without watching progress.
    #[arg(long)]
    pub no_watch: bool,

    /// Write the final Swarm JSON result payload to a file.
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,
}

/// Arguments for `sahasra takeover`.
#[derive(Args, Debug, Clone)]
pub struct TakeoverArgs {
    /// Target Hand ID or name.
    pub hand: String,

    /// Human-readable reason recorded in audit logs and Control Deck banners.
    #[arg(long, value_name = "TEXT")]
    pub reason: Option<String>,
}

/// Arguments for `sahasra resume`.
#[derive(Args, Debug, Clone)]
pub struct ResumeArgs {
    /// Target Hand ID or name.
    pub hand: String,

    /// Optional handoff note delivered back to waiting Agents.
    #[arg(long, value_name = "TEXT")]
    pub note: Option<String>,

    /// Skip refreshing the AXTree snapshot baseline on resume.
    #[arg(long)]
    pub no_snapshot: bool,
}

/// Arguments for `sahasra top`.
#[derive(Args, Debug, Clone)]
pub struct TopArgs {
    /// UI refresh interval in milliseconds.
    #[arg(long, default_value_t = 500, value_name = "MS")]
    pub refresh_ms: u64,

    /// Filter displayed Hands by ID, name, enclave, or state substring.
    #[arg(long, value_name = "EXPR")]
    pub filter: Option<String>,

    /// Render inline without entering the terminal alternate screen buffer.
    #[arg(long)]
    pub no_alt_screen: bool,
}

/// Arguments for `sahasra license`.
#[derive(Args, Debug, Clone)]
pub struct LicenseArgs {
    #[command(subcommand)]
    pub command: LicenseCommand,
}

/// Subcommands under `sahasra license`.
#[derive(Subcommand, Debug, Clone)]
pub enum LicenseCommand {
    /// Display local Open-Core edition and offline license status.
    Status,

    /// Offline-verify a `SAHASRA-LIC-V1` key string or license file path.
    Verify {
        /// Portable `SAHASRA-LIC-V1...` license string or path to a `.key`/`.lic` file.
        #[arg(value_name = "KEY_OR_PATH")]
        key_or_path: String,
    },
}

/// Supported MCP transport modes (MVP supports `stdio`).
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpTransport {
    /// Standard newline-delimited JSON-RPC 2.0 over stdin/stdout.
    #[default]
    Stdio,
}

/// Target external AI coding client for `sahasra mcp print-config`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpClientKind {
    /// Anthropic Claude Code (`claude-code`).
    #[default]
    #[value(name = "claude-code")]
    ClaudeCode,
    /// OpenAI Codex CLI (`codex`).
    #[value(name = "codex")]
    Codex,
}

impl McpClientKind {
    /// Returns the canonical client identifier passed to `--client-name`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
        }
    }
}

/// Arguments for `sahasra mcp`.
#[derive(Args, Debug, Clone)]
pub struct McpArgs {
    /// MCP transport protocol (MVP supports `stdio`).
    #[arg(long, value_enum, default_value_t = McpTransport::Stdio)]
    pub transport: McpTransport,

    /// Comma-separated Enclave allowlist restricting visible/accessible Enclaves.
    #[arg(long, value_delimiter = ',', value_name = "LIST")]
    pub enclave_allow: Vec<String>,

    /// Restrict MCP session to read-only observation tools (`hand_list`, `hand_snapshot`, `swarm_status`).
    #[arg(long)]
    pub read_only: bool,

    /// Override client label propagated to Control Deck virtual cursor overlays.
    #[arg(long, value_name = "NAME")]
    pub client_name: Option<String>,

    /// Optional MCP utility subcommand (`print-config`).
    #[command(subcommand)]
    pub subcommand: Option<McpSubcommand>,
}

/// Subcommands under `sahasra mcp`.
#[derive(Subcommand, Debug, Clone)]
pub enum McpSubcommand {
    /// Print ready-to-paste MCP server JSON configuration for external AI clients.
    PrintConfig(McpPrintConfigArgs),
}

/// Arguments for `sahasra mcp print-config`.
#[derive(Args, Debug, Clone)]
pub struct McpPrintConfigArgs {
    /// External Agent client format (`claude-code` or `codex`).
    #[arg(long, value_enum, default_value_t = McpClientKind::ClaudeCode)]
    pub client: McpClientKind,
}

/// Reserved Phase 4 arguments for `sahasra orchestrate`.
#[derive(Args, Debug, Clone)]
pub struct OrchestrateArgs {
    /// Path to a workflow DAG TOML definition.
    #[arg(long, value_name = "FILE")]
    pub dag: Option<PathBuf>,

    /// Resume a previously checkpointed workflow run ID.
    #[arg(long, value_name = "RUN_ID")]
    pub resume: Option<String>,

    /// Approve a pending human-in-the-loop DAG node ID.
    #[arg(long, value_name = "NODE_ID")]
    pub approve: Option<String>,
}

/// Reserved Phase 4 arguments for `sahasra exec`.
#[derive(Args, Debug, Clone)]
pub struct ExecArgs {
    /// Target Enclave name.
    #[arg(long, value_name = "ENCLAVE")]
    pub enclave: Option<String>,

    /// Optional existing Hand ID.
    #[arg(long, value_name = "HAND")]
    pub hand: Option<String>,

    /// Command and arguments executed inside the Enclave (`-- <cmd> [args...]`).
    #[arg(last = true)]
    pub command: Vec<String>,
}

/// Reserved Phase 4 arguments for `sahasra env`.
#[derive(Args, Debug, Clone)]
pub struct EnvArgs {
    /// Target Enclave name.
    pub name: Option<String>,

    /// Target shell dialect (`zsh`, `bash`, `fish`).
    #[arg(long, value_name = "SHELL")]
    pub shell: Option<String>,
}

/// Reserved Phase 6 arguments for `sahasra sync`.
#[derive(Args, Debug, Clone)]
pub struct SyncArgs {
    /// Comma-separated Hand IDs to synchronize.
    #[arg(long, value_delimiter = ',', value_name = "HANDS")]
    pub hands: Vec<String>,

    /// Leader Hand ID broadcasting human input events.
    #[arg(long, value_name = "HAND")]
    pub leader: Option<String>,

    /// Randomized action jitter in milliseconds.
    #[arg(long, value_name = "MS")]
    pub jitter: Option<u64>,

    /// Template variables TOML file for per-Hand expansion.
    #[arg(long, value_name = "FILE")]
    pub vars: Option<PathBuf>,
}

/// Parses `--ram-budget` values specified as raw MiB (`2048`) or unit-suffixed (`2048MiB`, `4GiB`).
pub fn parse_ram_budget_mb(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("RAM budget cannot be empty".to_owned());
    }

    let lower = trimmed.to_ascii_lowercase();
    let (num_part, multiplier) = if let Some(prefix) = lower.strip_suffix("gib") {
        (prefix, 1024_u64)
    } else if let Some(prefix) = lower.strip_suffix("gb") {
        (prefix, 1024_u64)
    } else if let Some(prefix) = lower.strip_suffix("mib") {
        (prefix, 1_u64)
    } else if let Some(prefix) = lower.strip_suffix("mb") {
        (prefix, 1_u64)
    } else {
        (lower.as_str(), 1_u64)
    };

    let base: u64 = num_part.trim().parse().map_err(|_| {
        format!("invalid RAM budget `{raw}`; expected e.g. `2048`, `2048MiB`, or `4GiB`")
    })?;

    let mb = base
        .checked_mul(multiplier)
        .ok_or_else(|| format!("RAM budget `{raw}` overflows 64-bit integer"))?;
    if mb < 128 {
        return Err(format!("RAM budget must be at least 128 MiB (got `{raw}`)"));
    }
    Ok(mb)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_global_flags_and_mvp_subcommands() {
        let cli = Cli::try_parse_from([
            "sahasra",
            "--socket",
            "/tmp/custom.sock",
            "--json",
            "-vv",
            "--no-color",
            "hand",
            "create",
            "--name",
            "research",
            "--enclave",
            "qa",
            "--engine",
            "full",
            "--interaction",
            "observe",
            "--url",
            "https://docs.rs",
        ])
        .unwrap();

        assert_eq!(cli.socket, Some(PathBuf::from("/tmp/custom.sock")));
        assert!(cli.json);
        assert_eq!(cli.verbose, 2);
        assert!(cli.no_color);
        match cli.command {
            Command::Hand(HandArgs {
                command: HandCommand::Create(args),
            }) => {
                assert_eq!(args.name, "research");
                assert_eq!(args.enclave, "qa");
                assert_eq!(args.engine, CliEngineMode::Full);
                assert_eq!(args.interaction, CliInteractionMode::Observe);
                assert_eq!(args.url.as_deref(), Some("https://docs.rs"));
            }
            other => panic!("unexpected parsed command: {other:?}"),
        }
    }

    #[test]
    fn parses_start_ram_budget_units_and_rejects_invalid() {
        assert_eq!(parse_ram_budget_mb("2048").unwrap(), 2048);
        assert_eq!(parse_ram_budget_mb("2048MiB").unwrap(), 2048);
        assert_eq!(parse_ram_budget_mb("4GiB").unwrap(), 4096);
        assert_eq!(parse_ram_budget_mb("2gb").unwrap(), 2048);
        assert!(parse_ram_budget_mb("64").is_err());
        assert!(parse_ram_budget_mb("abc").is_err());

        let cli = Cli::try_parse_from([
            "sahasra",
            "start",
            "--foreground",
            "--ram-budget",
            "4GiB",
            "--max-hands",
            "10",
            "--config",
            "/tmp/config.toml",
        ])
        .unwrap();
        match cli.command {
            Command::Start(args) => {
                assert!(args.foreground);
                assert_eq!(args.ram_budget, Some(4096));
                assert_eq!(args.max_hands, Some(10));
                assert_eq!(args.config, Some(PathBuf::from("/tmp/config.toml")));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_all_act_subcommands_into_act_kind() {
        let cases: &[(&[&str], ActKind)] = &[
            (
                &["sahasra", "act", "h1", "click", "@h1:e5"],
                ActKind::Click {
                    handle: "@h1:e5".to_owned(),
                },
            ),
            (
                &[
                    "sahasra", "act", "h1", "type", "@h1:e4", "SAVE10", "--submit",
                ],
                ActKind::Type {
                    handle: "@h1:e4".to_owned(),
                    text: "SAVE10".to_owned(),
                    submit: true,
                },
            ),
            (
                &["sahasra", "act", "h1", "key", "Enter"],
                ActKind::Key {
                    key: "Enter".to_owned(),
                },
            ),
            (
                &["sahasra", "act", "h1", "wait", "250"],
                ActKind::WaitMs { ms: 250 },
            ),
            (
                &["sahasra", "act", "h1", "eval", "document.title"],
                ActKind::Eval {
                    expression: "document.title".to_owned(),
                },
            ),
        ];

        for (argv, expected) in cases {
            let cli = Cli::try_parse_from(*argv).unwrap();
            match cli.command {
                Command::Act(args) => {
                    assert_eq!(args.hand, "h1");
                    assert_eq!(ActKind::from(args.action), *expected);
                }
                other => panic!("unexpected command: {other:?}"),
            }
        }
    }

    #[test]
    fn parses_mcp_and_print_config_and_reserved_commands() {
        let mcp_run = Cli::try_parse_from([
            "sahasra",
            "mcp",
            "--transport",
            "stdio",
            "--enclave-allow",
            "research,staging",
            "--read-only",
            "--client-name",
            "codex",
        ])
        .unwrap();
        match mcp_run.command {
            Command::Mcp(args) => {
                assert_eq!(args.transport, McpTransport::Stdio);
                assert_eq!(args.enclave_allow, vec!["research", "staging"]);
                assert!(args.read_only);
                assert_eq!(args.client_name.as_deref(), Some("codex"));
                assert!(args.subcommand.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let print_cfg =
            Cli::try_parse_from(["sahasra", "mcp", "print-config", "--client", "codex"]).unwrap();
        match print_cfg.command {
            Command::Mcp(McpArgs {
                subcommand: Some(McpSubcommand::PrintConfig(cfg)),
                ..
            }) => {
                assert_eq!(cfg.client, McpClientKind::Codex);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // All 4 reserved Phase 4-6 commands parse cleanly with global --json
        for argv in [
            &["sahasra", "--json", "orchestrate", "--dag", "wf.toml"][..],
            &["sahasra", "exec", "--enclave", "dev", "--json", "--", "ls"][..],
            &["sahasra", "env", "dev", "--shell", "zsh", "--json"][..],
            &[
                "sahasra", "sync", "--hands", "h1,h2", "--leader", "h1", "--json",
            ][..],
        ] {
            let parsed = Cli::try_parse_from(argv).unwrap();
            assert!(parsed.json);
        }
    }
}
