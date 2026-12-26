//! `clap` derive CLI specification for `sahasra` (`docs/05-mvp-specification.md` §2).

use std::fmt;
use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use sahasra_core::{
    ActKind, BrowserEngine, ClickButton, ClickModifier, CloudNodeHealth, Edition, EngineMode,
    InteractionMode, OverflowMode, RbacRole,
};

use crate::client::{
    ApiHttpMethod, OtaChannelDto, ScheduleExecutionProfileDto, ScriptKindDto,
    validate_token_path_segment,
};

/// Sahasra — The Agent Runtime for the Web.
///
/// One mind. A thousand hands. Local-first. Multi-engine. Agent-agnostic.
#[derive(Parser, Clone)]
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

    /// Optional RBAC Bearer API token sent as `Authorization: Bearer <TOKEN>` (`SAHASRA_TOKEN`).
    #[arg(
        long,
        global = true,
        env = "SAHASRA_TOKEN",
        value_name = "TOKEN",
        hide_env_values = true
    )]
    pub token: Option<String>,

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

impl fmt::Debug for Cli {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cli")
            .field("socket", &self.socket)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("json", &self.json)
            .field("quiet", &self.quiet)
            .field("verbose", &self.verbose)
            .field("no_color", &self.no_color)
            .field("command", &self.command)
            .finish()
    }
}

/// Top-level `sahasra` subcommands (MVP + Phase 4–7 workflow, enclave, API/Desktop, audit, fleet, and RBAC commands).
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

    /// Create, inspect, hibernate, migrate, and close managed browser Hands.
    Hand(HandArgs),

    /// Navigate an existing Hand to a URL.
    Open(OpenArgs),

    /// Capture a compact AXTree snapshot or incremental Delta Diff from a Hand.
    Snapshot(SnapshotArgs),

    /// Execute an atomic browser action on a Hand.
    Act(ActArgs),

    /// Read captured browser console logs from a Hand (alias for `sahasra hand console`).
    Console(HandConsoleArgs),

    /// Read captured HTTP/Fetch/XHR network logs from a Hand (alias for `sahasra hand network`).
    Network(HandNetworkArgs),

    /// Capture a PNG/JPEG screenshot from a Hand (alias for `sahasra hand screenshot`).
    Screenshot(HandScreenshotArgs),

    /// Export the current page of a Hand to PDF (alias for `sahasra hand pdf`).
    Pdf(HandPdfArgs),

    /// Execute a bounded concurrent Swarm manifest (`tasks.toml`).
    Swarm(SwarmArgs),

    /// Trigger Zero-restart human Takeover on a Hand (freezes Agent write queue).
    Takeover(TakeoverArgs),

    /// Hand control back to Agents or wake a Hand from hibernation.
    Resume(ResumeArgs),

    /// Launch the interactive Ratatui terminal control deck (`sahasra top`).
    Top(TopArgs),

    /// Inspect local Open-Core edition status, activate/verify licenses, or issue offline dev keys.
    License(LicenseArgs),

    /// Run the Agent-Agnostic JSON-RPC 2.0 stdio MCP bridge or print client config.
    Mcp(McpArgs),

    /// Run and manage petgraph hybrid Browser + CLI workflow DAGs.
    #[command(visible_alias = "orchestrate")]
    Dag(DagArgs),

    /// Execute a CLI Hand / subprocess inside an Enclave.
    Exec(ExecArgs),

    /// Print shell environment exports bound to an Enclave.
    Env(EnvArgs),

    /// Manage semantic Human Multi-Cursor multi-window sync groups.
    Sync(SyncArgs),

    /// Inspect discovered browser engines, modes, licenses, and availability matrix.
    Engines,

    /// Export tamper-evident hash-chained audit logs.
    Audit(AuditArgs),

    /// Invoke an Enclave-scoped HTTP/GraphQL API Hand request through `sahasrad`.
    Api(ApiArgs),

    /// Execute supervised native desktop automation actions via `sahasrad`.
    Desktop(DesktopArgs),

    /// Inspect and manage Cloud Hybrid fleet nodes and overflow placement plans.
    Fleet(FleetArgs),

    /// Inspect RBAC enforcement status, mint, and revoke scoped Bearer API tokens.
    Rbac(RbacArgs),

    /// Start a scheduled countdown or restock watch-and-order task pausing for human payment.
    Watch(Box<WatchArgs>),

    /// Manage scheduled watch-and-order tasks (`run`, `list`, `get`, `trigger`, `complete`, `cancel`).
    Schedule(ScheduleArgs),

    /// Manage zero-disruption OTA daemon updates (`status`, `check`, `stage`, `apply`, `rollback`, `policy`).
    Update(UpdateArgs),

    /// Hot-reload `sahasrad` runtime configuration, Enclave profiles, and scripts without disrupting active Hands.
    Reload(ReloadArgs),

    /// Manage, record, and run zero-browser protocol pipelines and local scripts (`list`, `get`, `save`, `delete`, `run`, `record`).
    Script(ScriptArgs),
}

/// Browser execution driver selected for `sahasra start`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliDaemonDriverKind {
    /// Real Chromium CDP browser driver (default; fails closed if Chrome/Chromium is missing).
    Chromium,
    /// In-memory simulated driver for offline testing only (no real browser).
    Simulated,
}

impl CliDaemonDriverKind {
    /// Returns the canonical driver value forwarded to `sahasrad --driver`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chromium => "chromium",
            Self::Simulated => "simulated",
        }
    }
}

/// Arguments for `sahasra start`.
#[derive(Args, Debug, Clone)]
pub struct StartArgs {
    /// Run `sahasrad` in the foreground with logs streaming directly to stderr.
    #[arg(long)]
    pub foreground: bool,

    /// Browser execution driver passed to `sahasrad` (`chromium` default; `simulated` for offline testing only).
    #[arg(long, env = "SAHASRA_DRIVER", value_enum)]
    pub driver: Option<CliDaemonDriverKind>,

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

    /// Inspect host L3 capability probe, preflight checks, and isolation plan for an Enclave.
    Isolation {
        /// Target Enclave name.
        name: String,
    },

    /// Clone an Enclave browser profile using OS Copy-on-Write (APFS clonefile / Btrfs-XFS reflink).
    Clone {
        /// Source Enclave name.
        source: String,
        /// Destination Enclave name.
        destination: String,
        /// Override Sahasra home directory (defaults to SAHASRA_HOME or ~/.sahasra).
        #[arg(long, value_name = "PATH")]
        data_dir: Option<PathBuf>,
    },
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

    /// List, select, open, or close page tabs within a Chromium Hand.
    Tabs {
        #[command(subcommand)]
        command: HandTabsCommand,
    },

    /// Inspect full metadata and runtime metrics for a single Hand.
    Inspect {
        /// Hand ID (e.g. `h1`) or unique Hand name.
        hand: String,
    },

    /// Execute one guarded action sequence and optionally return its snapshot diff.
    Execute(HandExecuteArgs),

    /// Read a recorded execution outcome without dispatching any browser actions.
    Operation {
        /// Hand ID or unique Hand name.
        hand: String,
        /// Caller-generated operation_id from the original execute request.
        operation_id: String,
    },

    /// Go back one entry in a Hand's browser history.
    Back(HandHistoryArgs),

    /// Go forward one entry in a Hand's browser history.
    Forward(HandHistoryArgs),

    /// Reload the current page of a Hand.
    Reload(HandHistoryArgs),

    /// Save a Session Resume checkpoint and terminate the Hand's browser process.
    Hibernate {
        /// Hand ID (e.g. `h1`) or unique Hand name.
        hand: String,
        /// Optional human-readable hibernation reason recorded in audit logs.
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
    },

    /// Migrate a Hand's browser engine mode (`eco` or `full`) and optional target engine driver.
    Migrate(HandMigrateArgs),

    /// Close a Hand and terminate its backing process.
    Close {
        /// Hand ID (e.g. `h1`) or unique Hand name.
        hand: String,
    },

    /// Read captured browser console logs from a Hand.
    Console(HandConsoleArgs),

    /// Inspect or explicitly resolve a JavaScript dialog.
    Dialog {
        #[command(subcommand)]
        command: HandDialogCommand,
    },

    /// Read captured HTTP/Fetch/XHR network logs from a Hand.
    Network(HandNetworkArgs),

    /// Enable, inspect, cancel, or save a controlled browser download.
    Downloads(HandDownloadsArgs),

    /// Capture a PNG/JPEG screenshot from a Hand.
    Screenshot(HandScreenshotArgs),

    /// Export the current page of a Hand to PDF.
    Pdf(HandPdfArgs),
}

pub use crate::downloads::{HandDownloadsArgs, HandDownloadsCommand};
pub use crate::tabs::HandTabsCommand;

/// Arguments for `sahasra hand execute`. Use stdin for private field values.
#[derive(Args, Clone)]
pub struct HandExecuteArgs {
    /// Hand ID or unique Hand name.
    pub hand: String,
    /// ExecuteRequest JSON with an actions array. Use - for stdin.
    /// Use if_rev for a guard and expected_rev only with return_diff.
    /// Supply operation_id to query progress later with hand operation.
    #[arg(long, value_name = "JSON|-")]
    pub request: String,
}

impl fmt::Debug for HandExecuteArgs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandExecuteArgs")
            .field("hand", &self.hand)
            .field("request", &"<redacted>")
            .finish()
    }
}

/// Target of a browser history command.
#[derive(Args, Debug, Clone)]
pub struct HandHistoryArgs {
    /// Hand ID (e.g. `h1`) or unique Hand name.
    pub hand: String,
}

/// Subcommands under `sahasra hand dialog`.
#[derive(Subcommand, Clone)]
pub enum HandDialogCommand {
    /// Read the pending dialog and its ID.
    Status { hand: String },
    /// Accept the observed dialog.
    Accept {
        hand: String,
        dialog_id: String,
        /// Enter text in a prompt. Omit to use the default.
        #[arg(long)]
        text: Option<String>,
    },
    /// Dismiss the observed dialog.
    Dismiss { hand: String, dialog_id: String },
}

impl std::fmt::Debug for HandDialogCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status { .. } => f.write_str("Status"),
            Self::Accept { .. } => f.write_str("Accept"),
            Self::Dismiss { .. } => f.write_str("Dismiss"),
        }
    }
}

/// Image format accepted by `sahasra hand screenshot` and `sahasra screenshot`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliScreenshotFormat {
    /// Lossless PNG image (default).
    #[default]
    Png,
    /// Lossy JPEG image (supports `--quality 1..=100`).
    Jpeg,
}

impl CliScreenshotFormat {
    /// Returns the canonical lowercase screenshot format string (`"png"` or `"jpeg"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }
}

/// Arguments for `sahasra hand console` and top-level `sahasra console`.
#[derive(Args, Debug, Clone)]
pub struct HandConsoleArgs {
    /// Hand ID (e.g. `h1`) or unique Hand name.
    pub hand: String,

    /// Filter console entries by severity level (e.g. `error`, `warning`, `log`, `info`, `debug`).
    #[arg(long, value_name = "LVL")]
    pub level: Option<String>,

    /// Maximum number of console entries to return.
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,

    /// Clear buffered console entries after reading.
    #[arg(long)]
    pub clear: bool,
}

/// Arguments for `sahasra hand network` and top-level `sahasra network`.
#[derive(Args, Debug, Clone)]
pub struct HandNetworkArgs {
    /// Hand ID (e.g. `h1`) or unique Hand name.
    pub hand: String,

    /// Inspect a retained request ID from this Hand and its current browser target.
    #[arg(long, value_name = "ID", conflicts_with_all = ["status_min", "url_contains", "failed_only", "limit", "clear"])]
    pub request_id: Option<String>,

    /// Include a bounded text response body when available.
    #[arg(long, requires = "request_id")]
    pub include_body: bool,

    /// Include only responses with HTTP status greater than or equal to this code (e.g. `400`).
    #[arg(long, value_name = "CODE")]
    pub status_min: Option<u16>,

    /// Include only network entries whose URL contains this substring.
    #[arg(long, value_name = "SUBSTR")]
    pub url_contains: Option<String>,

    /// Include only failed requests (HTTP 4xx/5xx or transport failures).
    #[arg(long)]
    pub failed_only: bool,

    /// Maximum number of network entries to return.
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,

    /// Clear buffered network entries after reading.
    #[arg(long)]
    pub clear: bool,
}

/// Arguments for `sahasra hand screenshot` and top-level `sahasra screenshot`.
#[derive(Args, Debug, Clone)]
pub struct HandScreenshotArgs {
    /// Hand ID (e.g. `h1`) or unique Hand name.
    pub hand: String,

    /// Write the decoded binary image to this file path.
    #[arg(long, value_name = "PATH")]
    pub out: Option<PathBuf>,

    /// Capture the full scrollable page instead of only the current viewport.
    #[arg(long)]
    pub full_page: bool,

    /// Image encoding format (`png` or `jpeg`).
    #[arg(long, value_enum, default_value_t = CliScreenshotFormat::Png)]
    pub format: CliScreenshotFormat,

    /// JPEG compression quality (`1`–`100`).
    #[arg(long, value_name = "1-100", value_parser = clap::value_parser!(u8).range(1..=100))]
    pub quality: Option<u8>,

    /// Optional CSS selector to capture a specific DOM element.
    #[arg(long, value_name = "CSS")]
    pub selector: Option<String>,
}

/// Arguments for `sahasra hand pdf` and top-level `sahasra pdf`.
#[derive(Args, Debug, Clone)]
pub struct HandPdfArgs {
    /// Hand ID (e.g. `h1`) or unique Hand name.
    pub hand: String,

    /// Write the decoded PDF binary to this file path.
    #[arg(long, value_name = "PATH")]
    pub out: Option<PathBuf>,

    /// Render PDF pages in landscape orientation.
    #[arg(long)]
    pub landscape: bool,

    /// Omit CSS background graphics and colors (`print_background = false`).
    #[arg(long)]
    pub no_background: bool,

    /// Page rendering scale factor (`0.1`–`2.0`).
    #[arg(long, value_name = "F64", value_parser = parse_pdf_scale)]
    pub scale: Option<f64>,

    /// Paper ranges to print (e.g. `"1-5, 8, 11-13"`).
    #[arg(long, value_name = "RANGES")]
    pub page_ranges: Option<String>,

    /// Honor CSS `@page` size declarations over default page dimensions.
    #[arg(long)]
    pub prefer_css_page_size: bool,
}

/// Arguments for `sahasra hand migrate`.
#[derive(Args, Debug, Clone)]
pub struct HandMigrateArgs {
    /// Hand ID (e.g. `h1`) or unique Hand name.
    pub hand: String,

    /// Target engine mode (`eco` or `full`).
    #[arg(long, value_enum, value_name = "MODE")]
    pub to: CliEngineMode,

    /// Optional target browser engine driver (`chromium`, `native_http_eco`, `obscura`, `moli`, `lightpanda`, `camoufox`).
    #[arg(long, value_name = "ENGINE")]
    pub engine: Option<String>,

    /// Optional human-readable migration reason recorded in audit logs.
    #[arg(long, value_name = "TEXT")]
    pub reason: Option<String>,
}

/// Engine mode flag accepted by `sahasra hand create` and `sahasra hand migrate`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliEngineMode {
    /// Full Chromium engine controlled via CDP (default).
    #[default]
    Full,
    /// Lightweight Eco engine (built-in pure-Rust HTTP/HTML-to-AXTree engine or optional external Eco CDP binary).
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

    /// Browser engine mode (`full` Chromium CDP or `eco` built-in Rust HTTP / external Eco CDP engine).
    #[arg(long, value_enum, default_value_t = CliEngineMode::Full)]
    pub engine: CliEngineMode,

    /// Explicit browser driver. The daemon selects a driver when omitted.
    #[arg(long, value_enum)]
    pub driver: Option<CliBrowserEngine>,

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
///
/// By default, compact snapshots retain interactive controls and semantic landmarks
/// (headings, status/alert regions, dialogs, images, tables) while pruning plain `<p>` prose
/// for ~90% token savings. Pass `--include-text` to include visible paragraph/text nodes.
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

    /// Maximum number of nodes to include.
    #[arg(long, value_name = "N")]
    pub max_nodes: Option<usize>,

    /// Include visible non-redundant text/paragraph nodes (e.g. `<p>`, `blockquote`) in addition to interactive controls and semantic landmarks.
    #[arg(long)]
    pub include_text: bool,

    /// Optional CSS selector scoping the snapshot subtree (e.g. `#main`, `form.checkout`).
    #[arg(long, value_name = "CSS")]
    pub selector: Option<String>,

    /// Traverse child iframes and inline their interactive elements into the compact snapshot.
    #[arg(long)]
    pub include_iframes: bool,
}

/// Arguments for `sahasra act`.
#[derive(Args, Clone)]
pub struct ActArgs {
    /// Target Hand ID or name.
    pub hand: String,

    /// Atomic action to perform.
    #[command(subcommand)]
    pub action: ActSubcommand,
}

impl fmt::Debug for ActArgs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActArgs")
            .field("hand", &self.hand)
            .field("action", &"<redacted>")
            .finish()
    }
}

fn parse_click_button(raw: &str) -> Result<ClickButton, &'static str> {
    match raw.to_ascii_lowercase().as_str() {
        "left" => Ok(ClickButton::Left),
        "middle" => Ok(ClickButton::Middle),
        "right" => Ok(ClickButton::Right),
        _ => Err("button must be left, middle or right"),
    }
}

fn parse_click_modifier(raw: &str) -> Result<ClickModifier, &'static str> {
    match raw.to_ascii_lowercase().as_str() {
        "alt" => Ok(ClickModifier::Alt),
        "ctrl" | "control" => Ok(ClickModifier::Ctrl),
        "meta" => Ok(ClickModifier::Meta),
        "shift" => Ok(ClickModifier::Shift),
        _ => Err("modifier must be alt, ctrl, meta or shift"),
    }
}

/// Atomic browser action subcommands under `sahasra act <HAND>`.
#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum ActSubcommand {
    /// Click a compact element handle (e.g. `@h1:e5`).
    Click {
        /// Compact element handle from `sahasra snapshot`.
        handle: String,
        /// Mouse button (left, middle or right).
        #[arg(long, value_parser = parse_click_button)]
        button: Option<ClickButton>,
        /// Comma-separated left-click modifiers (alt, ctrl, meta, shift).
        #[arg(long, value_delimiter = ',', value_parser = parse_click_modifier)]
        modifiers: Vec<ClickModifier>,
    },

    /// Drag a source snapshot handle onto a destination snapshot handle.
    Drag {
        /// Source element handle.
        handle: String,
        /// Destination element handle.
        target_handle: String,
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

    /// Replace all text in an editable element.
    Fill {
        handle: String,
        text: String,
        /// Accept phone separators only when all supplied ASCII digits match.
        #[arg(long)]
        digits: bool,
    },

    /// Clear all text in an editable element.
    Clear { handle: String },

    /// Check a checkbox or radio button.
    Check { handle: String },

    /// Uncheck a checkbox.
    Uncheck { handle: String },

    /// Give an element keyboard focus.
    Focus { handle: String },

    /// Double-click an element.
    DoubleClick { handle: String },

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

    /// Hover the pointer over an element handle to trigger tooltips or menus.
    Hover {
        /// Compact element handle from `sahasra snapshot`.
        handle: String,
    },

    /// Select an option by value or visible label inside a `<select>` handle.
    Select {
        /// Compact element handle from `sahasra snapshot`.
        handle: String,
        /// Option value or visible label to select.
        value: String,
    },

    /// Scroll the viewport or a target element handle by pixel deltas.
    Scroll {
        /// Optional compact element handle to target.
        #[arg(long, value_name = "HANDLE")]
        handle: Option<String>,
        /// Horizontal scroll delta in pixels.
        #[arg(
            long,
            default_value_t = 0,
            allow_hyphen_values = true,
            value_name = "I32"
        )]
        dx: i32,
        /// Vertical scroll delta in pixels (defaults to 400 when `dx == 0`, `dy == 0`, and `--handle` is omitted).
        #[arg(
            long,
            default_value_t = 0,
            allow_hyphen_values = true,
            value_name = "I32"
        )]
        dy: i32,
    },

    /// Wait until target text appears (or disappears with `--absent`) on the page.
    WaitText {
        /// Text string to wait for.
        text: String,
        /// Wait until the text disappears instead of appearing.
        #[arg(long)]
        absent: bool,
        /// Maximum wait duration in milliseconds.
        #[arg(long, default_value_t = 5_000, value_name = "MS")]
        timeout_ms: u64,
    },

    /// Verify the exact value of the original editable control without writing.
    WaitValue {
        handle: String,
        text: String,
        /// Require the observed value to stay equal across this time window.
        #[arg(long, default_value_t = 0, value_name = "MS")]
        stable_ms: u64,
        /// Maximum wait duration in milliseconds (50..=30000).
        #[arg(long, default_value_t = 5_000, value_name = "MS")]
        timeout_ms: u64,
    },

    /// Wait until the current page URL contains a substring pattern.
    WaitUrl {
        /// URL substring pattern to match.
        pattern: String,
        /// Maximum wait duration in milliseconds.
        #[arg(long, default_value_t = 5_000, value_name = "MS")]
        timeout_ms: u64,
    },

    /// Wait until a CSS selector reaches the requested state.
    WaitSelector {
        /// CSS selector to wait for.
        selector: String,
        /// Required state (attached, detached, visible or hidden).
        #[arg(long, default_value = "attached")]
        state: sahasra_core::SelectorState,
        /// Maximum wait duration in milliseconds.
        #[arg(long, default_value_t = 5_000, value_name = "MS")]
        timeout_ms: u64,
    },

    /// Attach one or more local file paths to an `<input type="file">` handle.
    Upload {
        /// Compact element handle from `sahasra snapshot`.
        handle: String,
        /// One or more local file paths to attach.
        #[arg(required = true, num_args = 1.., value_name = "FILE")]
        files: Vec<String>,
    },
}

fn click_action(
    handle: String,
    button: Option<ClickButton>,
    modifiers: Vec<ClickModifier>,
) -> ActKind {
    if button.is_none() && modifiers.is_empty() {
        ActKind::Click { handle }
    } else {
        ActKind::PointerClick {
            handle,
            button: button.unwrap_or_default(),
            modifiers,
        }
    }
}

impl From<ActSubcommand> for ActKind {
    fn from(value: ActSubcommand) -> Self {
        match value {
            ActSubcommand::Click {
                handle,
                button,
                modifiers,
            } => click_action(handle, button, modifiers),
            ActSubcommand::Drag {
                handle,
                target_handle,
            } => Self::Drag {
                handle,
                target_handle,
            },
            ActSubcommand::Fill {
                handle,
                text,
                digits,
            } => {
                if digits {
                    Self::FillDigits { handle, text }
                } else {
                    Self::Fill { handle, text }
                }
            }
            ActSubcommand::Clear { handle } => Self::Clear { handle },
            ActSubcommand::Check { handle } => Self::Check { handle },
            ActSubcommand::Uncheck { handle } => Self::Uncheck { handle },
            ActSubcommand::Focus { handle } => Self::Focus { handle },
            ActSubcommand::DoubleClick { handle } => Self::DoubleClick { handle },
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
            ActSubcommand::WaitValue {
                handle,
                text,
                stable_ms,
                timeout_ms,
            } => Self::WaitForValue {
                handle,
                text,
                stable_ms,
                timeout_ms,
            },
            ActSubcommand::Eval { expression } => Self::Eval { expression },
            ActSubcommand::Hover { handle } => Self::Hover { handle },
            ActSubcommand::Select { handle, value } => Self::Select { handle, value },
            ActSubcommand::Scroll { handle, dx, dy } => {
                let effective_dy = if dx == 0 && dy == 0 && handle.is_none() {
                    400
                } else {
                    dy
                };
                Self::Scroll {
                    handle,
                    delta_x: dx,
                    delta_y: effective_dy,
                }
            }
            ActSubcommand::WaitText {
                text,
                absent,
                timeout_ms,
            } => Self::WaitForText {
                text,
                absent,
                timeout_ms,
            },
            ActSubcommand::WaitUrl {
                pattern,
                timeout_ms,
            } => Self::WaitForUrl {
                pattern,
                timeout_ms,
            },
            ActSubcommand::WaitSelector {
                selector,
                state,
                timeout_ms,
            } => Self::WaitForSelector {
                selector,
                state,
                timeout_ms,
            },
            ActSubcommand::Upload { handle, files } => Self::Upload { handle, files },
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

/// Open-Core edition tier accepted by `sahasra license issue-dev`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliEdition {
    /// Free Apache-2.0 Community Edition.
    Community,
    /// Personal buy-once Pro Edition.
    #[default]
    Pro,
    /// Team governance and RBAC Edition.
    Team,
    /// Cloud Hybrid elastic fleet overflow Edition.
    #[value(name = "cloud-hybrid", alias = "cloud_hybrid")]
    CloudHybrid,
}

impl From<CliEdition> for Edition {
    fn from(value: CliEdition) -> Self {
        match value {
            CliEdition::Community => Self::Community,
            CliEdition::Pro => Self::Pro,
            CliEdition::Team => Self::Team,
            CliEdition::CloudHybrid => Self::CloudHybrid,
        }
    }
}

/// Subcommands under `sahasra license`.
#[derive(Subcommand, Debug, Clone)]
pub enum LicenseCommand {
    /// Display Open-Core edition and license status (from `sahasrad` or offline fallback).
    Status,

    /// Activate a `SAHASRA-LIC-V1` license key string or license file path on `sahasrad`.
    Activate {
        /// Portable `SAHASRA-LIC-V1...` license string or path to a `.key`/`.lic` file.
        #[arg(value_name = "KEY_OR_PATH")]
        key: String,
    },

    /// Verify a `SAHASRA-LIC-V1` key string or license file path via `sahasrad` or offline.
    Verify {
        /// Portable `SAHASRA-LIC-V1...` license string or path to a `.key`/`.lic` file.
        #[arg(value_name = "KEY_OR_PATH")]
        key: String,
    },

    /// Generate and sign an offline development Ed25519 `SAHASRA-LIC-V1` license key locally.
    IssueDev {
        /// Target Open-Core edition tier.
        #[arg(long, value_enum, default_value_t = CliEdition::Pro)]
        edition: CliEdition,

        /// License holder email or identifier.
        #[arg(long, default_value = "dev@local.sahasra", value_name = "HOLDER")]
        holder: String,

        /// Seat count encoded in the license claims.
        #[arg(long, default_value_t = 1, value_name = "N")]
        seats: u32,

        /// Validity duration in days from issuance time.
        #[arg(long, default_value_t = 30, value_name = "DAYS")]
        days: u32,

        /// Optional output file path for the signed license (also writes `<FILE>.pub`).
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
}

/// Supported MCP transport modes (MVP supports `stdio`).
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpTransport {
    /// Standard newline-delimited JSON-RPC 2.0 over stdin/stdout.
    #[default]
    Stdio,
}

/// Tool exposure profile for `sahasra mcp`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpProfile {
    /// Expose all 25 Sahasra MCP tools (default).
    #[default]
    Full,
    /// Expose only the 11 core browser-Hand MCP tools for minimal context overhead.
    Core,
}

impl McpProfile {
    /// Returns the canonical profile identifier passed to `--profile`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Core => "core",
        }
    }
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
    #[arg(
        long,
        value_delimiter = ',',
        value_parser = trim_enclave_allow_entry,
        value_name = "LIST"
    )]
    pub enclave_allow: Vec<String>,

    /// Restrict MCP session to read-only observation tools (`hand_list`, `hand_snapshot`, `hand_inspect`, `swarm_status`, etc.).
    #[arg(long)]
    pub read_only: bool,

    /// Override client label propagated to Control Deck virtual cursor overlays.
    #[arg(long, value_name = "NAME")]
    pub client_name: Option<String>,

    /// Tool profile (`full` exposes all 25 tools; `core` exposes the 11 browser-Hand tools).
    #[arg(long, value_enum, default_value_t = McpProfile::Full)]
    pub profile: McpProfile,

    /// Optional MCP utility subcommand (`print-config`).
    #[command(subcommand)]
    pub subcommand: Option<McpSubcommand>,
}

#[allow(clippy::unnecessary_wraps)] // `clap` `value_parser` requires a `Result` return type.
fn trim_enclave_allow_entry(raw: &str) -> Result<String, std::convert::Infallible> {
    Ok(raw.trim().to_owned())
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

/// Arguments for `sahasra dag` (visible alias: `sahasra orchestrate`).
#[derive(Args, Debug, Clone)]
pub struct DagArgs {
    #[command(subcommand)]
    pub command: DagCommand,
}

/// Subcommands under `sahasra dag`.
#[derive(Subcommand, Debug, Clone)]
pub enum DagCommand {
    /// Execute a petgraph workflow DAG manifest (`.toml` or `.json`).
    Run(DagRunArgs),

    /// Inspect the current status of a workflow DAG run.
    Status {
        /// Workflow DAG run identifier.
        run_id: String,
    },

    /// List workflow DAG runs known to `sahasrad`.
    List,

    /// Approve or reject a pending human-in-the-loop approval gate node.
    Approve(DagApproveArgs),

    /// Resume a paused or interrupted workflow DAG run from its last checkpoint.
    Resume {
        /// Workflow DAG run identifier.
        run_id: String,

        /// Maximum number of DAG nodes executed concurrently on resume.
        #[arg(long, value_name = "N")]
        concurrency: Option<usize>,
    },
}

/// Arguments for `sahasra dag run`.
#[derive(Args, Debug, Clone)]
pub struct DagRunArgs {
    /// Path to a workflow DAG manifest file (`.toml` or `.json`).
    pub manifest: PathBuf,

    /// Override default Enclave for nodes that do not specify one.
    #[arg(long, value_name = "ENCLAVE")]
    pub enclave: Option<String>,

    /// Maximum number of DAG nodes executed concurrently.
    #[arg(long, value_name = "N")]
    pub max_parallel: Option<usize>,
}

/// Arguments for `sahasra dag approve`.
#[derive(Args, Debug, Clone)]
pub struct DagApproveArgs {
    /// Workflow DAG run identifier.
    pub run_id: String,

    /// Pending approval gate node identifier.
    #[arg(long, value_name = "NODE_ID")]
    pub node: String,

    /// Reject the pending approval gate instead of approving it.
    #[arg(long)]
    pub reject: bool,

    /// Optional reviewer note recorded in audit logs.
    #[arg(long, value_name = "TEXT")]
    pub note: Option<String>,
}

/// Arguments for `sahasra exec`.
#[derive(Args, Debug, Clone)]
pub struct ExecArgs {
    /// Target Enclave name (defaults to `default`).
    #[arg(long, default_value = "default", value_name = "ENCLAVE")]
    pub enclave: String,

    /// Maximum execution time in seconds before terminating the subprocess.
    #[arg(long, value_name = "SECS")]
    pub timeout_secs: Option<u64>,

    /// Preview the resolved command and Enclave environment without spawning a process.
    #[arg(long)]
    pub dry_run: bool,

    /// Explicit HTTP/SOCKS proxy address overriding daemon discovery.
    #[arg(long, value_name = "ADDR")]
    pub proxy: Option<String>,

    /// Command and arguments executed inside the Enclave (`-- <cmd> [args...]`).
    #[arg(last = true, required = true)]
    pub command: Vec<String>,
}

/// Supported target shell dialects for `sahasra env`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliShellKind {
    /// POSIX Bash (`export KEY='...'`).
    #[default]
    Bash,
    /// Zsh (`export KEY='...'`).
    Zsh,
    /// Fish shell (`set -gx KEY '...'`).
    Fish,
    /// PowerShell (`$env:KEY = '...'`).
    #[value(name = "powershell", alias = "pwsh")]
    Powershell,
}

/// Arguments for `sahasra env`.
#[derive(Args, Debug, Clone)]
pub struct EnvArgs {
    /// Target Enclave name (defaults to `default`).
    #[arg(long, default_value = "default", value_name = "ENCLAVE")]
    pub enclave: String,

    /// Target shell dialect (`bash`, `zsh`, `fish`, or `powershell`).
    #[arg(long, value_enum, default_value_t = CliShellKind::Bash)]
    pub shell: CliShellKind,

    /// Explicit HTTP/SOCKS proxy address overriding daemon discovery.
    #[arg(long, value_name = "ADDR")]
    pub proxy: Option<String>,
}

/// Arguments for `sahasra sync`.
#[derive(Args, Debug, Clone)]
pub struct SyncArgs {
    #[command(subcommand)]
    pub command: SyncCommand,
}

/// Subcommands under `sahasra sync`.
#[derive(Subcommand, Debug, Clone)]
pub enum SyncCommand {
    /// Create a Multi-Cursor synchronization group.
    Create(SyncCreateArgs),

    /// List Multi-Cursor synchronization groups.
    List,

    /// Broadcast a semantic action across a synchronization group.
    Broadcast(SyncBroadcastArgs),
}

/// Arguments for `sahasra sync create`.
#[derive(Args, Debug, Clone)]
pub struct SyncCreateArgs {
    /// Leader Hand ID broadcasting human input events.
    #[arg(long, value_name = "HAND_ID")]
    pub leader: String,

    /// Comma-separated follower Hand IDs to synchronize.
    #[arg(long, value_delimiter = ',', required = true, value_name = "HANDS")]
    pub followers: Vec<String>,

    /// Randomized action jitter in milliseconds.
    #[arg(long, value_name = "MS")]
    pub jitter_ms: Option<u64>,
}

/// Arguments for `sahasra sync broadcast`.
#[derive(Args, Debug, Clone)]
pub struct SyncBroadcastArgs {
    /// Target synchronization group identifier.
    pub group_id: String,

    /// Semantic action to broadcast (e.g. `click`, `type`, `navigate`).
    #[arg(long, value_name = "ACTION")]
    pub action: String,

    /// Optional target selector or compact element handle.
    #[arg(long, value_name = "SELECTOR")]
    pub target: Option<String>,

    /// Optional per-follower template payload.
    #[arg(long, value_name = "TEMPLATE")]
    pub template: Option<String>,
}

/// Export format accepted by `sahasra audit export`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliAuditFormat {
    /// Newline-delimited JSON records (`jsonl`).
    #[default]
    Jsonl,
    /// Comma-separated tabular values (`csv`).
    Csv,
}

impl CliAuditFormat {
    /// Returns the canonical lowercase wire format name (`"jsonl"` or `"csv"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Jsonl => "jsonl",
            Self::Csv => "csv",
        }
    }
}

/// Arguments for `sahasra audit`.
#[derive(Args, Debug, Clone)]
pub struct AuditArgs {
    /// Audit subcommand to execute.
    #[command(subcommand)]
    pub command: AuditCommand,
}

/// Subcommands under `sahasra audit`.
#[derive(Subcommand, Debug, Clone)]
pub enum AuditCommand {
    /// Export hash-chained audit records in JSONL or CSV format.
    Export {
        /// Output serialization format (`jsonl` or `csv`).
        #[arg(long, value_enum, default_value_t = CliAuditFormat::Jsonl)]
        format: CliAuditFormat,

        /// Filter exported audit records by Enclave name.
        #[arg(long, value_name = "ENCLAVE")]
        enclave: Option<String>,

        /// Maximum number of audit records to export.
        #[arg(long, value_name = "N")]
        limit: Option<usize>,

        /// Optional file path to write the exported audit content.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
}

/// HTTP request method accepted by `sahasra api`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliApiHttpMethod {
    /// HTTP `GET` request.
    #[default]
    Get,
    /// HTTP `POST` request.
    Post,
    /// HTTP `PUT` request.
    Put,
    /// HTTP `PATCH` request.
    Patch,
    /// HTTP `DELETE` request.
    Delete,
    /// HTTP `HEAD` request.
    Head,
}

impl From<CliApiHttpMethod> for ApiHttpMethod {
    fn from(value: CliApiHttpMethod) -> Self {
        match value {
            CliApiHttpMethod::Get => Self::Get,
            CliApiHttpMethod::Post => Self::Post,
            CliApiHttpMethod::Put => Self::Put,
            CliApiHttpMethod::Patch => Self::Patch,
            CliApiHttpMethod::Delete => Self::Delete,
            CliApiHttpMethod::Head => Self::Head,
        }
    }
}

/// Arguments for `sahasra api`.
#[derive(Args, Debug, Clone)]
pub struct ApiArgs {
    /// HTTP method (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`, or `HEAD`; case-insensitive).
    #[arg(value_enum, ignore_case = true)]
    pub method: CliApiHttpMethod,

    /// Target HTTP/HTTPS endpoint URL.
    pub url: String,

    /// Target Enclave name for proxy routing and policy enforcement.
    #[arg(long, value_name = "ENCLAVE")]
    pub enclave: Option<String>,

    /// Optional existing API Hand ID to reuse for audit attribution.
    #[arg(long, value_name = "HAND_ID")]
    pub hand_id: Option<String>,

    /// Additional HTTP request header in `KEY:VALUE` format (repeatable).
    #[arg(long = "header", short = 'H', value_name = "KEY:VALUE")]
    pub headers: Vec<String>,

    /// Optional JSON request body payload (`--body`, `--json-body`, or `--data`).
    #[arg(long, visible_alias = "json-body", alias = "data", value_name = "JSON")]
    pub body: Option<String>,

    /// Optional GraphQL query string to execute against the endpoint.
    #[arg(long, value_name = "QUERY")]
    pub graphql: Option<String>,

    /// Optional JSON object of GraphQL variables paired with `--graphql`.
    #[arg(long, value_name = "JSON")]
    pub graphql_vars: Option<String>,

    /// Per-request timeout in milliseconds.
    #[arg(long, value_name = "MS")]
    pub timeout_ms: Option<u64>,

    /// Maximum response body size in bytes before truncation.
    #[arg(long, value_name = "BYTES")]
    pub max_response_bytes: Option<usize>,
}

/// Arguments for `sahasra desktop`.
#[derive(Args, Debug, Clone)]
pub struct DesktopArgs {
    /// Target Enclave name for desktop policy enforcement.
    #[arg(long, global = true, value_name = "ENCLAVE")]
    pub enclave: Option<String>,

    /// Optional existing Desktop Hand ID to reuse.
    #[arg(long, global = true, value_name = "HAND_ID")]
    pub hand_id: Option<String>,

    /// Explicitly mark this desktop GUI action as human-approved.
    #[arg(long, global = true)]
    pub approved: bool,

    /// Route the action to the deterministic mock desktop driver instead of host OS APIs.
    #[arg(long, global = true)]
    pub mock: bool,

    /// Desktop action subcommand to execute.
    #[command(subcommand)]
    pub command: DesktopCommand,
}

/// Subcommands under `sahasra desktop`.
#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum DesktopCommand {
    /// List visible desktop application windows and bounds.
    ListWindows,

    /// Bring a named desktop application window into focus.
    Focus {
        /// Target application name.
        app_name: String,
    },

    /// Click at desktop screen coordinates `(x, y)`.
    Click {
        /// Horizontal screen coordinate (may be negative on multi-monitor setups).
        #[arg(allow_hyphen_values = true)]
        x: i32,

        /// Vertical screen coordinate (may be negative on multi-monitor setups).
        #[arg(allow_hyphen_values = true)]
        y: i32,

        /// Mouse button (`left`, `right`, or `middle`).
        #[arg(long, default_value = "left")]
        button: String,
    },

    /// Type text into the currently focused desktop control.
    Type {
        /// Text string to type.
        text: String,
    },

    /// Dispatch a keyboard key press with optional modifier keys.
    Key {
        /// Key name to press (e.g. `Return`, `Escape`, `s`).
        key: String,

        /// Comma-separated modifier keys (e.g. `cmd,shift` or `ctrl,alt`).
        #[arg(long, value_delimiter = ',')]
        modifiers: Vec<String>,
    },

    /// Read the OS accessibility tree for a desktop application (`axtree`).
    #[command(visible_alias = "axtree")]
    ReadAccessibilityTree {
        /// Target application name.
        app_name: String,

        /// Maximum accessibility tree traversal depth.
        #[arg(long, default_value_t = 3)]
        max_depth: u32,
    },
}

/// Browser engine driver identifier accepted by `sahasra hand create` and `sahasra fleet add`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliBrowserEngine {
    /// Full Chromium engine controlled via CDP.
    #[default]
    Chromium,
    /// Built-in native HTTP/HTML Eco engine without JavaScript.
    #[value(name = "native_http_eco")]
    NativeHttpEco,
    /// Lightweight Rust-based Obscura headless engine.
    Obscura,
    /// Lightweight Rust structure-first Moli headless engine.
    Moli,
    /// Out-of-process BYOB Lightpanda CDP engine.
    Lightpanda,
    /// Optional Firefox/Gecko-based Camoufox engine.
    Camoufox,
}

impl From<CliBrowserEngine> for BrowserEngine {
    fn from(value: CliBrowserEngine) -> Self {
        match value {
            CliBrowserEngine::Chromium => Self::Chromium,
            CliBrowserEngine::NativeHttpEco => Self::NativeHttpEco,
            CliBrowserEngine::Obscura => Self::Obscura,
            CliBrowserEngine::Moli => Self::Moli,
            CliBrowserEngine::Lightpanda => Self::Lightpanda,
            CliBrowserEngine::Camoufox => Self::Camoufox,
        }
    }
}

/// Cloud Hybrid worker node health state accepted by `sahasra fleet add`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliCloudNodeHealth {
    /// Healthy and accepting new Hand placements.
    #[default]
    Healthy,
    /// Elevated latency or partial degradation; still schedulable.
    Degraded,
    /// Draining existing Hands; refuses new placements.
    Draining,
    /// Offline or unreachable; refuses new placements.
    Offline,
}

impl From<CliCloudNodeHealth> for CloudNodeHealth {
    fn from(value: CliCloudNodeHealth) -> Self {
        match value {
            CliCloudNodeHealth::Healthy => Self::Healthy,
            CliCloudNodeHealth::Degraded => Self::Degraded,
            CliCloudNodeHealth::Draining => Self::Draining,
            CliCloudNodeHealth::Offline => Self::Offline,
        }
    }
}

/// Local vs. Cloud Hybrid overflow placement policy accepted by `sahasra fleet plan`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliOverflowMode {
    /// Schedule exclusively on the local machine.
    #[default]
    #[value(name = "local-only", alias = "local_only")]
    LocalOnly,
    /// Prefer local execution and overflow to Cloud Hybrid nodes under RAM pressure.
    #[value(name = "cloud-on-pressure", alias = "cloud_on_pressure")]
    CloudOnPressure,
    /// Schedule all eligible Hands directly onto Cloud Hybrid nodes.
    #[value(name = "cloud-only", alias = "cloud_only")]
    CloudOnly,
}

impl From<CliOverflowMode> for OverflowMode {
    fn from(value: CliOverflowMode) -> Self {
        match value {
            CliOverflowMode::LocalOnly => Self::LocalOnly,
            CliOverflowMode::CloudOnPressure => Self::CloudOnPressure,
            CliOverflowMode::CloudOnly => Self::CloudOnly,
        }
    }
}

/// Arguments for `sahasra fleet`.
#[derive(Args, Debug, Clone)]
pub struct FleetArgs {
    /// Fleet management subcommand to execute.
    #[command(subcommand)]
    pub command: FleetCommand,
}

/// Subcommands under `sahasra fleet`.
#[derive(Subcommand, Debug, Clone)]
pub enum FleetCommand {
    /// List registered Cloud Hybrid fleet nodes and aggregate capacity telemetry.
    List,

    /// Register or update a Cloud Hybrid worker node in the fleet registry.
    Add(FleetAddArgs),

    /// Remove a registered Cloud Hybrid worker node by ID.
    Remove {
        /// Identifier of the fleet node to remove.
        node_id: String,
    },

    /// Evaluate local vs. Cloud Hybrid placement for a hypothetical Hand allocation.
    Plan(FleetPlanArgs),
}

/// Arguments for `sahasra fleet add`.
#[derive(Args, Debug, Clone)]
pub struct FleetAddArgs {
    /// Unique worker node identifier (`--node-id` or `--id`).
    #[arg(long, alias = "id")]
    pub node_id: String,

    /// Geographic or logical region identifier (e.g. `us-east-1`).
    #[arg(long)]
    pub region: String,

    /// Worker control endpoint URL (`--endpoint` or `--endpoint-url`).
    #[arg(long, alias = "endpoint-url")]
    pub endpoint: String,

    /// Total worker RAM capacity in MiB (`--total-ram-mb` or `--ram-mb`).
    #[arg(long, alias = "ram-mb")]
    pub total_ram_mb: u64,

    /// Currently consumed worker RAM in MiB.
    #[arg(long)]
    pub used_ram_mb: Option<u64>,

    /// Currently active Hand count on the worker node.
    #[arg(long)]
    pub active_hands: Option<u32>,

    /// Maximum concurrent Hands permitted on this worker node.
    #[arg(long)]
    pub max_hands: u32,

    /// Comma-separated list of supported browser engines on this worker.
    #[arg(long, value_enum, value_delimiter = ',')]
    pub engines: Vec<CliBrowserEngine>,

    /// Initial worker health status.
    #[arg(long, value_enum)]
    pub health: Option<CliCloudNodeHealth>,

    /// Optional metadata label in `KEY=VALUE` format (repeatable).
    #[arg(long = "label", value_name = "KEY=VALUE")]
    pub labels: Vec<String>,
}

/// Arguments for `sahasra fleet plan`.
#[derive(Args, Debug, Clone)]
pub struct FleetPlanArgs {
    /// Target Enclave name for placement planning.
    #[arg(long)]
    pub enclave: Option<String>,

    /// Estimated RAM footprint in MiB for the planned Hand (`--estimated-ram-mb` or `--ram-mb`).
    #[arg(long, alias = "ram-mb", default_value_t = 256)]
    pub estimated_ram_mb: u64,

    /// Override overflow placement mode (`local-only`, `cloud-on-pressure`, `cloud-only`).
    #[arg(long, value_enum)]
    pub mode: Option<CliOverflowMode>,

    /// Preferred cloud region (`--preferred-region` or `--region`).
    #[arg(long, alias = "region")]
    pub preferred_region: Option<String>,
}

/// RBAC role tier accepted by `sahasra rbac mint`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliRbacRole {
    /// Read-only inspection role.
    Viewer,
    /// Interactive and automated Hand execution role.
    #[default]
    Operator,
    /// Administrative enclave, audit, fleet, and token management role.
    Admin,
    /// Full unrestricted owner role.
    Owner,
}

impl From<CliRbacRole> for RbacRole {
    fn from(value: CliRbacRole) -> Self {
        match value {
            CliRbacRole::Viewer => Self::Viewer,
            CliRbacRole::Operator => Self::Operator,
            CliRbacRole::Admin => Self::Admin,
            CliRbacRole::Owner => Self::Owner,
        }
    }
}

/// Arguments for `sahasra rbac`.
#[derive(Args, Debug, Clone)]
pub struct RbacArgs {
    /// RBAC subcommand to execute.
    #[command(subcommand)]
    pub command: RbacCommand,
}

/// Subcommands under `sahasra rbac`.
#[derive(Subcommand, Debug, Clone)]
pub enum RbacCommand {
    /// Display current RBAC enforcement mode, active principal, and minted token count.
    Status,

    /// Mint a new scoped Bearer API token for a principal and role.
    Mint(RbacMintArgs),

    /// Revoke an existing minted Bearer API token by ID.
    Revoke {
        /// ID of the minted token to revoke (e.g. `tok-1`).
        #[arg(value_name = "TOKEN_ID", value_parser = parse_rbac_token_id)]
        token_id: String,
    },
}

/// Arguments for `sahasra rbac mint`.
#[derive(Args, Debug, Clone)]
pub struct RbacMintArgs {
    /// Principal identifier (e.g. `ci-bot` or `alice@example.com`).
    #[arg(long)]
    pub principal: String,

    /// RBAC role granted to the minted token.
    #[arg(long, value_enum, default_value_t = CliRbacRole::Operator)]
    pub role: CliRbacRole,

    /// Optional comma-separated Enclave allowlist restricting token scope.
    #[arg(long, value_delimiter = ',')]
    pub enclaves: Vec<String>,

    /// Optional token lifetime in seconds.
    #[arg(long)]
    pub ttl_secs: Option<u64>,
}

/// Parses and validates an RBAC token ID path segment for `sahasra rbac revoke`.
pub fn parse_rbac_token_id(raw: &str) -> Result<String, String> {
    validate_token_path_segment(raw)
        .map(ToOwned::to_owned)
        .map_err(|err| err.to_string())
}

/// Parses `--ram-budget` values specified as raw MiB (`2048`) or unit-suffixed (`2048MiB`, `4GiB`).
/// Parses `--scale` for `sahasra hand pdf` / `sahasra pdf`, enforcing `0.1..=2.0`.
pub fn parse_pdf_scale(raw: &str) -> Result<f64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("PDF scale cannot be empty; expected a number between 0.1 and 2.0".to_owned());
    }
    let val: f64 = trimmed.parse().map_err(|_| {
        format!("invalid PDF scale `{raw}`; expected a finite number between 0.1 and 2.0")
    })?;
    if !val.is_finite() || !(0.1..=2.0).contains(&val) {
        return Err(format!(
            "PDF scale `{raw}` out of range; expected a finite number between 0.1 and 2.0"
        ));
    }
    Ok(val)
}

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

/// Execution profile flag accepted by `sahasra watch --profile`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliWatchProfile {
    /// Standard browser automation workflow (`standard_browser`, alias `standard`).
    #[default]
    #[value(name = "standard_browser", aliases = ["standard", "standard-browser"])]
    StandardBrowser,
    /// Low-latency pre-warmed browser execution (`turbo_browser`, alias `turbo`).
    #[value(name = "turbo_browser", aliases = ["turbo", "turbo-browser"])]
    TurboBrowser,
    /// Protocol-level probe/action paired with browser payment handoff (`hybrid_protocol`, alias `hybrid`).
    #[value(name = "hybrid_protocol", aliases = ["hybrid", "hybrid-protocol"])]
    HybridProtocol,
    /// Zero-browser script or protocol pipeline execution (`script_pipeline`, alias `script`).
    #[value(name = "script_pipeline", aliases = ["script", "script-pipeline"])]
    ScriptPipeline,
}

impl From<CliWatchProfile> for ScheduleExecutionProfileDto {
    fn from(value: CliWatchProfile) -> Self {
        match value {
            CliWatchProfile::StandardBrowser => Self::StandardBrowser,
            CliWatchProfile::TurboBrowser => Self::TurboBrowser,
            CliWatchProfile::HybridProtocol => Self::HybridProtocol,
            CliWatchProfile::ScriptPipeline => Self::ScriptPipeline,
        }
    }
}

/// Arguments for `sahasra watch <URL>`.
#[derive(Args, Debug, Clone)]
pub struct WatchArgs {
    /// Target product or order page URL (`http://` or `https://`).
    #[arg(value_name = "URL")]
    pub url: String,

    /// Human-readable task name (defaults to `order-watch`).
    #[arg(long, value_name = "NAME", default_value = "order-watch")]
    pub name: String,

    /// Target Enclave holding pre-logged-in session cookies and proxy policy.
    #[arg(long, value_name = "ENCLAVE", default_value = "default")]
    pub enclave: String,

    /// Reuse an already-open or hibernated Hand ID instead of creating a fresh Hand.
    #[arg(long, value_name = "HAND_ID")]
    pub hand_id: Option<String>,

    /// Fire at an exact RFC 3339 launch timestamp (e.g. `2026-12-03T10:00:00+08:00`).
    #[arg(long, value_name = "RFC3339")]
    pub at: Option<String>,

    /// Seconds before `--at` to pre-warm a Full Chromium Hand (default `15`).
    #[arg(long, value_name = "SECS", default_value_t = 15)]
    pub prewarm_secs: u64,

    /// Polling interval in milliseconds when watching for availability (minimum `500`).
    #[arg(long, value_name = "MS", default_value_t = 2_000)]
    pub interval_ms: u64,

    /// Maximum poll attempts before timing out (omit for unlimited).
    #[arg(long, value_name = "N")]
    pub max_attempts: Option<u32>,

    /// Engine mode used during restock polling (`eco` ~2 MiB default, or `full`).
    #[arg(long, value_enum, default_value_t = CliEngineMode::Eco)]
    pub engine: CliEngineMode,

    /// Execution profile (`standard_browser`, `turbo_browser`, `hybrid_protocol`, `script_pipeline`; aliases: `standard`, `turbo`, `hybrid`, `script`).
    #[arg(long, value_enum, default_value_t = CliWatchProfile::StandardBrowser)]
    pub profile: CliWatchProfile,

    /// Calibrate target server HTTP `Date` clock offset before trigger dispatch.
    #[arg(long)]
    pub calibrate_clock: bool,

    /// Lightweight HTTP/JSON probe endpoint URL for `hybrid_protocol` watches.
    #[arg(long, value_name = "URL")]
    pub protocol_probe_url: Option<String>,

    /// Dot-delimited JSON path evaluated against the protocol probe response.
    #[arg(long, value_name = "PATH")]
    pub protocol_probe_json_path: Option<String>,

    /// Substring required in the protocol probe response or JSON path value to trigger.
    #[arg(long, value_name = "TEXT")]
    pub protocol_probe_contains: Option<String>,

    /// Target protocol action endpoint URL for `hybrid_protocol` watches.
    #[arg(long, value_name = "URL")]
    pub protocol_url: Option<String>,

    /// HTTP method for the `hybrid_protocol` action request (default `POST`).
    #[arg(long, value_name = "METHOD", default_value = "POST")]
    pub protocol_method: String,

    /// Optional raw body string sent with the `hybrid_protocol` action request.
    #[arg(long, value_name = "STRING")]
    pub protocol_body: Option<String>,

    /// Repeatable HTTP header in `KEY:VALUE` format attached to protocol probe/action requests.
    #[arg(long = "protocol-header", value_name = "KEY:VALUE")]
    pub protocol_headers: Vec<String>,

    /// Dot-delimited JSON path extracting a checkout URL from the protocol action response.
    #[arg(long, value_name = "PATH")]
    pub checkout_json_path: Option<String>,

    /// Dot-delimited JSON path extracting an order ID from the protocol action response.
    #[arg(long, value_name = "PATH")]
    pub order_id_json_path: Option<String>,

    /// Match when the page contains this text (e.g. `"立即购买"` or `"In Stock"`).
    #[arg(long, value_name = "TEXT")]
    pub until_text: Option<String>,

    /// Match when this text disappears from the page (e.g. `"已售罄"` or `"Out of Stock"`).
    #[arg(long, value_name = "TEXT")]
    pub until_absent: Option<String>,

    /// Match when a visible button/link matching this text appears.
    #[arg(long, value_name = "TEXT")]
    pub until_button: Option<String>,

    /// Repeatable pre-payment button/link text to click in order after trigger matches.
    #[arg(long = "click", value_name = "TEXT")]
    pub clicks: Vec<String>,

    /// Registered script name executed when `--profile script_pipeline` triggers.
    #[arg(long, value_name = "NAME")]
    pub script: Option<String>,

    /// Path to a TOML or JSON protocol pipeline spec executed when `--profile script_pipeline` triggers.
    #[arg(long, value_name = "PATH")]
    pub pipeline_file: Option<PathBuf>,

    /// Repeatable script template variable in `KEY=VALUE` format (used with `--profile script_pipeline`).
    #[arg(long = "var", value_name = "KEY=VALUE")]
    pub vars: Vec<String>,

    /// Send a local OS desktop notification when waiting for human verification or payment.
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    pub notify: bool,
}

/// Arguments for `sahasra schedule <COMMAND>`.
#[derive(Args, Debug, Clone)]
pub struct ScheduleArgs {
    #[command(subcommand)]
    pub command: ScheduleCommand,
}

/// Subcommands under `sahasra schedule`.
#[derive(Subcommand, Debug, Clone)]
pub enum ScheduleCommand {
    /// Start a scheduled watch-and-order task from a `.toml` or `.json` manifest file.
    Run(ScheduleRunArgs),
    /// List all scheduled watch-and-order tasks and their live status.
    List,
    /// Inspect detailed status, countdown, and Hand/Takeover token of a scheduled task.
    Get(ScheduleIdArgs),
    /// Manually trigger a waiting `Scheduled` or `Watching` task immediately.
    Trigger(ScheduleIdArgs),
    /// Mark a human-paused task completed, or resume after solving human verification.
    Complete(ScheduleCompleteArgs),
    /// Cancel and remove a scheduled task.
    Cancel(ScheduleIdArgs),
}

/// Arguments for `sahasra schedule run <MANIFEST>`.
#[derive(Args, Debug, Clone)]
pub struct ScheduleRunArgs {
    /// Path to a watch-and-order manifest file (`.toml` or `.json`).
    #[arg(value_name = "MANIFEST")]
    pub manifest: PathBuf,
}

/// Arguments identifying a scheduled task by ID.
#[derive(Args, Debug, Clone)]
pub struct ScheduleIdArgs {
    /// Schedule identifier (e.g. `sch-1`).
    #[arg(value_name = "SCHEDULE_ID")]
    pub schedule_id: String,
}

/// Arguments for `sahasra schedule complete <SCHEDULE_ID>`.
#[derive(Args, Debug, Clone)]
pub struct ScheduleCompleteArgs {
    /// Schedule identifier (e.g. `sch-1`).
    #[arg(value_name = "SCHEDULE_ID")]
    pub schedule_id: String,

    /// Optional operator completion note.
    #[arg(long, value_name = "NOTE")]
    pub note: Option<String>,

    /// Resume remaining pre-payment steps after manually completing CAPTCHA/verification.
    #[arg(long)]
    pub resume_after_verification: bool,
}

/// OTA release channel flag accepted by `sahasra update check --channel`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliOtaChannel {
    /// Production stable channel.
    #[default]
    Stable,
    /// Pre-release beta channel.
    Beta,
    /// Nightly development channel.
    Nightly,
}

impl From<CliOtaChannel> for OtaChannelDto {
    fn from(value: CliOtaChannel) -> Self {
        match value {
            CliOtaChannel::Stable => Self::Stable,
            CliOtaChannel::Beta => Self::Beta,
            CliOtaChannel::Nightly => Self::Nightly,
        }
    }
}

/// Arguments for `sahasra update <COMMAND>`.
#[derive(Args, Debug, Clone)]
pub struct UpdateArgs {
    /// OTA update lifecycle subcommand to execute.
    #[command(subcommand)]
    pub command: UpdateCommand,
}

/// Subcommands under `sahasra update`.
#[derive(Subcommand, Debug, Clone)]
pub enum UpdateCommand {
    /// Display current daemon version, staged OTA bundle, busy sessions, and rollback status.
    Status,

    /// Check the configured release channel or manifest URL for an available update.
    Check(UpdateCheckArgs),

    /// Download, verify SHA-256 and Ed25519 signature, and stage a candidate update artifact.
    #[command(disable_version_flag = true)]
    Stage(UpdateStageArgs),

    /// Apply a staged OTA update with optional busy-session deferral or dry-run validation.
    Apply(UpdateApplyArgs),

    /// Roll back `sahasrad` to the previous verified binary backup.
    Rollback,

    /// Inspect or update the background Auto-OTA update policy.
    Policy(UpdatePolicyArgs),
}

/// Arguments for `sahasra update policy`.
#[derive(Args, Debug, Clone)]
pub struct UpdatePolicyArgs {
    /// Enable background automatic OTA checks.
    #[arg(long, conflicts_with = "disable")]
    pub enable: bool,

    /// Disable background automatic OTA checks.
    #[arg(long, conflicts_with = "enable")]
    pub disable: bool,

    /// Background check interval in seconds.
    #[arg(long, value_name = "N")]
    pub interval_secs: Option<u64>,

    /// Automatically download and stage verified releases (`true` or `false`).
    #[arg(
        long,
        value_name = "BOOL",
        num_args = 0..=1,
        default_missing_value = "true",
        action = ArgAction::Set
    )]
    pub auto_stage: Option<bool>,

    /// Automatically apply staged releases once no active Hands or Watchers are busy (`true` or `false`).
    #[arg(
        long,
        value_name = "BOOL",
        num_args = 0..=1,
        default_missing_value = "true",
        action = ArgAction::Set
    )]
    pub auto_apply_when_idle: Option<bool>,

    /// Target release channel (`stable`, `beta`, or `nightly`).
    #[arg(long, value_enum)]
    pub channel: Option<CliOtaChannel>,

    /// Optional custom release manifest URL (pass `""` to clear).
    #[arg(long, value_name = "URL")]
    pub manifest_url: Option<String>,

    /// Require Ed25519 signature verification before staging or applying (`true` or `false`).
    #[arg(
        long,
        value_name = "BOOL",
        num_args = 0..=1,
        default_missing_value = "true",
        action = ArgAction::Set
    )]
    pub require_signature: Option<bool>,
}

impl UpdatePolicyArgs {
    /// Returns `true` when at least one policy override flag was provided.
    pub const fn has_overrides(&self) -> bool {
        self.enable
            || self.disable
            || self.interval_secs.is_some()
            || self.auto_stage.is_some()
            || self.auto_apply_when_idle.is_some()
            || self.channel.is_some()
            || self.manifest_url.is_some()
            || self.require_signature.is_some()
    }
}

/// Arguments for `sahasra update check`.
#[derive(Args, Debug, Clone)]
pub struct UpdateCheckArgs {
    /// Release channel to query (`stable`, `beta`, or `nightly`).
    #[arg(long, value_enum)]
    pub channel: Option<CliOtaChannel>,

    /// Optional custom release manifest URL overriding the channel default.
    #[arg(long, value_name = "URL")]
    pub manifest_url: Option<String>,
}

/// Arguments for `sahasra update stage`.
#[derive(Args, Debug, Clone)]
pub struct UpdateStageArgs {
    /// Target release version string to stage (e.g. `1.1.0`).
    #[arg(long, value_name = "VER")]
    pub version: Option<String>,

    /// Direct release artifact URL to download and stage.
    #[arg(long, value_name = "URL")]
    pub artifact_url: Option<String>,

    /// Expected SHA-256 hex digest for artifact verification.
    #[arg(long, value_name = "HEX")]
    pub sha256: Option<String>,

    /// Base64-encoded Ed25519 signature (`--signature` or `--signature-b64`).
    #[arg(long, alias = "signature-b64", value_name = "B64")]
    pub signature: Option<String>,

    /// Optional custom release manifest URL to resolve staging metadata from.
    #[arg(long, value_name = "URL")]
    pub manifest_url: Option<String>,

    /// Optional Base64-encoded Ed25519 verifying public key (`--public-key` or `--public-key-b64`).
    #[arg(long, alias = "public-key-b64", value_name = "B64")]
    pub public_key: Option<String>,
}

/// Arguments for `sahasra update apply`.
#[derive(Args, Debug, Clone)]
pub struct UpdateApplyArgs {
    /// Defer atomic binary swap while Hands or Watchers are busy (`true` or `false`).
    #[arg(
        long,
        value_name = "BOOL",
        num_args = 0..=1,
        default_missing_value = "true",
        action = ArgAction::Set
    )]
    pub defer_while_busy: Option<bool>,

    /// Force immediate apply even when busy sessions are active.
    #[arg(long)]
    pub force: bool,

    /// Validate staged binary, checksums, and checkpoints without swapping.
    #[arg(long)]
    pub dry_run: bool,
}

/// Arguments for `sahasra reload`.
#[derive(Args, Debug, Clone)]
pub struct ReloadArgs {
    /// Optional path to `config.toml` to hot-reload without restarting active Hands.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Optional directory of Enclave `.toml` profiles to hot-reload.
    #[arg(long, value_name = "DIR")]
    pub enclaves_dir: Option<PathBuf>,
}

/// Script engine kind flag accepted by `sahasra script save` and `sahasra script run`.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliScriptKind {
    /// Zero-browser declarative HTTP/TLS protocol pipeline (`protocol_pipeline`).
    #[default]
    #[value(name = "protocol_pipeline", aliases = ["pipeline", "protocol-pipeline"])]
    ProtocolPipeline,
    /// Local Python 3 script (`python`).
    #[value(name = "python", alias = "py")]
    Python,
    /// Local Bun runtime script (`bun`).
    #[value(name = "bun")]
    Bun,
    /// Local Node.js runtime script (`node`, alias `nodejs`).
    #[value(name = "node", alias = "nodejs")]
    Node,
    /// Local POSIX shell script (`shell`, alias `sh`).
    #[value(name = "shell", alias = "sh")]
    Shell,
}

impl From<CliScriptKind> for ScriptKindDto {
    fn from(value: CliScriptKind) -> Self {
        match value {
            CliScriptKind::ProtocolPipeline => Self::ProtocolPipeline,
            CliScriptKind::Python => Self::Python,
            CliScriptKind::Bun => Self::Bun,
            CliScriptKind::Node => Self::Node,
            CliScriptKind::Shell => Self::Shell,
        }
    }
}

/// Arguments for `sahasra script <COMMAND>`.
#[derive(Args, Debug, Clone)]
pub struct ScriptArgs {
    /// Script engine subcommand to execute.
    #[command(subcommand)]
    pub command: ScriptCommand,
}

/// Subcommands under `sahasra script`.
#[derive(Subcommand, Debug, Clone)]
pub enum ScriptCommand {
    /// List registered built-in and user scripts.
    List,

    /// Inspect full source content or pipeline specification of a script.
    Get {
        /// Registered script identifier name.
        #[arg(value_name = "NAME")]
        name: String,
    },

    /// Save or update a user script or declarative protocol pipeline in `sahasrad`.
    Save(ScriptSaveArgs),

    /// Delete a user script from `sahasrad`.
    Delete {
        /// Registered script identifier name.
        #[arg(value_name = "NAME")]
        name: String,
    },

    /// Execute a registered script or inline pipeline/file in zero-browser mode.
    Run(ScriptRunArgs),

    /// Record live browser HTTP traffic into a zero-browser protocol pipeline (`start`, `status`, `stop`).
    Record(ScriptRecordArgs),
}

/// Arguments for `sahasra script save`.
#[derive(Args, Debug, Clone)]
pub struct ScriptSaveArgs {
    /// Unique script identifier name.
    #[arg(value_name = "NAME")]
    pub name: String,

    /// Script runtime kind (`protocol_pipeline`, `python`, `bun`, `node`, or `shell`).
    #[arg(long, value_enum, value_name = "KIND")]
    pub kind: CliScriptKind,

    /// Path to a source script file (`python`, `bun`, `node`, `shell`, or raw content).
    #[arg(long, value_name = "PATH", conflicts_with = "pipeline_file")]
    pub file: Option<PathBuf>,

    /// Path to a TOML or JSON protocol pipeline specification file.
    #[arg(long, value_name = "TOML_OR_JSON", conflicts_with = "file")]
    pub pipeline_file: Option<PathBuf>,

    /// Optional human-readable description of the script.
    #[arg(long, value_name = "TEXT")]
    pub description: Option<String>,

    /// Repeatable categorization tag (`--tag checkout --tag turbo`).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
}

/// Arguments for `sahasra script run`.
#[derive(Args, Debug, Clone)]
pub struct ScriptRunArgs {
    /// Optional registered script name to execute.
    #[arg(value_name = "NAME")]
    pub name: Option<String>,

    /// Path to an ad-hoc script file to run inline.
    #[arg(long, value_name = "PATH")]
    pub file: Option<PathBuf>,

    /// Optional script runtime kind (`protocol_pipeline`, `python`, `bun`, `node`, or `shell`).
    #[arg(long, value_enum, value_name = "KIND")]
    pub kind: Option<CliScriptKind>,

    /// Path to a TOML or JSON protocol pipeline specification file to run inline.
    #[arg(long, value_name = "TOML_OR_JSON")]
    pub pipeline_file: Option<PathBuf>,

    /// Target Enclave name for proxy routing, session cookies, and policy enforcement.
    #[arg(long, value_name = "NAME")]
    pub enclave: Option<String>,

    /// Optional existing browser Hand ID whose live cookies/session seed the script run.
    #[arg(long, value_name = "ID")]
    pub source_hand: Option<String>,

    /// Repeatable template/environment variable in `KEY=VALUE` format.
    #[arg(long = "var", value_name = "KEY=VALUE")]
    pub vars: Vec<String>,

    /// Maximum execution timeout in milliseconds.
    #[arg(long, value_name = "N")]
    pub timeout_ms: Option<u64>,

    /// Disable automatic browser materialization when the script triggers human payment handoff.
    #[arg(long)]
    pub no_handoff: bool,

    /// Disable local OS desktop notification on human handoff.
    #[arg(long)]
    pub no_notify: bool,
}

/// Arguments for `sahasra script record <ACTION>`.
#[derive(Args, Debug, Clone)]
pub struct ScriptRecordArgs {
    /// Zero-browser recorder action to execute (`start`, `status`, or `stop`).
    #[command(subcommand)]
    pub command: ScriptRecordCommand,
}

/// Subcommands under `sahasra script record`.
#[derive(Subcommand, Debug, Clone)]
pub enum ScriptRecordCommand {
    /// Start capturing HTTP/Fetch/XHR exchanges on a running browser Hand.
    Start(ScriptRecordStartArgs),

    /// Inspect live Zero-Browser Recorder capture status and buffered exchanges for a Hand.
    Status {
        /// Target Hand ID (e.g. `h1`) or unique Hand name.
        #[arg(value_name = "HAND_ID")]
        hand_id: String,
    },

    /// Stop recording, synthesize a zero-browser protocol pipeline TOML, and optionally save script/cookies.
    Stop(ScriptRecordStopArgs),
}

/// Arguments for `sahasra script record start`.
#[derive(Args, Debug, Clone)]
pub struct ScriptRecordStartArgs {
    /// Target Hand ID (e.g. `h1`) or unique Hand name.
    #[arg(value_name = "HAND_ID")]
    pub hand_id: String,

    /// Repeatable host allowlist filter (`--host shop.example.com --host api.shop.example.com`).
    #[arg(long = "host", value_name = "HOST")]
    pub hosts: Vec<String>,

    /// Include static assets (CSS, JS, images, fonts) instead of ignoring them.
    #[arg(long)]
    pub include_static: bool,

    /// Maximum number of HTTP exchanges to buffer during capture.
    #[arg(long, value_name = "N")]
    pub max_entries: Option<usize>,
}

/// Arguments for `sahasra script record stop`.
#[derive(Args, Debug, Clone)]
pub struct ScriptRecordStopArgs {
    /// Target Hand ID (e.g. `h1`) or unique Hand name.
    #[arg(value_name = "HAND_ID")]
    pub hand_id: String,

    /// Script identifier name embedded in the synthesized pipeline (and saved when `--save-script` is set).
    #[arg(long, value_name = "SCRIPT_NAME")]
    pub name: Option<String>,

    /// Optional human-readable description for the synthesized protocol pipeline.
    #[arg(long, value_name = "DESC")]
    pub description: Option<String>,

    /// Save the synthesized protocol pipeline directly into `sahasrad`'s script catalog.
    #[arg(long)]
    pub save_script: bool,

    /// Skip saving captured Hand cookies into the Enclave Vault session store.
    #[arg(long)]
    pub no_save_cookies: bool,

    /// Vault session key used when storing captured cookies.
    #[arg(long, value_name = "KEY")]
    pub vault_session_key: Option<String>,

    /// Minimum HTTP response status code to include in pipeline synthesis (`100..=599`).
    #[arg(long, value_name = "U16")]
    pub min_status: Option<u16>,

    /// Maximum HTTP response status code to include in pipeline synthesis (`100..=599`).
    #[arg(long, value_name = "U16")]
    pub max_status: Option<u16>,

    /// Optional output `.toml` file path where the synthesized `pipeline_toml` will be written.
    #[arg(long, value_name = "PATH")]
    pub out: Option<PathBuf>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use clap::CommandFactory as _;

    use super::*;

    #[test]
    fn clap_command_definition_has_no_conflicts() {
        Cli::command().debug_assert();
    }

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
                assert!(args.driver.is_none());
                assert_eq!(args.ram_budget, Some(4096));
                assert_eq!(args.max_hands, Some(10));
                assert_eq!(args.config, Some(PathBuf::from("/tmp/config.toml")));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_start_driver_and_hand_create_eco_flags() {
        let start_sim = Cli::try_parse_from(["sahasra", "start", "--driver", "simulated"]).unwrap();
        match start_sim.command {
            Command::Start(args) => {
                assert_eq!(args.driver, Some(CliDaemonDriverKind::Simulated));
                assert_eq!(
                    args.driver.map(CliDaemonDriverKind::as_str),
                    Some("simulated")
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let start_chr = Cli::try_parse_from(["sahasra", "start", "--driver", "chromium"]).unwrap();
        match start_chr.command {
            Command::Start(args) => {
                assert_eq!(args.driver, Some(CliDaemonDriverKind::Chromium));
                assert_eq!(
                    args.driver.map(CliDaemonDriverKind::as_str),
                    Some("chromium")
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }

        assert!(Cli::try_parse_from(["sahasra", "start", "--driver", "invalid"]).is_err());

        let eco_create = Cli::try_parse_from([
            "sahasra",
            "hand",
            "create",
            "--name",
            "fast-reader",
            "--engine",
            "eco",
            "--url",
            "https://example.com",
        ])
        .unwrap();
        match eco_create.command {
            Command::Hand(HandArgs {
                command: HandCommand::Create(args),
            }) => {
                assert_eq!(args.name, "fast-reader");
                assert_eq!(args.engine, CliEngineMode::Eco);
                assert_eq!(EngineMode::from(args.engine), EngineMode::Eco);
                assert_eq!(args.url.as_deref(), Some("https://example.com"));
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
    fn parses_drag_subcommand_with_both_handles() {
        let cli =
            Cli::try_parse_from(["sahasra", "act", "h1", "drag", "@h1:e5", "@h1:e6"]).unwrap();
        let Command::Act(args) = cli.command else {
            panic!("expected act command");
        };
        assert_eq!(args.hand, "h1");
        assert_eq!(
            ActKind::from(args.action),
            ActKind::Drag {
                handle: "@h1:e5".to_owned(),
                target_handle: "@h1:e6".to_owned(),
            }
        );
        assert!(Cli::try_parse_from(["sahasra", "act", "h1", "drag", "@h1:e5"]).is_err());
    }

    #[test]
    fn parses_native_form_action_subcommands() {
        let handle = || "@h1:e5".to_owned();
        let cases = [
            ("clear", ActKind::Clear { handle: handle() }),
            ("check", ActKind::Check { handle: handle() }),
            ("uncheck", ActKind::Uncheck { handle: handle() }),
            ("focus", ActKind::Focus { handle: handle() }),
            ("double-click", ActKind::DoubleClick { handle: handle() }),
            (
                "fill",
                ActKind::Fill {
                    handle: handle(),
                    text: String::new(),
                },
            ),
        ];
        for (subcommand, expected) in cases {
            let mut argv = vec!["sahasra", "act", "h1", subcommand, "@h1:e5"];
            if subcommand == "fill" {
                argv.push("");
            }
            let cli = Cli::try_parse_from(argv).unwrap();
            let Command::Act(parsed) = cli.command else {
                panic!("expected act command");
            };
            assert_eq!(ActKind::from(parsed.action), expected);
        }
    }

    #[test]
    fn parses_wave_l_rich_act_subcommands_into_act_kind() {
        let cases: &[(&[&str], ActKind)] = &[
            (
                &["sahasra", "act", "h1", "hover", "@h1:e7"],
                ActKind::Hover {
                    handle: "@h1:e7".to_owned(),
                },
            ),
            (
                &["sahasra", "act", "h1", "select", "@h1:e8", "USD"],
                ActKind::Select {
                    handle: "@h1:e8".to_owned(),
                    value: "USD".to_owned(),
                },
            ),
            (
                &["sahasra", "act", "h1", "scroll"],
                ActKind::Scroll {
                    handle: None,
                    delta_x: 0,
                    delta_y: 400,
                },
            ),
            (
                &[
                    "sahasra", "act", "h1", "scroll", "--dx", "-120", "--dy", "600",
                ],
                ActKind::Scroll {
                    handle: None,
                    delta_x: -120,
                    delta_y: 600,
                },
            ),
            (
                &["sahasra", "act", "h1", "scroll", "--handle", "@h1:e9"],
                ActKind::Scroll {
                    handle: Some("@h1:e9".to_owned()),
                    delta_x: 0,
                    delta_y: 0,
                },
            ),
            (
                &["sahasra", "act", "h1", "wait-text", "Order confirmed"],
                ActKind::WaitForText {
                    text: "Order confirmed".to_owned(),
                    absent: false,
                    timeout_ms: 5_000,
                },
            ),
            (
                &[
                    "sahasra",
                    "act",
                    "h1",
                    "wait-text",
                    "Loading...",
                    "--absent",
                    "--timeout-ms",
                    "8000",
                ],
                ActKind::WaitForText {
                    text: "Loading...".to_owned(),
                    absent: true,
                    timeout_ms: 8_000,
                },
            ),
            (
                &[
                    "sahasra",
                    "act",
                    "h1",
                    "wait-url",
                    "/checkout",
                    "--timeout-ms",
                    "3000",
                ],
                ActKind::WaitForUrl {
                    pattern: "/checkout".to_owned(),
                    timeout_ms: 3_000,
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
    fn parses_selector_wait_states() {
        use sahasra_core::SelectorState;

        let command = ["sahasra", "act", "h1", "wait-selector", "#spinner"];
        for (extra, state) in [
            (&[][..], SelectorState::Attached),
            (&["--state", "hidden"][..], SelectorState::Hidden),
            (&["--state", "detached"][..], SelectorState::Detached),
            (&["--state", "visible"][..], SelectorState::Visible),
        ] {
            let cli =
                Cli::try_parse_from(command.into_iter().chain(extra.iter().copied())).unwrap();
            let Command::Act(args) = cli.command else {
                panic!("expected act")
            };
            assert_eq!(
                ActKind::from(args.action),
                ActKind::WaitForSelector {
                    state,
                    selector: "#spinner".to_owned(),
                    timeout_ms: 5_000,
                }
            );
        }
        assert!(Cli::try_parse_from(command.into_iter().chain(["--state", "gone"])).is_err());
    }

    #[test]
    fn parses_mcp_and_print_config() {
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
                assert_eq!(args.profile, McpProfile::Full);
                assert!(args.subcommand.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let mcp_core = Cli::try_parse_from(["sahasra", "mcp", "--profile", "core"]).unwrap();
        match mcp_core.command {
            Command::Mcp(args) => {
                assert_eq!(args.profile, McpProfile::Core);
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

        let trimmed_allow =
            Cli::try_parse_from(["sahasra", "mcp", "--enclave-allow", " work , default "]).unwrap();
        match trimmed_allow.command {
            Command::Mcp(args) => {
                assert_eq!(args.enclave_allow, vec!["work", "default"]);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let empty_allow = Cli::try_parse_from(["sahasra", "mcp", "--enclave-allow", ""]).unwrap();
        match empty_allow.command {
            Command::Mcp(args) => {
                assert!(!args.enclave_allow.is_empty());
                assert_eq!(args.enclave_allow, vec![""]);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let comma_only_allow =
            Cli::try_parse_from(["sahasra", "mcp", "--enclave-allow", " , "]).unwrap();
        match comma_only_allow.command {
            Command::Mcp(args) => {
                assert!(!args.enclave_allow.is_empty());
                assert_eq!(args.enclave_allow, vec!["", ""]);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_hand_hibernate_and_migrate_flags() {
        let hib = Cli::try_parse_from([
            "sahasra",
            "hand",
            "hibernate",
            "h1",
            "--reason",
            "memory pressure",
        ])
        .unwrap();
        match hib.command {
            Command::Hand(HandArgs {
                command: HandCommand::Hibernate { hand, reason },
            }) => {
                assert_eq!(hand, "h1");
                assert_eq!(reason.as_deref(), Some("memory pressure"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let hib_plain = Cli::try_parse_from(["sahasra", "hand", "hibernate", "h2"]).unwrap();
        match hib_plain.command {
            Command::Hand(HandArgs {
                command: HandCommand::Hibernate { hand, reason },
            }) => {
                assert_eq!(hand, "h2");
                assert!(reason.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let mig = Cli::try_parse_from([
            "sahasra",
            "--json",
            "hand",
            "migrate",
            "h1",
            "--to",
            "eco",
            "--engine",
            "obscura",
            "--reason",
            "idle savings",
        ])
        .unwrap();
        assert!(mig.json);
        match mig.command {
            Command::Hand(HandArgs {
                command: HandCommand::Migrate(args),
            }) => {
                assert_eq!(args.hand, "h1");
                assert_eq!(args.to, CliEngineMode::Eco);
                assert_eq!(args.engine.as_deref(), Some("obscura"));
                assert_eq!(args.reason.as_deref(), Some("idle savings"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_dag_subcommands_and_orchestrate_alias() {
        let run = Cli::try_parse_from([
            "sahasra",
            "--json",
            "dag",
            "run",
            "workflow.toml",
            "--enclave",
            "research",
            "--max-parallel",
            "4",
        ])
        .unwrap();
        assert!(run.json);
        match run.command {
            Command::Dag(DagArgs {
                command: DagCommand::Run(args),
            }) => {
                assert_eq!(args.manifest, PathBuf::from("workflow.toml"));
                assert_eq!(args.enclave.as_deref(), Some("research"));
                assert_eq!(args.max_parallel, Some(4));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // `orchestrate` remains a visible alias for `dag`.
        let alias =
            Cli::try_parse_from(["sahasra", "orchestrate", "run", "workflow.json"]).unwrap();
        match alias.command {
            Command::Dag(DagArgs {
                command: DagCommand::Run(args),
            }) => {
                assert_eq!(args.manifest, PathBuf::from("workflow.json"));
                assert!(args.enclave.is_none());
                assert!(args.max_parallel.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let status = Cli::try_parse_from(["sahasra", "dag", "status", "run-42"]).unwrap();
        match status.command {
            Command::Dag(DagArgs {
                command: DagCommand::Status { run_id },
            }) => assert_eq!(run_id, "run-42"),
            other => panic!("unexpected command: {other:?}"),
        }

        let list = Cli::try_parse_from(["sahasra", "dag", "list"]).unwrap();
        assert!(matches!(
            list.command,
            Command::Dag(DagArgs {
                command: DagCommand::List
            })
        ));

        let approve = Cli::try_parse_from([
            "sahasra",
            "dag",
            "approve",
            "run-42",
            "--node",
            "gate-1",
            "--reject",
            "--note",
            "manual deny",
        ])
        .unwrap();
        match approve.command {
            Command::Dag(DagArgs {
                command: DagCommand::Approve(args),
            }) => {
                assert_eq!(args.run_id, "run-42");
                assert_eq!(args.node, "gate-1");
                assert!(args.reject);
                assert_eq!(args.note.as_deref(), Some("manual deny"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_exec_and_env_subcommands() {
        let exec_cmd = Cli::try_parse_from([
            "sahasra",
            "exec",
            "--enclave",
            "dev",
            "--timeout-secs",
            "30",
            "--dry-run",
            "--proxy",
            "127.0.0.1:8888",
            "--json",
            "--",
            "curl",
            "-s",
            "https://example.com",
        ])
        .unwrap();
        assert!(exec_cmd.json);
        match exec_cmd.command {
            Command::Exec(args) => {
                assert_eq!(args.enclave, "dev");
                assert_eq!(args.timeout_secs, Some(30));
                assert!(args.dry_run);
                assert_eq!(args.proxy.as_deref(), Some("127.0.0.1:8888"));
                assert_eq!(args.command, vec!["curl", "-s", "https://example.com"]);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let env_fish = Cli::try_parse_from([
            "sahasra",
            "env",
            "--enclave",
            "staging",
            "--shell",
            "fish",
            "--proxy",
            "http://127.0.0.1:9000",
            "--json",
        ])
        .unwrap();
        assert!(env_fish.json);
        match env_fish.command {
            Command::Env(args) => {
                assert_eq!(args.enclave, "staging");
                assert_eq!(args.shell, CliShellKind::Fish);
                assert_eq!(args.proxy.as_deref(), Some("http://127.0.0.1:9000"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let env_pwsh = Cli::try_parse_from(["sahasra", "env", "--shell", "pwsh"]).unwrap();
        match env_pwsh.command {
            Command::Env(args) => {
                assert_eq!(args.enclave, "default");
                assert_eq!(args.shell, CliShellKind::Powershell);
                assert!(args.proxy.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_sync_subcommands() {
        let sync_create = Cli::try_parse_from([
            "sahasra",
            "--json",
            "sync",
            "create",
            "--leader",
            "h1",
            "--followers",
            "h2,h3",
            "--jitter-ms",
            "120",
        ])
        .unwrap();
        assert!(sync_create.json);
        match sync_create.command {
            Command::Sync(SyncArgs {
                command: SyncCommand::Create(args),
            }) => {
                assert_eq!(args.leader, "h1");
                assert_eq!(args.followers, vec!["h2", "h3"]);
                assert_eq!(args.jitter_ms, Some(120));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let sync_list = Cli::try_parse_from(["sahasra", "sync", "list"]).unwrap();
        assert!(matches!(
            sync_list.command,
            Command::Sync(SyncArgs {
                command: SyncCommand::List
            })
        ));

        let sync_bc = Cli::try_parse_from([
            "sahasra",
            "sync",
            "broadcast",
            "grp-1",
            "--action",
            "type",
            "--target",
            "@h1:e4",
            "--template",
            "{{email}}",
        ])
        .unwrap();
        match sync_bc.command {
            Command::Sync(SyncArgs {
                command: SyncCommand::Broadcast(args),
            }) => {
                assert_eq!(args.group_id, "grp-1");
                assert_eq!(args.action, "type");
                assert_eq!(args.target.as_deref(), Some("@h1:e4"));
                assert_eq!(args.template.as_deref(), Some("{{email}}"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_dag_resume_engines_and_enclave_isolation() {
        let resume =
            Cli::try_parse_from(["sahasra", "dag", "resume", "run-99", "--concurrency", "6"])
                .unwrap();
        match resume.command {
            Command::Dag(DagArgs {
                command:
                    DagCommand::Resume {
                        run_id,
                        concurrency,
                    },
            }) => {
                assert_eq!(run_id, "run-99");
                assert_eq!(concurrency, Some(6));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let resume_default = Cli::try_parse_from(["sahasra", "dag", "resume", "run-100"]).unwrap();
        match resume_default.command {
            Command::Dag(DagArgs {
                command:
                    DagCommand::Resume {
                        run_id,
                        concurrency,
                    },
            }) => {
                assert_eq!(run_id, "run-100");
                assert!(concurrency.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let engines = Cli::try_parse_from(["sahasra", "--json", "engines"]).unwrap();
        assert!(engines.json);
        assert!(matches!(engines.command, Command::Engines));

        let iso = Cli::try_parse_from(["sahasra", "enclave", "isolation", "staging"]).unwrap();
        match iso.command {
            Command::Enclave(EnclaveArgs {
                command: EnclaveCommand::Isolation { name },
            }) => assert_eq!(name, "staging"),
            other => panic!("unexpected command: {other:?}"),
        }

        let clone_default =
            Cli::try_parse_from(["sahasra", "enclave", "clone", "src", "dst"]).unwrap();
        match clone_default.command {
            Command::Enclave(EnclaveArgs {
                command:
                    EnclaveCommand::Clone {
                        source,
                        destination,
                        data_dir,
                    },
            }) => {
                assert_eq!(source, "src");
                assert_eq!(destination, "dst");
                assert!(data_dir.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let clone_with_dir = Cli::try_parse_from([
            "sahasra",
            "--json",
            "enclave",
            "clone",
            "alpha",
            "beta",
            "--data-dir",
            "/tmp/sahasra-home",
        ])
        .unwrap();
        assert!(clone_with_dir.json);
        match clone_with_dir.command {
            Command::Enclave(EnclaveArgs {
                command:
                    EnclaveCommand::Clone {
                        source,
                        destination,
                        data_dir,
                    },
            }) => {
                assert_eq!(source, "alpha");
                assert_eq!(destination, "beta");
                assert_eq!(data_dir, Some(PathBuf::from("/tmp/sahasra-home")));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_audit_export_subcommand() {
        let audit_default = Cli::try_parse_from(["sahasra", "audit", "export"]).unwrap();
        match audit_default.command {
            Command::Audit(AuditArgs {
                command:
                    AuditCommand::Export {
                        format,
                        enclave,
                        limit,
                        out,
                    },
            }) => {
                assert_eq!(format, CliAuditFormat::Jsonl);
                assert_eq!(format.as_str(), "jsonl");
                assert!(enclave.is_none());
                assert!(limit.is_none());
                assert!(out.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let audit_csv = Cli::try_parse_from([
            "sahasra",
            "audit",
            "export",
            "--format",
            "csv",
            "--enclave",
            "prod",
            "--limit",
            "50",
            "--out",
            "/tmp/audit.csv",
        ])
        .unwrap();
        match audit_csv.command {
            Command::Audit(AuditArgs {
                command:
                    AuditCommand::Export {
                        format,
                        enclave,
                        limit,
                        out,
                    },
            }) => {
                assert_eq!(format, CliAuditFormat::Csv);
                assert_eq!(format.as_str(), "csv");
                assert_eq!(enclave.as_deref(), Some("prod"));
                assert_eq!(limit, Some(50));
                assert_eq!(out, Some(PathBuf::from("/tmp/audit.csv")));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_api_subcommand_and_body_aliases() {
        let api_post = Cli::try_parse_from([
            "sahasra",
            "--json",
            "api",
            "POST",
            "https://api.example.com/v1/items",
            "--enclave",
            "dev",
            "--hand-id",
            "h-api-1",
            "-H",
            "Authorization: Bearer tok",
            "--header",
            "X-Trace: 123",
            "--json-body",
            "{\"ok\":true}",
            "--graphql",
            "query { ping }",
            "--graphql-vars",
            "{\"id\":1}",
            "--timeout-ms",
            "5000",
            "--max-response-bytes",
            "65536",
        ])
        .unwrap();
        assert!(api_post.json);
        match api_post.command {
            Command::Api(args) => {
                assert_eq!(args.method, CliApiHttpMethod::Post);
                assert_eq!(ApiHttpMethod::from(args.method), ApiHttpMethod::Post);
                assert_eq!(args.url, "https://api.example.com/v1/items");
                assert_eq!(args.enclave.as_deref(), Some("dev"));
                assert_eq!(args.hand_id.as_deref(), Some("h-api-1"));
                assert_eq!(
                    args.headers,
                    vec!["Authorization: Bearer tok", "X-Trace: 123"]
                );
                assert_eq!(args.body.as_deref(), Some("{\"ok\":true}"));
                assert_eq!(args.graphql.as_deref(), Some("query { ping }"));
                assert_eq!(args.graphql_vars.as_deref(), Some("{\"id\":1}"));
                assert_eq!(args.timeout_ms, Some(5000));
                assert_eq!(args.max_response_bytes, Some(65536));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let api_data = Cli::try_parse_from([
            "sahasra",
            "api",
            "patch",
            "https://api.example.com/v1/items/1",
            "--data",
            "{\"name\":\"x\"}",
        ])
        .unwrap();
        match api_data.command {
            Command::Api(args) => {
                assert_eq!(args.method, CliApiHttpMethod::Patch);
                assert_eq!(ApiHttpMethod::from(args.method), ApiHttpMethod::Patch);
                assert_eq!(args.body.as_deref(), Some("{\"name\":\"x\"}"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let api_body = Cli::try_parse_from([
            "sahasra",
            "api",
            "put",
            "https://api.example.com/v1/items/1",
            "--body",
            "{\"a\":1}",
        ])
        .unwrap();
        match api_body.command {
            Command::Api(args) => {
                assert_eq!(args.method, CliApiHttpMethod::Put);
                assert_eq!(ApiHttpMethod::from(args.method), ApiHttpMethod::Put);
                assert_eq!(args.body.as_deref(), Some("{\"a\":1}"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_desktop_flags_before_and_after_subcommands() {
        let before = Cli::try_parse_from([
            "sahasra",
            "desktop",
            "--enclave",
            "ops",
            "--hand-id",
            "d1",
            "--approved",
            "--mock",
            "list-windows",
        ])
        .unwrap();
        match before.command {
            Command::Desktop(args) => {
                assert_eq!(args.enclave.as_deref(), Some("ops"));
                assert_eq!(args.hand_id.as_deref(), Some("d1"));
                assert!(args.approved);
                assert!(args.mock);
                assert_eq!(args.command, DesktopCommand::ListWindows);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let click_after = Cli::try_parse_from([
            "sahasra",
            "desktop",
            "click",
            "-120",
            "-45",
            "--button",
            "right",
            "--enclave",
            "ops",
            "--approved",
            "--mock",
        ])
        .unwrap();
        match click_after.command {
            Command::Desktop(args) => {
                assert_eq!(args.enclave.as_deref(), Some("ops"));
                assert!(args.approved);
                assert!(args.mock);
                assert_eq!(
                    args.command,
                    DesktopCommand::Click {
                        x: -120,
                        y: -45,
                        button: "right".to_owned(),
                    }
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_desktop_focus_type_key_and_axtree() {
        let focus = Cli::try_parse_from(["sahasra", "desktop", "focus", "Safari"]).unwrap();
        match focus.command {
            Command::Desktop(args) => {
                assert_eq!(
                    args.command,
                    DesktopCommand::Focus {
                        app_name: "Safari".to_owned(),
                    }
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let typed = Cli::try_parse_from(["sahasra", "desktop", "type", "hello world"]).unwrap();
        match typed.command {
            Command::Desktop(args) => {
                assert_eq!(
                    args.command,
                    DesktopCommand::Type {
                        text: "hello world".to_owned(),
                    }
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let key =
            Cli::try_parse_from(["sahasra", "desktop", "key", "s", "--modifiers", "cmd,shift"])
                .unwrap();
        match key.command {
            Command::Desktop(args) => {
                assert_eq!(
                    args.command,
                    DesktopCommand::Key {
                        key: "s".to_owned(),
                        modifiers: vec!["cmd".to_owned(), "shift".to_owned()],
                    }
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let axtree =
            Cli::try_parse_from(["sahasra", "desktop", "axtree", "Finder", "--max-depth", "5"])
                .unwrap();
        match axtree.command {
            Command::Desktop(args) => {
                assert_eq!(
                    args.command,
                    DesktopCommand::ReadAccessibilityTree {
                        app_name: "Finder".to_owned(),
                        max_depth: 5,
                    }
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_license_subcommands() {
        let lic_activate =
            Cli::try_parse_from(["sahasra", "license", "activate", "SAHASRA-LIC-V1.abc"]).unwrap();
        match lic_activate.command {
            Command::License(LicenseArgs {
                command: LicenseCommand::Activate { key },
            }) => assert_eq!(key, "SAHASRA-LIC-V1.abc"),
            other => panic!("unexpected command: {other:?}"),
        }

        let lic_verify =
            Cli::try_parse_from(["sahasra", "license", "verify", "/tmp/dev.key"]).unwrap();
        match lic_verify.command {
            Command::License(LicenseArgs {
                command: LicenseCommand::Verify { key },
            }) => assert_eq!(key, "/tmp/dev.key"),
            other => panic!("unexpected command: {other:?}"),
        }

        let lic_issue_default = Cli::try_parse_from(["sahasra", "license", "issue-dev"]).unwrap();
        match lic_issue_default.command {
            Command::License(LicenseArgs {
                command:
                    LicenseCommand::IssueDev {
                        edition,
                        holder,
                        seats,
                        days,
                        out,
                    },
            }) => {
                assert_eq!(edition, CliEdition::Pro);
                assert_eq!(Edition::from(edition), Edition::Pro);
                assert_eq!(holder, "dev@local.sahasra");
                assert_eq!(seats, 1);
                assert_eq!(days, 30);
                assert!(out.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let lic_issue = Cli::try_parse_from([
            "sahasra",
            "license",
            "issue-dev",
            "--edition",
            "cloud-hybrid",
            "--holder",
            "qa@sahasra.dev",
            "--seats",
            "5",
            "--days",
            "90",
            "--out",
            "/tmp/dev.key",
        ])
        .unwrap();
        match lic_issue.command {
            Command::License(LicenseArgs {
                command:
                    LicenseCommand::IssueDev {
                        edition,
                        holder,
                        seats,
                        days,
                        out,
                    },
            }) => {
                assert_eq!(edition, CliEdition::CloudHybrid);
                assert_eq!(Edition::from(edition), Edition::CloudHybrid);
                assert_eq!(holder, "qa@sahasra.dev");
                assert_eq!(seats, 5);
                assert_eq!(days, 90);
                assert_eq!(out, Some(PathBuf::from("/tmp/dev.key")));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_fleet_list_add_and_remove() {
        let fleet_list = Cli::try_parse_from(["sahasra", "fleet", "list"]).unwrap();
        assert!(matches!(
            fleet_list.command,
            Command::Fleet(FleetArgs {
                command: FleetCommand::List
            })
        ));

        let fleet_add = Cli::try_parse_from([
            "sahasra",
            "fleet",
            "add",
            "--id",
            "node-us-1",
            "--region",
            "us-east-1",
            "--endpoint-url",
            "https://node1.sahasra.cloud",
            "--ram-mb",
            "16384",
            "--used-ram-mb",
            "2048",
            "--active-hands",
            "3",
            "--max-hands",
            "32",
            "--engines",
            "chromium,obscura,lightpanda",
            "--health",
            "degraded",
            "--label",
            "tier=gpu",
            "--label",
            "az=1a",
        ])
        .unwrap();
        match fleet_add.command {
            Command::Fleet(FleetArgs {
                command: FleetCommand::Add(args),
            }) => {
                assert_eq!(args.node_id, "node-us-1");
                assert_eq!(args.region, "us-east-1");
                assert_eq!(args.endpoint, "https://node1.sahasra.cloud");
                assert_eq!(args.total_ram_mb, 16384);
                assert_eq!(args.used_ram_mb, Some(2048));
                assert_eq!(args.active_hands, Some(3));
                assert_eq!(args.max_hands, 32);
                assert_eq!(
                    args.engines
                        .into_iter()
                        .map(BrowserEngine::from)
                        .collect::<Vec<_>>(),
                    vec![
                        BrowserEngine::Chromium,
                        BrowserEngine::Obscura,
                        BrowserEngine::Lightpanda,
                    ]
                );
                assert_eq!(
                    args.health.map(CloudNodeHealth::from),
                    Some(CloudNodeHealth::Degraded)
                );
                assert_eq!(args.labels, vec!["tier=gpu", "az=1a"]);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let fleet_remove =
            Cli::try_parse_from(["sahasra", "fleet", "remove", "node-us-1"]).unwrap();
        match fleet_remove.command {
            Command::Fleet(FleetArgs {
                command: FleetCommand::Remove { node_id },
            }) => assert_eq!(node_id, "node-us-1"),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_fleet_plan_and_rbac_subcommands() {
        let fleet_plan = Cli::try_parse_from([
            "sahasra",
            "fleet",
            "plan",
            "--enclave",
            "scrape",
            "--ram-mb",
            "512",
            "--mode",
            "cloud-on-pressure",
            "--region",
            "eu-west-1",
        ])
        .unwrap();
        match fleet_plan.command {
            Command::Fleet(FleetArgs {
                command: FleetCommand::Plan(args),
            }) => {
                assert_eq!(args.enclave.as_deref(), Some("scrape"));
                assert_eq!(args.estimated_ram_mb, 512);
                assert_eq!(
                    args.mode.map(OverflowMode::from),
                    Some(OverflowMode::CloudOnPressure)
                );
                assert_eq!(args.preferred_region.as_deref(), Some("eu-west-1"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let rbac_status = Cli::try_parse_from(["sahasra", "rbac", "status"]).unwrap();
        assert!(matches!(
            rbac_status.command,
            Command::Rbac(RbacArgs {
                command: RbacCommand::Status
            })
        ));

        let rbac_mint = Cli::try_parse_from([
            "sahasra",
            "rbac",
            "mint",
            "--principal",
            "ci-bot",
            "--role",
            "admin",
            "--enclaves",
            "dev,staging",
            "--ttl-secs",
            "3600",
        ])
        .unwrap();
        match rbac_mint.command {
            Command::Rbac(RbacArgs {
                command: RbacCommand::Mint(args),
            }) => {
                assert_eq!(args.principal, "ci-bot");
                assert_eq!(args.role, CliRbacRole::Admin);
                assert_eq!(RbacRole::from(args.role), RbacRole::Admin);
                assert_eq!(args.enclaves, vec!["dev", "staging"]);
                assert_eq!(args.ttl_secs, Some(3600));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_watch_and_schedule_subcommands_and_example_manifest() {
        let watch = Cli::try_parse_from([
            "sahasra",
            "watch",
            "https://shop.example/item/1",
            "--name",
            "gpu-drop",
            "--enclave",
            "shop",
            "--until-text",
            "立即购买",
            "--click",
            "立即购买",
            "--click",
            "去结算",
            "--interval-ms",
            "1500",
            "--notify",
            "true",
        ])
        .unwrap();
        match watch.command {
            Command::Watch(args) => {
                assert_eq!(args.url, "https://shop.example/item/1");
                assert_eq!(args.name, "gpu-drop");
                assert_eq!(args.enclave, "shop");
                assert_eq!(args.until_text.as_deref(), Some("立即购买"));
                assert_eq!(args.clicks, vec!["立即购买", "去结算"]);
                assert_eq!(args.interval_ms, 1500);
                assert!(args.notify);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let complete = Cli::try_parse_from([
            "sahasra",
            "schedule",
            "complete",
            "sch-1",
            "--resume-after-verification",
            "--note",
            "solved",
        ])
        .unwrap();
        match complete.command {
            Command::Schedule(ScheduleArgs {
                command: ScheduleCommand::Complete(args),
            }) => {
                assert_eq!(args.schedule_id, "sch-1");
                assert!(args.resume_after_verification);
                assert_eq!(args.note.as_deref(), Some("solved"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/workflows/scheduled-order-watch.toml");
        let raw = std::fs::read_to_string(&manifest_path).unwrap();
        let parsed: crate::client::CreateScheduleRequestDto = toml::from_str(&raw).unwrap();
        assert_eq!(parsed.name, "limited-edition-restock-watch");
        assert_eq!(parsed.pre_payment_actions.len(), 3);
        assert!(parsed.execution_profile.is_none());
        assert!(parsed.protocol_probe.is_none());
        assert!(parsed.protocol_action.is_none());
    }

    #[test]
    fn parses_watch_profile_aliases_and_rejects_invalid() {
        for (raw_profile, expected) in [
            ("standard_browser", CliWatchProfile::StandardBrowser),
            ("standard", CliWatchProfile::StandardBrowser),
            ("turbo_browser", CliWatchProfile::TurboBrowser),
            ("turbo", CliWatchProfile::TurboBrowser),
            ("hybrid_protocol", CliWatchProfile::HybridProtocol),
            ("hybrid", CliWatchProfile::HybridProtocol),
            ("script_pipeline", CliWatchProfile::ScriptPipeline),
            ("script", CliWatchProfile::ScriptPipeline),
            ("script-pipeline", CliWatchProfile::ScriptPipeline),
        ] {
            let parsed = Cli::try_parse_from([
                "sahasra",
                "watch",
                "https://shop.example/item/1",
                "--profile",
                raw_profile,
            ])
            .unwrap();
            match parsed.command {
                Command::Watch(args) => {
                    assert_eq!(args.profile, expected);
                    assert_eq!(
                        ScheduleExecutionProfileDto::from(args.profile),
                        ScheduleExecutionProfileDto::from(expected)
                    );
                }
                other => panic!("unexpected command: {other:?}"),
            }
        }

        // Invalid profile should be rejected by clap.
        assert!(
            Cli::try_parse_from([
                "sahasra",
                "watch",
                "https://shop.example/item/1",
                "--profile",
                "invalid_profile",
            ])
            .is_err()
        );
    }

    #[test]
    fn parses_watch_hybrid_protocol_flags() {
        let hybrid = Cli::try_parse_from([
            "sahasra",
            "--json",
            "watch",
            "https://shop.example/item/99",
            "--name",
            "gpu-hybrid",
            "--enclave",
            "shop",
            "--profile",
            "hybrid",
            "--calibrate-clock",
            "--protocol-probe-url",
            "https://api.shop.example/stock/99",
            "--protocol-probe-json-path",
            "data.available",
            "--protocol-probe-contains",
            "true",
            "--protocol-url",
            "https://api.shop.example/order",
            "--protocol-method",
            "PUT",
            "--protocol-body",
            "{\"sku\":\"99\"}",
            "--protocol-header",
            "Authorization: Bearer tok",
            "--protocol-header",
            "X-Region: us",
            "--checkout-json-path",
            "data.checkout_url",
            "--order-id-json-path",
            "data.order_id",
        ])
        .unwrap();
        assert!(hybrid.json);
        match hybrid.command {
            Command::Watch(args) => {
                assert_eq!(args.profile, CliWatchProfile::HybridProtocol);
                assert!(args.calibrate_clock);
                assert_eq!(
                    args.protocol_probe_url.as_deref(),
                    Some("https://api.shop.example/stock/99")
                );
                assert_eq!(
                    args.protocol_probe_json_path.as_deref(),
                    Some("data.available")
                );
                assert_eq!(args.protocol_probe_contains.as_deref(), Some("true"));
                assert_eq!(
                    args.protocol_url.as_deref(),
                    Some("https://api.shop.example/order")
                );
                assert_eq!(args.protocol_method, "PUT");
                assert_eq!(args.protocol_body.as_deref(), Some("{\"sku\":\"99\"}"));
                assert_eq!(
                    args.protocol_headers,
                    vec!["Authorization: Bearer tok", "X-Region: us"]
                );
                assert_eq!(
                    args.checkout_json_path.as_deref(),
                    Some("data.checkout_url")
                );
                assert_eq!(args.order_id_json_path.as_deref(), Some("data.order_id"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_update_status_check_and_stage_subcommands() {
        let status = Cli::try_parse_from(["sahasra", "--json", "update", "status"]).unwrap();
        assert!(status.json);
        assert!(matches!(
            status.command,
            Command::Update(UpdateArgs {
                command: UpdateCommand::Status
            })
        ));

        let check = Cli::try_parse_from([
            "sahasra",
            "update",
            "check",
            "--channel",
            "nightly",
            "--manifest-url",
            "https://releases.sahasra.dev/nightly.json",
        ])
        .unwrap();
        match check.command {
            Command::Update(UpdateArgs {
                command: UpdateCommand::Check(args),
            }) => {
                assert_eq!(args.channel, Some(CliOtaChannel::Nightly));
                assert_eq!(
                    args.channel.map(OtaChannelDto::from),
                    Some(OtaChannelDto::Nightly)
                );
                assert_eq!(
                    args.manifest_url.as_deref(),
                    Some("https://releases.sahasra.dev/nightly.json")
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let stage = Cli::try_parse_from([
            "sahasra",
            "update",
            "stage",
            "--version",
            "1.1.0",
            "--artifact-url",
            "https://releases.sahasra.dev/sahasrad-1.1.0",
            "--sha256",
            "abcdef0123456789",
            "--signature",
            "c2lnbmF0dXJl",
            "--manifest-url",
            "https://releases.sahasra.dev/stable.json",
            "--public-key",
            "cHVibGlja2V5",
        ])
        .unwrap();
        match stage.command {
            Command::Update(UpdateArgs {
                command: UpdateCommand::Stage(args),
            }) => {
                assert_eq!(args.version.as_deref(), Some("1.1.0"));
                assert_eq!(
                    args.artifact_url.as_deref(),
                    Some("https://releases.sahasra.dev/sahasrad-1.1.0")
                );
                assert_eq!(args.sha256.as_deref(), Some("abcdef0123456789"));
                assert_eq!(args.signature.as_deref(), Some("c2lnbmF0dXJl"));
                assert_eq!(
                    args.manifest_url.as_deref(),
                    Some("https://releases.sahasra.dev/stable.json")
                );
                assert_eq!(args.public_key.as_deref(), Some("cHVibGlja2V5"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_update_apply_rollback_and_reload_subcommands() {
        let apply_eq_false = Cli::try_parse_from([
            "sahasra",
            "update",
            "apply",
            "--defer-while-busy=false",
            "--force",
            "--dry-run",
        ])
        .unwrap();
        match apply_eq_false.command {
            Command::Update(UpdateArgs {
                command: UpdateCommand::Apply(args),
            }) => {
                assert_eq!(args.defer_while_busy, Some(false));
                assert!(args.force);
                assert!(args.dry_run);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let apply_eq_true =
            Cli::try_parse_from(["sahasra", "update", "apply", "--defer-while-busy=true"]).unwrap();
        match apply_eq_true.command {
            Command::Update(UpdateArgs {
                command: UpdateCommand::Apply(args),
            }) => {
                assert_eq!(args.defer_while_busy, Some(true));
                assert!(!args.force);
                assert!(!args.dry_run);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let apply_default = Cli::try_parse_from(["sahasra", "update", "apply"]).unwrap();
        match apply_default.command {
            Command::Update(UpdateArgs {
                command: UpdateCommand::Apply(args),
            }) => {
                assert_eq!(args.defer_while_busy, None);
                assert!(!args.force);
                assert!(!args.dry_run);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let rollback = Cli::try_parse_from(["sahasra", "update", "rollback"]).unwrap();
        assert!(matches!(
            rollback.command,
            Command::Update(UpdateArgs {
                command: UpdateCommand::Rollback
            })
        ));

        let reload = Cli::try_parse_from([
            "sahasra",
            "reload",
            "--config",
            "/etc/sahasra/config.toml",
            "--enclaves-dir",
            "/etc/sahasra/enclaves",
        ])
        .unwrap();
        match reload.command {
            Command::Reload(args) => {
                assert_eq!(args.config, Some(PathBuf::from("/etc/sahasra/config.toml")));
                assert_eq!(
                    args.enclaves_dir,
                    Some(PathBuf::from("/etc/sahasra/enclaves"))
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_script_subcommands_and_flags() {
        let list = Cli::try_parse_from(["sahasra", "script", "list"]).unwrap();
        assert!(matches!(
            list.command,
            Command::Script(ScriptArgs {
                command: ScriptCommand::List
            })
        ));

        let get = Cli::try_parse_from(["sahasra", "script", "get", "flash-drop"]).unwrap();
        match get.command {
            Command::Script(ScriptArgs {
                command: ScriptCommand::Get { name },
            }) => assert_eq!(name, "flash-drop"),
            other => panic!("unexpected command: {other:?}"),
        }

        let save = Cli::try_parse_from([
            "sahasra",
            "--json",
            "script",
            "save",
            "flash-drop",
            "--kind",
            "protocol_pipeline",
            "--pipeline-file",
            "/tmp/drop.toml",
            "--description",
            "Zero-browser flash drop",
            "--tag",
            "checkout",
            "--tag",
            "turbo",
        ])
        .unwrap();
        assert!(save.json);
        match save.command {
            Command::Script(ScriptArgs {
                command: ScriptCommand::Save(args),
            }) => {
                assert_eq!(args.name, "flash-drop");
                assert_eq!(args.kind, CliScriptKind::ProtocolPipeline);
                assert_eq!(
                    ScriptKindDto::from(args.kind),
                    ScriptKindDto::ProtocolPipeline
                );
                assert!(args.file.is_none());
                assert_eq!(args.pipeline_file, Some(PathBuf::from("/tmp/drop.toml")));
                assert_eq!(args.description.as_deref(), Some("Zero-browser flash drop"));
                assert_eq!(args.tags, vec!["checkout", "turbo"]);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // `--file` and `--pipeline-file` conflict on `script save`.
        assert!(
            Cli::try_parse_from([
                "sahasra",
                "script",
                "save",
                "bad",
                "--kind",
                "python",
                "--file",
                "a.py",
                "--pipeline-file",
                "b.toml",
            ])
            .is_err()
        );

        let delete = Cli::try_parse_from(["sahasra", "script", "delete", "flash-drop"]).unwrap();
        match delete.command {
            Command::Script(ScriptArgs {
                command: ScriptCommand::Delete { name },
            }) => assert_eq!(name, "flash-drop"),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_script_run_named_and_inline_flags() {
        let run = Cli::try_parse_from([
            "sahasra",
            "script",
            "run",
            "flash-drop",
            "--kind",
            "bun",
            "--enclave",
            "shop",
            "--source-hand",
            "h3",
            "--var",
            "sku=gpu-5090",
            "--var",
            "qty=1",
            "--timeout-ms",
            "4500",
            "--no-handoff",
            "--no-notify",
        ])
        .unwrap();
        match run.command {
            Command::Script(ScriptArgs {
                command: ScriptCommand::Run(args),
            }) => {
                assert_eq!(args.name.as_deref(), Some("flash-drop"));
                assert_eq!(args.kind, Some(CliScriptKind::Bun));
                assert_eq!(args.enclave.as_deref(), Some("shop"));
                assert_eq!(args.source_hand.as_deref(), Some("h3"));
                assert_eq!(args.vars, vec!["sku=gpu-5090", "qty=1"]);
                assert_eq!(args.timeout_ms, Some(4500));
                assert!(args.no_handoff);
                assert!(args.no_notify);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // Ad-hoc inline run without positional script name.
        let run_inline = Cli::try_parse_from([
            "sahasra",
            "script",
            "run",
            "--file",
            "/tmp/probe.py",
            "--kind",
            "python",
        ])
        .unwrap();
        match run_inline.command {
            Command::Script(ScriptArgs {
                command: ScriptCommand::Run(args),
            }) => {
                assert!(args.name.is_none());
                assert_eq!(args.file, Some(PathBuf::from("/tmp/probe.py")));
                assert_eq!(args.kind, Some(CliScriptKind::Python));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_watch_script_pipeline_and_update_policy_flags() {
        let watch_script = Cli::try_parse_from([
            "sahasra",
            "watch",
            "https://shop.example/item/5090",
            "--profile",
            "script",
            "--script",
            "flash-drop",
            "--pipeline-file",
            "/tmp/drop.toml",
            "--var",
            "sku=5090",
            "--var",
            "region=us",
        ])
        .unwrap();
        match watch_script.command {
            Command::Watch(args) => {
                assert_eq!(args.profile, CliWatchProfile::ScriptPipeline);
                assert_eq!(
                    ScheduleExecutionProfileDto::from(args.profile),
                    ScheduleExecutionProfileDto::ScriptPipeline
                );
                assert_eq!(args.script.as_deref(), Some("flash-drop"));
                assert_eq!(args.pipeline_file, Some(PathBuf::from("/tmp/drop.toml")));
                assert_eq!(args.vars, vec!["sku=5090", "region=us"]);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let policy_get = Cli::try_parse_from(["sahasra", "update", "policy"]).unwrap();
        match policy_get.command {
            Command::Update(UpdateArgs {
                command: UpdateCommand::Policy(args),
            }) => {
                assert!(!args.has_overrides());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let policy_set = Cli::try_parse_from([
            "sahasra",
            "update",
            "policy",
            "--enable",
            "--interval-secs",
            "900",
            "--auto-stage",
            "true",
            "--auto-apply-when-idle=false",
            "--channel",
            "beta",
            "--manifest-url",
            "https://releases.sahasra.dev/beta.json",
            "--require-signature",
            "true",
        ])
        .unwrap();
        match policy_set.command {
            Command::Update(UpdateArgs {
                command: UpdateCommand::Policy(args),
            }) => {
                assert!(args.has_overrides());
                assert!(args.enable);
                assert!(!args.disable);
                assert_eq!(args.interval_secs, Some(900));
                assert_eq!(args.auto_stage, Some(true));
                assert_eq!(args.auto_apply_when_idle, Some(false));
                assert_eq!(args.channel, Some(CliOtaChannel::Beta));
                assert_eq!(
                    args.manifest_url.as_deref(),
                    Some("https://releases.sahasra.dev/beta.json")
                );
                assert_eq!(args.require_signature, Some(true));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let policy_disable =
            Cli::try_parse_from(["sahasra", "update", "policy", "--disable"]).unwrap();
        match policy_disable.command {
            Command::Update(UpdateArgs {
                command: UpdateCommand::Policy(args),
            }) => {
                assert!(args.has_overrides());
                assert!(args.disable);
                assert!(!args.enable);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // `--enable` and `--disable` conflict.
        assert!(
            Cli::try_parse_from(["sahasra", "update", "policy", "--enable", "--disable"]).is_err()
        );
    }

    #[test]
    fn parses_script_record_start_and_status_flags() {
        let start_defaults =
            Cli::try_parse_from(["sahasra", "script", "record", "start", "h1"]).unwrap();
        match start_defaults.command {
            Command::Script(ScriptArgs {
                command:
                    ScriptCommand::Record(ScriptRecordArgs {
                        command: ScriptRecordCommand::Start(args),
                    }),
            }) => {
                assert_eq!(args.hand_id, "h1");
                assert!(args.hosts.is_empty());
                assert!(!args.include_static);
                assert!(args.max_entries.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let start_full = Cli::try_parse_from([
            "sahasra",
            "--json",
            "script",
            "record",
            "start",
            "h1",
            "--host",
            "shop.example.com",
            "--host",
            "api.shop.example.com",
            "--include-static",
            "--max-entries",
            "250",
        ])
        .unwrap();
        assert!(start_full.json);
        match start_full.command {
            Command::Script(ScriptArgs {
                command:
                    ScriptCommand::Record(ScriptRecordArgs {
                        command: ScriptRecordCommand::Start(args),
                    }),
            }) => {
                assert_eq!(args.hand_id, "h1");
                assert_eq!(args.hosts, vec!["shop.example.com", "api.shop.example.com"]);
                assert!(args.include_static);
                assert_eq!(args.max_entries, Some(250));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let status = Cli::try_parse_from(["sahasra", "script", "record", "status", "h1"]).unwrap();
        match status.command {
            Command::Script(ScriptArgs {
                command:
                    ScriptCommand::Record(ScriptRecordArgs {
                        command: ScriptRecordCommand::Status { hand_id },
                    }),
            }) => assert_eq!(hand_id, "h1"),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_script_record_stop_flags() {
        let stop_defaults =
            Cli::try_parse_from(["sahasra", "script", "record", "stop", "h1"]).unwrap();
        match stop_defaults.command {
            Command::Script(ScriptArgs {
                command:
                    ScriptCommand::Record(ScriptRecordArgs {
                        command: ScriptRecordCommand::Stop(args),
                    }),
            }) => {
                assert_eq!(args.hand_id, "h1");
                assert!(args.name.is_none());
                assert!(args.description.is_none());
                assert!(!args.save_script);
                assert!(!args.no_save_cookies);
                assert!(args.vault_session_key.is_none());
                assert!(args.min_status.is_none());
                assert!(args.max_status.is_none());
                assert!(args.out.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let stop_full = Cli::try_parse_from([
            "sahasra",
            "script",
            "record",
            "stop",
            "h1",
            "--name",
            "my-checkout-flow",
            "--description",
            "Recorded from browser hand",
            "--save-script",
            "--no-save-cookies",
            "--vault-session-key",
            "checkout-sess",
            "--min-status",
            "200",
            "--max-status",
            "399",
            "--out",
            "/tmp/my-checkout-flow.toml",
        ])
        .unwrap();
        match stop_full.command {
            Command::Script(ScriptArgs {
                command:
                    ScriptCommand::Record(ScriptRecordArgs {
                        command: ScriptRecordCommand::Stop(args),
                    }),
            }) => {
                assert_eq!(args.hand_id, "h1");
                assert_eq!(args.name.as_deref(), Some("my-checkout-flow"));
                assert_eq!(
                    args.description.as_deref(),
                    Some("Recorded from browser hand")
                );
                assert!(args.save_script);
                assert!(args.no_save_cookies);
                assert_eq!(args.vault_session_key.as_deref(), Some("checkout-sess"));
                assert_eq!(args.min_status, Some(200));
                assert_eq!(args.max_status, Some(399));
                assert_eq!(args.out, Some(PathBuf::from("/tmp/my-checkout-flow.toml")));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_global_token_and_rbac_revoke_with_validation() {
        Cli::command().debug_assert();

        let cmd = Cli::command();
        let token_arg = cmd
            .get_arguments()
            .find(|arg| arg.get_id() == "token")
            .expect("global `--token` arg must be registered");
        assert_eq!(
            token_arg.get_env(),
            Some(std::ffi::OsStr::new("SAHASRA_TOKEN"))
        );
        assert!(token_arg.is_global_set());
        assert!(token_arg.is_hide_env_values_set());

        let cli = Cli::try_parse_from(["sahasra", "--token", "shs_abc", "rbac", "revoke", "tok-7"])
            .unwrap();
        assert_eq!(cli.token.as_deref(), Some("shs_abc"));
        match &cli.command {
            Command::Rbac(RbacArgs {
                command: RbacCommand::Revoke { token_id },
            }) => assert_eq!(token_id, "tok-7"),
            other => panic!("unexpected command: {other:?}"),
        }

        let debug_rendered = format!("{cli:?}");
        assert!(debug_rendered.contains("<redacted>"));
        assert!(!debug_rendered.contains("shs_abc"));

        let post_cli = Cli::try_parse_from([
            "sahasra",
            "rbac",
            "revoke",
            "  tok-9  ",
            "--token",
            "shs_post",
        ])
        .unwrap();
        assert_eq!(post_cli.token.as_deref(), Some("shs_post"));
        match post_cli.command {
            Command::Rbac(RbacArgs {
                command: RbacCommand::Revoke { token_id },
            }) => assert_eq!(token_id, "tok-9"),
            other => panic!("unexpected command: {other:?}"),
        }

        for bad in ["", "   ", ".", "..", "../tok-1", "a/b", "a\\b", "tok\n1"] {
            assert!(
                Cli::try_parse_from(["sahasra", "rbac", "revoke", bad]).is_err(),
                "expected parse failure for `{bad:?}`"
            );
        }
    }

    #[test]
    fn parses_snapshot_selector_and_devtools_subcommands() {
        Cli::command().debug_assert();

        let snap = Cli::try_parse_from([
            "sahasra",
            "snapshot",
            "h1",
            "--selector",
            "form.checkout",
            "--include-text",
        ])
        .unwrap();
        match snap.command {
            Command::Snapshot(args) => {
                assert_eq!(args.hand, "h1");
                assert_eq!(args.selector.as_deref(), Some("form.checkout"));
                assert!(args.include_text);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let console = Cli::try_parse_from([
            "sahasra", "hand", "console", "h1", "--level", "error", "--limit", "15", "--clear",
        ])
        .unwrap();
        match console.command {
            Command::Hand(HandArgs {
                command: HandCommand::Console(args),
            }) => {
                assert_eq!(args.hand, "h1");
                assert_eq!(args.level.as_deref(), Some("error"));
                assert_eq!(args.limit, Some(15));
                assert!(args.clear);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let top_console = Cli::try_parse_from(["sahasra", "console", "h1"]).unwrap();
        assert!(matches!(top_console.command, Command::Console(_)));

        let net = Cli::try_parse_from([
            "sahasra",
            "hand",
            "network",
            "h1",
            "--status-min",
            "400",
            "--url-contains",
            "/api/",
            "--failed-only",
            "--limit",
            "20",
            "--clear",
        ])
        .unwrap();
        match net.command {
            Command::Hand(HandArgs {
                command: HandCommand::Network(args),
            }) => {
                assert_eq!(args.hand, "h1");
                assert_eq!(args.status_min, Some(400));
                assert_eq!(args.url_contains.as_deref(), Some("/api/"));
                assert!(args.failed_only);
                assert_eq!(args.limit, Some(20));
                assert!(args.clear);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let top_net = Cli::try_parse_from(["sahasra", "network", "h1"]).unwrap();
        assert!(matches!(top_net.command, Command::Network(_)));
    }

    #[test]
    fn parses_hand_screenshot_subcommands_and_quality_bounds() {
        let shot = Cli::try_parse_from([
            "sahasra",
            "hand",
            "screenshot",
            "h1",
            "--out",
            "/tmp/page.jpg",
            "--full-page",
            "--format",
            "jpeg",
            "--quality",
            "85",
            "--selector",
            "#hero",
        ])
        .unwrap();
        match shot.command {
            Command::Hand(HandArgs {
                command: HandCommand::Screenshot(args),
            }) => {
                assert_eq!(args.hand, "h1");
                assert_eq!(args.out, Some(PathBuf::from("/tmp/page.jpg")));
                assert!(args.full_page);
                assert_eq!(args.format, CliScreenshotFormat::Jpeg);
                assert_eq!(args.quality, Some(85));
                assert_eq!(args.selector.as_deref(), Some("#hero"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let top_shot = Cli::try_parse_from(["sahasra", "screenshot", "h1"]).unwrap();
        assert!(matches!(top_shot.command, Command::Screenshot(_)));

        // Out-of-range `--quality` fails cleanly at CLI parse time.
        assert!(
            Cli::try_parse_from(["sahasra", "hand", "screenshot", "h1", "--quality", "0"]).is_err()
        );
        assert!(
            Cli::try_parse_from(["sahasra", "hand", "screenshot", "h1", "--quality", "101"])
                .is_err()
        );
    }

    #[test]
    fn parses_wave_m_iframe_upload_and_pdf_subcommands() {
        Cli::command().debug_assert();

        let snap = Cli::try_parse_from([
            "sahasra",
            "snapshot",
            "h1",
            "--include-iframes",
            "--selector",
            "#frame-host",
        ])
        .unwrap();
        match snap.command {
            Command::Snapshot(args) => {
                assert_eq!(args.hand, "h1");
                assert!(args.include_iframes);
                assert_eq!(args.selector.as_deref(), Some("#frame-host"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let upload = Cli::try_parse_from([
            "sahasra",
            "act",
            "h1",
            "upload",
            "@h1:e7",
            "/tmp/a.pdf",
            "/tmp/b.png",
        ])
        .unwrap();
        match upload.command {
            Command::Act(args) => {
                assert_eq!(args.hand, "h1");
                assert_eq!(
                    ActKind::from(args.action),
                    ActKind::Upload {
                        handle: "@h1:e7".to_owned(),
                        files: vec!["/tmp/a.pdf".to_owned(), "/tmp/b.png".to_owned()],
                    }
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }
        assert!(Cli::try_parse_from(["sahasra", "act", "h1", "upload", "@h1:e7"]).is_err());

        let pdf = Cli::try_parse_from([
            "sahasra",
            "hand",
            "pdf",
            "h1",
            "--out",
            "/tmp/report.pdf",
            "--landscape",
            "--no-background",
            "--scale",
            "1.25",
            "--page-ranges",
            "1-3,5",
            "--prefer-css-page-size",
        ])
        .unwrap();
        match pdf.command {
            Command::Hand(HandArgs {
                command: HandCommand::Pdf(args),
            }) => {
                assert_eq!(args.hand, "h1");
                assert_eq!(args.out, Some(PathBuf::from("/tmp/report.pdf")));
                assert!(args.landscape);
                assert!(args.no_background);
                assert_eq!(args.scale, Some(1.25));
                assert_eq!(args.page_ranges.as_deref(), Some("1-3,5"));
                assert!(args.prefer_css_page_size);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let top_pdf = Cli::try_parse_from(["sahasra", "pdf", "h1", "--scale", "0.1"]).unwrap();
        assert!(matches!(top_pdf.command, Command::Pdf(_)));
        assert!(Cli::try_parse_from(["sahasra", "pdf", "h1", "--scale", "2.0"]).is_ok());

        for bad_scale in ["0.09", "2.01", "0", "-1", "NaN", "inf", "abc"] {
            assert!(
                Cli::try_parse_from(["sahasra", "hand", "pdf", "h1", "--scale", bad_scale])
                    .is_err(),
                "expected invalid `--scale {bad_scale}` to fail"
            );
        }
    }
}
