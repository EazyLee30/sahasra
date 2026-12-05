//! CLI arguments and configuration file loading for `sahasrad`.

use std::fs;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;

use sahasra_core::{GlobalConfig, SahasraError, SahasraPaths, SahasraResult};

use crate::uds::ListenTarget;

/// Log output format selected via `--log-format` or `SAHASRA_LOG_FORMAT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum LogFormat {
    /// Human-readable structured logs.
    #[default]
    Pretty,
    /// Machine-readable JSON log lines.
    Json,
}

/// Control-plane browser backend driver selected via `--driver` or `SAHASRA_DRIVER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum DaemonDriverKind {
    /// Deterministic in-memory simulated backend (does not launch browser subprocesses).
    Simulated,
    /// Live Chromium backend spawning real headless browser processes over CDP.
    #[default]
    Chromium,
}

/// Command-line options for the `sahasrad` control-plane daemon.
#[derive(Debug, Clone, PartialEq, Eq, clap::Parser)]
#[command(
    name = "sahasrad",
    version,
    about = "Sahasra local Runtime Supervisor / Control Plane daemon"
)]
pub struct CliArgs {
    /// Override the Unix Domain Socket path (`SAHASRA_SOCKET`).
    #[arg(long, env = "SAHASRA_SOCKET", value_name = "PATH")]
    pub socket: Option<PathBuf>,

    /// Bind a loopback-only TCP listener instead of UDS (`SAHASRA_LISTEN_TCP`).
    #[arg(long, env = "SAHASRA_LISTEN_TCP", value_name = "ADDR")]
    pub listen_tcp: Option<SocketAddr>,

    /// Explicit path to a `config.toml` file (`SAHASRA_CONFIG`).
    #[arg(long, env = "SAHASRA_CONFIG", value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Structured logging output format (`SAHASRA_LOG_FORMAT`).
    #[arg(
        long,
        env = "SAHASRA_LOG_FORMAT",
        value_enum,
        default_value_t = LogFormat::Pretty
    )]
    pub log_format: LogFormat,

    /// Control-plane browser execution driver (`SAHASRA_DRIVER`).
    #[arg(
        long,
        env = "SAHASRA_DRIVER",
        value_enum,
        default_value_t = DaemonDriverKind::Chromium
    )]
    pub driver: DaemonDriverKind,

    /// Maximum global RAM budget in MiB (`SAHASRA_RAM_BUDGET`, overrides `config.toml`).
    #[arg(long, env = "SAHASRA_RAM_BUDGET", value_name = "MB")]
    pub ram_budget: Option<u64>,

    /// Maximum concurrent active Hands (`SAHASRA_MAX_HANDS`, overrides `config.toml`).
    #[arg(long, env = "SAHASRA_MAX_HANDS", value_name = "N")]
    pub max_hands: Option<usize>,

    /// Explicitly permits real OS desktop GUI mutations via `DesktopHand` (`use_mock = false`).
    #[arg(long, env = "SAHASRA_ALLOW_LIVE_DESKTOP_MUTATIONS")]
    pub allow_live_desktop_mutations: bool,

    /// Enforces bearer-token RBAC on `/v1/*` routes even without an `Authorization` header.
    #[arg(long, env = "SAHASRA_REQUIRE_RBAC")]
    pub require_rbac: bool,
}

impl CliArgs {
    /// Resolves the transport target from CLI flags and the default socket path.
    pub fn resolve_listen_target(&self, default_socket: PathBuf) -> ListenTarget {
        if let Some(addr) = self.listen_tcp {
            return ListenTarget::Tcp(addr);
        }

        #[cfg(unix)]
        {
            let socket_path = self.socket.clone().unwrap_or(default_socket);
            ListenTarget::UnixSocket(socket_path)
        }

        #[cfg(not(unix))]
        {
            let _ = default_socket;
            ListenTarget::Tcp(SocketAddr::from(([127, 0, 0, 1], 7742)))
        }
    }

    /// Loads and validates [`GlobalConfig`] from `--config`, `<home>/config.toml`, or defaults.
    pub fn load_config(&self, paths: &SahasraPaths) -> SahasraResult<GlobalConfig> {
        if let Some(config_path) = &self.config {
            let raw = fs::read_to_string(config_path).map_err(|err| {
                SahasraError::InvalidConfig(format!(
                    "failed to read config file `{}`: {err}",
                    config_path.display()
                ))
            })?;
            return GlobalConfig::from_toml_str(&raw);
        }

        match fs::read_to_string(&paths.config_path) {
            Ok(raw) => GlobalConfig::from_toml_str(&raw),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(GlobalConfig::default()),
            Err(err) => Err(SahasraError::InvalidConfig(format!(
                "failed to read default config file `{}`: {err}",
                paths.config_path.display()
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use clap::Parser as _;
    use sahasra_core::ErrorCode;

    use super::*;

    #[test]
    fn cli_args_parse_flags_and_resolve_targets() -> Result<(), Box<dyn std::error::Error>> {
        let parsed = CliArgs::try_parse_from([
            "sahasrad",
            "--socket",
            "/tmp/custom.sock",
            "--config",
            "/tmp/sahasra.toml",
            "--log-format",
            "json",
        ])?;
        assert_eq!(parsed.socket, Some(PathBuf::from("/tmp/custom.sock")));
        assert_eq!(parsed.config, Some(PathBuf::from("/tmp/sahasra.toml")));
        assert_eq!(parsed.log_format, LogFormat::Json);
        assert_eq!(parsed.driver, DaemonDriverKind::Chromium);
        assert_eq!(DaemonDriverKind::default(), DaemonDriverKind::Chromium);
        assert_eq!(parsed.ram_budget, None);
        assert_eq!(parsed.max_hands, None);
        assert!(!parsed.allow_live_desktop_mutations);
        assert!(!parsed.require_rbac);

        let security_args = CliArgs::try_parse_from([
            "sahasrad",
            "--allow-live-desktop-mutations",
            "--require-rbac",
        ])?;
        assert!(security_args.allow_live_desktop_mutations);
        assert!(security_args.require_rbac);

        let budget_args =
            CliArgs::try_parse_from(["sahasrad", "--ram-budget", "4096", "--max-hands", "12"])?;
        assert_eq!(budget_args.ram_budget, Some(4096));
        assert_eq!(budget_args.max_hands, Some(12));
        assert_eq!(budget_args.driver, DaemonDriverKind::Chromium);

        let chromium_args = CliArgs::try_parse_from(["sahasrad", "--driver", "chromium"])?;
        assert_eq!(chromium_args.driver, DaemonDriverKind::Chromium);

        let simulated_args = CliArgs::try_parse_from(["sahasrad", "--driver", "simulated"])?;
        assert_eq!(simulated_args.driver, DaemonDriverKind::Simulated);

        let tcp_args = CliArgs::try_parse_from(["sahasrad", "--listen-tcp", "127.0.0.1:9191"])?;
        let expected_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9191);
        assert_eq!(
            tcp_args.resolve_listen_target(PathBuf::from("/tmp/default.sock")),
            ListenTarget::Tcp(expected_addr)
        );

        #[cfg(unix)]
        {
            let defaults = CliArgs {
                socket: None,
                listen_tcp: None,
                config: None,
                log_format: LogFormat::Pretty,
                driver: DaemonDriverKind::Chromium,
                ram_budget: None,
                max_hands: None,
                allow_live_desktop_mutations: false,
                require_rbac: false,
            };
            assert_eq!(
                defaults.resolve_listen_target(PathBuf::from("/tmp/default.sock")),
                ListenTarget::UnixSocket(PathBuf::from("/tmp/default.sock"))
            );
            assert_eq!(
                parsed.resolve_listen_target(PathBuf::from("/tmp/default.sock")),
                ListenTarget::UnixSocket(PathBuf::from("/tmp/custom.sock"))
            );
        }

        Ok(())
    }

    #[test]
    fn load_config_handles_defaults_explicit_path_and_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let paths = SahasraPaths::from_home(dir.path().to_path_buf());

        let base_args = CliArgs {
            socket: None,
            listen_tcp: None,
            config: None,
            log_format: LogFormat::Pretty,
            driver: DaemonDriverKind::Chromium,
            ram_budget: None,
            max_hands: None,
            allow_live_desktop_mutations: false,
            require_rbac: false,
        };

        // Missing default config falls back to GlobalConfig::default()
        assert_eq!(base_args.load_config(&paths)?, GlobalConfig::default());

        // Existing default config is loaded and validated
        fs::write(
            &paths.config_path,
            "schema_version = 1\nmax_ram_mb = 4096\nmax_concurrent_hands = 12\ndefault_enclave = \"qa\"\n",
        )?;
        let from_default_path = base_args.load_config(&paths)?;
        assert_eq!(from_default_path.max_ram_mb, 4096);
        assert_eq!(from_default_path.max_concurrent_hands, 12);
        assert_eq!(from_default_path.default_enclave, "qa");

        // Explicit --config overrides default path
        let explicit_path = dir.path().join("override.toml");
        fs::write(&explicit_path, "schema_version = 1\nmax_ram_mb = 512\n")?;
        let explicit_args = CliArgs {
            config: Some(explicit_path),
            driver: DaemonDriverKind::Simulated,
            ..base_args.clone()
        };
        let from_explicit = explicit_args.load_config(&paths)?;
        assert_eq!(from_explicit.max_ram_mb, 512);

        // Missing explicit --config returns InvalidConfig
        let missing_args = CliArgs {
            config: Some(dir.path().join("does-not-exist.toml")),
            driver: DaemonDriverKind::Simulated,
            ..base_args
        };
        let Err(err) = missing_args.load_config(&paths) else {
            return Err("expected missing explicit config to fail".into());
        };
        assert_eq!(err.code(), ErrorCode::InvalidConfig);

        Ok(())
    }
}
