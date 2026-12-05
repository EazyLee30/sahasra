//! Phase 4 Unified CLI Hand (`sahasra exec`) and Enclave shell environment export (`sahasra env`).
//!
//! Resolves Enclave metadata from `~/.sahasra/enclaves/<name>/enclave.toml` (falling back safely
//! to validated defaults when no file exists), computes deterministic Enclave and proxy
//! environment variables without leaking `vault://...` references, formats shell-safe export
//! scripts across `bash`, `zsh`, `fish`, and `powershell`, and executes bounded subprocesses with
//! concurrent `stdout`/`stderr` capture and timeout enforcement.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use sahasra_core::{EnclaveConfig, IsolationLevel, RoutingMode, SahasraPaths};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::process::Command;
use tokio::task::JoinHandle;

use crate::error::{CliError, EXIT_ENGINE_TIMEOUT, EXIT_OK, EXIT_RUNTIME_ERR};

/// Default loopback exclusions applied to `NO_PROXY` when proxy variables are exported.
pub const DEFAULT_NO_PROXY: &str = "localhost,127.0.0.1,::1";

/// Environment variable overriding the `unshare` executable path for `l3_linux` isolation.
pub const SAHASRA_L3_UNSHARE_BIN_ENV: &str = "SAHASRA_L3_UNSHARE_BIN";

/// Environment variable overriding the container runtime binary (`orb`, `colima`, `docker`, `podman`) for `l3_container`.
pub const SAHASRA_L3_CONTAINER_RUNTIME_ENV: &str = "SAHASRA_L3_CONTAINER_RUNTIME";

/// Environment variable overriding the container image used by `l3_container` isolation.
pub const SAHASRA_L3_CONTAINER_IMAGE_ENV: &str = "SAHASRA_L3_CONTAINER_IMAGE";

/// Default minimal OCI image used when `l3_container` spawns an isolated container without an explicit override.
pub const DEFAULT_L3_CONTAINER_IMAGE: &str = "alpine:3.20";

const CONTAINER_RUNTIME_CANDIDATES: [&str; 4] = ["orb", "colima", "docker", "podman"];

/// Grace window granted to pipe reader tasks after killing a timed-out child process so
/// already-buffered output can flush without hanging if a grandchild inherited descriptors.
const STREAM_DRAIN_GRACE: Duration = Duration::from_millis(50);

/// Target shell dialect for `sahasra env` export formatting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellKind {
    /// Bourne-Again shell (`export KEY='...'`).
    #[default]
    Bash,
    /// Z shell (`export KEY='...'`).
    Zsh,
    /// Friendly Interactive Shell (`set -gx KEY '...'`).
    Fish,
    /// PowerShell (`$env:KEY = '...'`).
    Powershell,
}

impl ShellKind {
    /// Returns the canonical lowercase identifier for this shell dialect.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Zsh => "zsh",
            Self::Fish => "fish",
            Self::Powershell => "powershell",
        }
    }
}

impl fmt::Display for ShellKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured output returned by `sahasra env` for both human script emission and `--json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvExportOutput {
    /// Resolved Enclave name.
    pub enclave: String,
    /// Shell dialect used to format [`Self::script`].
    pub shell: ShellKind,
    /// Effective network isolation level (e.g. `l1`, `l2`, `l3_linux`, `l3_container`).
    pub isolation_level: String,
    /// Normalized proxy URL applied to proxy environment variables, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_addr: Option<String>,
    /// Deterministic sorted map of exported environment variables.
    pub vars: BTreeMap<String, String>,
    /// Shell-safe export script suitable for `eval "$(sahasra env ...)"`.
    pub script: String,
}

/// Captured execution outcome returned by `sahasra exec`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecResult {
    /// Resolved Enclave name.
    pub enclave: String,
    /// Executable program invoked (or previewed in `--dry-run`).
    pub command: String,
    /// Positional arguments passed to [`Self::command`].
    pub args: Vec<String>,
    /// `true` when executed in preview-only `--dry-run` mode without spawning a child process.
    pub dry_run: bool,
    /// `true` when the child process exceeded the configured timeout and was terminated.
    pub timed_out: bool,
    /// Process exit code (`0` on dry-run/success, `EXIT_ENGINE_TIMEOUT` on timeout).
    pub exit_code: i32,
    /// Lossy UTF-8 captured standard output.
    pub stdout: String,
    /// Lossy UTF-8 captured standard error (plus timeout notice when [`Self::timed_out`] is `true`).
    pub stderr: String,
    /// Wall-clock execution duration in milliseconds (`0` on dry-run).
    pub elapsed_ms: u64,
    /// Deterministic Enclave environment variables injected into the child process.
    pub env: BTreeMap<String, String>,
    /// Isolation wrapper used for L3 execution (`l3_linux_unshare` or `l3_container:<runtime>`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation_wrapper: Option<String>,
    /// Full effective argv executed or previewed after applying any L3 isolation wrapper.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effective_command: Vec<String>,
}

/// Injectable host OS and environment snapshot for deterministic L3 wrapper resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L3ExecEnv {
    pub host_os: String,
    pub unshare_bin: Option<OsString>,
    pub container_runtime: Option<OsString>,
    pub container_image: Option<String>,
    pub path_env: Option<OsString>,
}

impl L3ExecEnv {
    /// Captures the live host OS and L3 wrapper environment overrides from the current process.
    pub fn from_process() -> Self {
        Self {
            host_os: std::env::consts::OS.to_owned(),
            unshare_bin: std::env::var_os(SAHASRA_L3_UNSHARE_BIN_ENV),
            container_runtime: std::env::var_os(SAHASRA_L3_CONTAINER_RUNTIME_ENV),
            container_image: std::env::var(SAHASRA_L3_CONTAINER_IMAGE_ENV).ok(),
            path_env: std::env::var_os("PATH"),
        }
    }
}

/// Grouped execution parameters for [`run_enclave_exec_with_env`].
#[derive(Debug, Clone)]
pub struct EnclaveExecRequest<'a> {
    pub enclave: &'a str,
    pub command: &'a str,
    pub args: &'a [String],
    pub proxy_addr: Option<&'a str>,
    pub timeout: Option<Duration>,
    pub dry_run: bool,
}

/// Loads and validates an Enclave's configuration from the default [`SahasraPaths`] home.
pub fn load_enclave_config(enclave: &str) -> Result<EnclaveConfig, CliError> {
    let paths = SahasraPaths::resolve_default()?;
    load_enclave_config_from_paths(&paths, enclave)
}

/// Loads and validates an Enclave's configuration from explicit [`SahasraPaths`].
///
/// Validates `enclave` first to reject empty names or path-traversal attempts (e.g. `../escape`).
/// If `<home>/enclaves/<enclave>/enclave.toml` does not exist, returns a validated default
/// [`EnclaveConfig`]. If present, parses and validates it via [`EnclaveConfig::from_toml_str`].
pub fn load_enclave_config_from_paths(
    paths: &SahasraPaths,
    enclave: &str,
) -> Result<EnclaveConfig, CliError> {
    let default_cfg = EnclaveConfig::default_for(enclave);
    default_cfg.validate()?;

    let config_path = paths.enclave_config_path(enclave);
    let raw = match std::fs::read_to_string(&config_path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(default_cfg),
        Err(err) => {
            return Err(CliError::Runtime(format!(
                "failed to read enclave config `{}`: {err}",
                config_path.display()
            )));
        }
    };

    Ok(EnclaveConfig::from_toml_str(&raw)?)
}

/// Computes the deterministic environment variable map for an Enclave and optional proxy address.
///
/// Always includes `SAHASRA_ENCLAVE` and `SAHASRA_ISOLATION_LEVEL`. When `proxy_addr` is trimmed
/// non-empty, normalizes it (prepending `http://` when no `://` scheme is present) and exports
/// `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, and `NO_PROXY`. When no live proxy address is
/// supplied and the Enclave uses `routing_mode = "proxy"` with a configured `upstream_proxy_ref`,
/// exports `SAHASRA_PROXY_ROUTING = "proxy"` without ever exposing raw `vault://...` references.
pub fn compute_enclave_env(
    config: &EnclaveConfig,
    proxy_addr: Option<&str>,
) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    vars.insert("SAHASRA_ENCLAVE".to_owned(), config.enclave.name.clone());
    vars.insert(
        "SAHASRA_ISOLATION_LEVEL".to_owned(),
        config.network.isolation_level.as_str().to_owned(),
    );

    if let Some(proxy_url) = proxy_addr.and_then(normalize_proxy_url) {
        vars.insert("HTTP_PROXY".to_owned(), proxy_url.clone());
        vars.insert("HTTPS_PROXY".to_owned(), proxy_url.clone());
        vars.insert("ALL_PROXY".to_owned(), proxy_url);
        vars.insert("NO_PROXY".to_owned(), DEFAULT_NO_PROXY.to_owned());
    } else if config.network.routing_mode == RoutingMode::Proxy
        && config
            .network
            .upstream_proxy_ref
            .as_deref()
            .is_some_and(|raw| !raw.trim().is_empty())
    {
        vars.insert("SAHASRA_PROXY_ROUTING".to_owned(), "proxy".to_owned());
    }

    vars
}

/// Formats environment variables into shell-safe single-quoted export statements joined by `\n`.
pub fn format_env_exports(shell: ShellKind, vars: &BTreeMap<String, String>) -> String {
    vars.iter()
        .map(|(key, value)| format_single_export(shell, key, value))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Builds an [`EnvExportOutput`] for `enclave` using the default [`SahasraPaths`] home.
pub fn build_env_export(
    enclave: &str,
    shell: ShellKind,
    proxy_addr: Option<&str>,
) -> Result<EnvExportOutput, CliError> {
    let paths = SahasraPaths::resolve_default()?;
    build_env_export_with_paths(&paths, enclave, shell, proxy_addr)
}

/// Builds an [`EnvExportOutput`] for `enclave` using explicit [`SahasraPaths`].
pub fn build_env_export_with_paths(
    paths: &SahasraPaths,
    enclave: &str,
    shell: ShellKind,
    proxy_addr: Option<&str>,
) -> Result<EnvExportOutput, CliError> {
    let config = load_enclave_config_from_paths(paths, enclave)?;
    let normalized_proxy = proxy_addr.and_then(normalize_proxy_url);
    let vars = compute_enclave_env(&config, normalized_proxy.as_deref());
    let script = format_env_exports(shell, &vars);

    Ok(EnvExportOutput {
        enclave: config.enclave.name,
        shell,
        isolation_level: config.network.isolation_level.as_str().to_owned(),
        proxy_addr: normalized_proxy,
        vars,
        script,
    })
}

/// Executes a CLI Hand subprocess bound to an Enclave using the default [`SahasraPaths`] home.
pub async fn run_enclave_exec(
    enclave: &str,
    command: &str,
    args: &[String],
    proxy_addr: Option<&str>,
    timeout_secs: Option<u64>,
    dry_run: bool,
) -> Result<ExecResult, CliError> {
    let timeout = timeout_secs.map(Duration::from_secs);
    validate_exec_inputs(command, timeout)?;
    let paths = SahasraPaths::resolve_default()?;
    run_enclave_exec_with_paths(&paths, enclave, command, args, proxy_addr, timeout, dry_run).await
}

/// Executes (or previews via `dry_run`) a CLI Hand subprocess bound to an Enclave using explicit
/// [`SahasraPaths`] and an optional [`Duration`] timeout.
pub async fn run_enclave_exec_with_paths(
    paths: &SahasraPaths,
    enclave: &str,
    command: &str,
    args: &[String],
    proxy_addr: Option<&str>,
    timeout: Option<Duration>,
    dry_run: bool,
) -> Result<ExecResult, CliError> {
    let request = EnclaveExecRequest {
        enclave,
        command,
        args,
        proxy_addr,
        timeout,
        dry_run,
    };
    let exec_env = L3ExecEnv::from_process();
    run_enclave_exec_with_env(paths, &request, &exec_env).await
}

/// Executes (or previews via `dry_run`) a CLI Hand subprocess using explicit [`SahasraPaths`]
/// and an injectable [`L3ExecEnv`] snapshot.
pub async fn run_enclave_exec_with_env(
    paths: &SahasraPaths,
    request: &EnclaveExecRequest<'_>,
    exec_env: &L3ExecEnv,
) -> Result<ExecResult, CliError> {
    validate_exec_inputs(request.command, request.timeout)?;

    let config = load_enclave_config_from_paths(paths, request.enclave)?;
    let env = compute_enclave_env(&config, request.proxy_addr);
    let invocation =
        resolve_exec_invocation(&config, request.command, request.args, &env, exec_env)?;

    if request.dry_run {
        return Ok(ExecResult {
            enclave: config.enclave.name,
            command: request.command.to_owned(),
            args: request.args.to_vec(),
            dry_run: true,
            timed_out: false,
            exit_code: EXIT_OK,
            stdout: String::new(),
            stderr: String::new(),
            elapsed_ms: 0,
            env,
            isolation_wrapper: invocation.isolation_wrapper,
            effective_command: invocation.effective_command,
        });
    }

    let start = Instant::now();
    let mut cmd = Command::new(&invocation.program);
    cmd.args(&invocation.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if invocation.inherit_enclave_env {
        cmd.envs(&env);
    }

    let mut child = cmd.spawn().map_err(|err| {
        CliError::Runtime(format!(
            "failed to spawn command `{}`: {err}",
            invocation.program.display()
        ))
    })?;

    let stdout_task = tokio::spawn(read_stream(child.stdout.take()));
    let stderr_task = tokio::spawn(read_stream(child.stderr.take()));

    let outcome = wait_child(&mut child, request.command, request.timeout).await?;
    let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

    let (timed_out, exit_code, stdout, stderr) = match outcome {
        ChildWaitOutcome::Exited(status) => {
            let stdout_bytes = stdout_task.await.unwrap_or_default();
            let stderr_bytes = stderr_task.await.unwrap_or_default();
            let code = status.code().unwrap_or(EXIT_RUNTIME_ERR);
            (
                false,
                code,
                String::from_utf8_lossy(&stdout_bytes).into_owned(),
                String::from_utf8_lossy(&stderr_bytes).into_owned(),
            )
        }
        ChildWaitOutcome::TimedOut(limit) => {
            let stdout_bytes = collect_stream_with_grace(stdout_task, STREAM_DRAIN_GRACE).await;
            let stderr_bytes = collect_stream_with_grace(stderr_task, STREAM_DRAIN_GRACE).await;
            let stdout_text = String::from_utf8_lossy(&stdout_bytes).into_owned();
            let stderr_text = String::from_utf8_lossy(&stderr_bytes).into_owned();
            let notice = format!(
                "command `{}` timed out after {}ms",
                request.command,
                limit.as_millis()
            );
            let combined_stderr = append_notice(&stderr_text, &notice);
            (true, EXIT_ENGINE_TIMEOUT, stdout_text, combined_stderr)
        }
    };

    Ok(ExecResult {
        enclave: config.enclave.name,
        command: request.command.to_owned(),
        args: request.args.to_vec(),
        dry_run: false,
        timed_out,
        exit_code,
        stdout,
        stderr,
        elapsed_ms,
        env,
        isolation_wrapper: invocation.isolation_wrapper,
        effective_command: invocation.effective_command,
    })
}

struct ResolvedInvocation {
    program: PathBuf,
    args: Vec<String>,
    inherit_enclave_env: bool,
    isolation_wrapper: Option<String>,
    effective_command: Vec<String>,
}

fn resolve_exec_invocation(
    config: &EnclaveConfig,
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    exec_env: &L3ExecEnv,
) -> Result<ResolvedInvocation, CliError> {
    match config.network.isolation_level {
        IsolationLevel::L1 | IsolationLevel::L2 => {
            let mut effective_command = Vec::with_capacity(1 + args.len());
            effective_command.push(command.to_owned());
            effective_command.extend(args.iter().cloned());
            Ok(ResolvedInvocation {
                program: PathBuf::from(command),
                args: args.to_vec(),
                inherit_enclave_env: true,
                isolation_wrapper: None,
                effective_command,
            })
        }
        IsolationLevel::L3Linux => resolve_l3_linux_invocation(config, command, args, exec_env),
        IsolationLevel::L3Container => {
            resolve_l3_container_invocation(config, command, args, env, exec_env)
        }
    }
}

fn resolve_l3_linux_invocation(
    config: &EnclaveConfig,
    command: &str,
    args: &[String],
    exec_env: &L3ExecEnv,
) -> Result<ResolvedInvocation, CliError> {
    if exec_env.host_os != "linux" {
        return Err(CliError::usage(
            "L3_ISOLATION_UNAVAILABLE",
            format!(
                "l3_linux isolation requested for enclave `{}`, but host OS is `{}`: l3_linux requires a Linux host with `unshare --user --net`",
                config.enclave.name, exec_env.host_os
            ),
            Some(
                "Switch `network.isolation_level` to `l3_container` on non-Linux hosts or explicitly run at `l2`."
                    .to_owned(),
            ),
        ));
    }

    let Some(unshare_path) = resolve_unshare_binary(exec_env) else {
        return Err(CliError::usage(
            "L3_ISOLATION_UNAVAILABLE",
            format!(
                "l3_linux isolation requested for enclave `{}`, but `unshare` binary was not found on PATH: l3_linux requires a Linux host with `unshare --user --net`",
                config.enclave.name
            ),
            Some(
                "Install `util-linux` (`unshare`) or set `SAHASRA_L3_UNSHARE_BIN`, or switch to `l3_container`."
                    .to_owned(),
            ),
        ));
    };

    let mut wrapper_args = Vec::with_capacity(5 + args.len());
    wrapper_args.push("--user".to_owned());
    wrapper_args.push("--map-root-user".to_owned());
    wrapper_args.push("--net".to_owned());
    wrapper_args.push("--".to_owned());
    wrapper_args.push(command.to_owned());
    wrapper_args.extend(args.iter().cloned());

    let mut effective_command = Vec::with_capacity(1 + wrapper_args.len());
    effective_command.push(unshare_path.to_string_lossy().into_owned());
    effective_command.extend(wrapper_args.iter().cloned());

    Ok(ResolvedInvocation {
        program: unshare_path,
        args: wrapper_args,
        inherit_enclave_env: true,
        isolation_wrapper: Some("l3_linux_unshare".to_owned()),
        effective_command,
    })
}

fn resolve_l3_container_invocation(
    config: &EnclaveConfig,
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    exec_env: &L3ExecEnv,
) -> Result<ResolvedInvocation, CliError> {
    let Some((runtime_name, runtime_path)) = resolve_container_runtime(exec_env) else {
        return Err(CliError::usage(
            "L3_ISOLATION_UNAVAILABLE",
            format!(
                "l3_container isolation requested for enclave `{}`, but no container runtime (orb/colima/docker/podman) was found on PATH",
                config.enclave.name
            ),
            Some(
                "Install a container runtime (`orb`, `colima`, `docker`, or `podman`) or set `SAHASRA_L3_CONTAINER_RUNTIME`."
                    .to_owned(),
            ),
        ));
    };

    let image = exec_env
        .container_image
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_L3_CONTAINER_IMAGE);

    let mut wrapper_args = Vec::with_capacity(5 + env.len() * 2 + args.len());
    wrapper_args.push("run".to_owned());
    wrapper_args.push("--rm".to_owned());
    wrapper_args.push("--network=none".to_owned());
    for (key, value) in env {
        wrapper_args.push("-e".to_owned());
        wrapper_args.push(format!("{key}={value}"));
    }
    wrapper_args.push(image.to_owned());
    wrapper_args.push(command.to_owned());
    wrapper_args.extend(args.iter().cloned());

    let mut effective_command = Vec::with_capacity(1 + wrapper_args.len());
    effective_command.push(runtime_path.to_string_lossy().into_owned());
    effective_command.extend(wrapper_args.iter().cloned());

    Ok(ResolvedInvocation {
        program: runtime_path,
        args: wrapper_args,
        inherit_enclave_env: false,
        isolation_wrapper: Some(format!("l3_container:{runtime_name}")),
        effective_command,
    })
}

fn resolve_unshare_binary(exec_env: &L3ExecEnv) -> Option<PathBuf> {
    if let Some(override_raw) = &exec_env.unshare_bin {
        let lossy = override_raw.to_string_lossy();
        let trimmed = lossy.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return None;
        }
        return resolve_explicit_or_path_binary(trimmed, exec_env.path_env.as_deref());
    }
    find_executable_path_in_env("unshare", exec_env.path_env.as_deref())
}

fn resolve_container_runtime(exec_env: &L3ExecEnv) -> Option<(String, PathBuf)> {
    if let Some(override_raw) = &exec_env.container_runtime {
        let lossy = override_raw.to_string_lossy();
        let trimmed = lossy.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return None;
        }
        let path = resolve_explicit_or_path_binary(trimmed, exec_env.path_env.as_deref())?;
        let candidate_path = Path::new(trimmed);
        let runtime_name = if has_path_separator(candidate_path) {
            candidate_path
                .file_stem()
                .or_else(|| candidate_path.file_name())
                .and_then(OsStr::to_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("container")
                .to_owned()
        } else {
            trimmed.to_owned()
        };
        return Some((runtime_name, path));
    }

    for candidate in CONTAINER_RUNTIME_CANDIDATES {
        if let Some(path) = find_executable_path_in_env(candidate, exec_env.path_env.as_deref()) {
            return Some((candidate.to_owned(), path));
        }
    }
    None
}

fn has_path_separator(path: &Path) -> bool {
    path.is_absolute()
        || path
            .parent()
            .is_some_and(|parent| !parent.as_os_str().is_empty())
}

fn resolve_explicit_or_path_binary(raw: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let candidate = Path::new(raw);
    if has_path_separator(candidate) {
        is_executable_file(candidate).then(|| candidate.to_path_buf())
    } else {
        find_executable_path_in_env(raw, path_env)
    }
}

fn find_executable_path_in_env(binary: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let path_var = path_env?;
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(binary);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        if !binary.to_ascii_lowercase().ends_with(".exe") {
            let exe_candidate = dir.join(format!("{binary}.exe"));
            if is_executable_file(&exe_candidate) {
                return Some(exe_candidate);
            }
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (metadata.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

enum ChildWaitOutcome {
    Exited(std::process::ExitStatus),
    TimedOut(Duration),
}

async fn wait_child(
    child: &mut tokio::process::Child,
    command: &str,
    timeout: Option<Duration>,
) -> Result<ChildWaitOutcome, CliError> {
    if let Some(limit) = timeout {
        if let Ok(wait_result) = tokio::time::timeout(limit, child.wait()).await {
            let status = wait_result.map_err(|err| {
                CliError::Runtime(format!("failed waiting for command `{command}`: {err}"))
            })?;
            Ok(ChildWaitOutcome::Exited(status))
        } else {
            let _ = child.kill().await;
            let _ = child.wait().await;
            Ok(ChildWaitOutcome::TimedOut(limit))
        }
    } else {
        let status = child.wait().await.map_err(|err| {
            CliError::Runtime(format!("failed waiting for command `{command}`: {err}"))
        })?;
        Ok(ChildWaitOutcome::Exited(status))
    }
}

fn validate_exec_inputs(command: &str, timeout: Option<Duration>) -> Result<(), CliError> {
    if command.trim().is_empty() {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "exec command must not be empty",
            Some(
                "Provide a command after `--`, e.g. `sahasra exec --enclave dev -- env`."
                    .to_owned(),
            ),
        ));
    }
    if timeout == Some(Duration::ZERO) {
        return Err(CliError::usage(
            "INVALID_CONFIG",
            "exec timeout must be greater than zero",
            Some("Pass a positive `--timeout-secs <N>` value or omit the flag.".to_owned()),
        ));
    }
    Ok(())
}

fn normalize_proxy_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("://") {
        Some(trimmed.to_owned())
    } else {
        Some(format!("http://{trimmed}"))
    }
}

fn format_single_export(shell: ShellKind, key: &str, value: &str) -> String {
    match shell {
        ShellKind::Bash | ShellKind::Zsh => {
            let escaped = value.replace('\'', "'\\''");
            format!("export {key}='{escaped}'")
        }
        ShellKind::Fish => {
            let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
            format!("set -gx {key} '{escaped}'")
        }
        ShellKind::Powershell => {
            let escaped = value.replace('\'', "''");
            format!("$env:{key} = '{escaped}'")
        }
    }
}

async fn read_stream<R>(stream: Option<R>) -> Vec<u8>
where
    R: AsyncRead + Unpin,
{
    let Some(mut reader) = stream else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    let _ = reader.read_to_end(&mut buf).await;
    buf
}

async fn collect_stream_with_grace(mut handle: JoinHandle<Vec<u8>>, grace: Duration) -> Vec<u8> {
    match tokio::time::timeout(grace, &mut handle).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => Vec::new(),
        Err(_) => {
            handle.abort();
            Vec::new()
        }
    }
}

fn append_notice(existing: &str, notice: &str) -> String {
    if existing.is_empty() {
        notice.to_owned()
    } else if existing.ends_with('\n') {
        format!("{existing}{notice}")
    } else {
        format!("{existing}\n{notice}")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use sahasra_core::IsolationLevel;

    use super::*;
    use crate::error::EXIT_USAGE_OR_CONFIG;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempHome {
        dir: PathBuf,
    }

    impl TempHome {
        fn new(tag: &str) -> Self {
            let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let dir = std::env::temp_dir().join(format!("sahasra-enclave-exec-{pid}-{seq}-{tag}"));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }

        fn paths(&self) -> SahasraPaths {
            SahasraPaths::from_home(self.dir.clone())
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn shell_kind_display_as_str_and_serde_roundtrip() {
        assert_eq!(ShellKind::default(), ShellKind::Bash);
        let cases = [
            (ShellKind::Bash, "bash"),
            (ShellKind::Zsh, "zsh"),
            (ShellKind::Fish, "fish"),
            (ShellKind::Powershell, "powershell"),
        ];

        for (kind, expected) in cases {
            assert_eq!(kind.as_str(), expected);
            assert_eq!(kind.to_string(), expected);
            let encoded = serde_json::to_string(&kind).unwrap();
            assert_eq!(encoded, format!("\"{expected}\""));
            let decoded: ShellKind = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, kind);
        }
    }

    #[test]
    fn load_enclave_config_supports_file_fallback_and_rejects_invalid_names() {
        let home = TempHome::new("cfg");
        let paths = home.paths();

        // Missing file falls back to validated defaults.
        let fallback = load_enclave_config_from_paths(&paths, "staging").unwrap();
        assert_eq!(fallback.enclave.name, "staging");
        assert_eq!(fallback.network.isolation_level, IsolationLevel::L1);
        assert_eq!(fallback.network.routing_mode, RoutingMode::Direct);

        // Existing enclave.toml is parsed and validated.
        let mut custom = EnclaveConfig::default_for("prod-eu");
        custom.network.isolation_level = IsolationLevel::L2;
        custom.network.routing_mode = RoutingMode::Proxy;
        custom.network.upstream_proxy_ref = Some("vault://proxies/eu".to_owned());
        let cfg_path = paths.enclave_config_path("prod-eu");
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, custom.to_toml_string().unwrap()).unwrap();

        let loaded = load_enclave_config_from_paths(&paths, "prod-eu").unwrap();
        assert_eq!(loaded, custom);

        // Malformed TOML fails cleanly with EXIT_USAGE_OR_CONFIG.
        let broken_path = paths.enclave_config_path("broken");
        std::fs::create_dir_all(broken_path.parent().unwrap()).unwrap();
        std::fs::write(&broken_path, "not valid = [toml").unwrap();
        let err = load_enclave_config_from_paths(&paths, "broken").unwrap_err();
        assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG);
        assert_eq!(err.to_error_body().code, "INVALID_CONFIG");

        // Empty and path-traversal enclave names are rejected before any disk read.
        for bad_name in ["", "   ", "../escape", "a/b", ".hidden"] {
            let err = load_enclave_config_from_paths(&paths, bad_name).unwrap_err();
            assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG, "name `{bad_name}`");
            assert_eq!(err.to_error_body().code, "INVALID_CONFIG");
        }
    }

    #[test]
    fn compute_enclave_env_normalizes_proxy_and_never_exposes_vault_ref() {
        let mut direct_cfg = EnclaveConfig::default_for("dev");
        direct_cfg.network.isolation_level = IsolationLevel::L2;

        // Without proxy: only enclave metadata vars.
        let no_proxy = compute_enclave_env(&direct_cfg, None);
        assert_eq!(no_proxy.len(), 2);
        assert_eq!(
            no_proxy.get("SAHASRA_ENCLAVE").map(String::as_str),
            Some("dev")
        );
        assert_eq!(
            no_proxy.get("SAHASRA_ISOLATION_LEVEL").map(String::as_str),
            Some("l2")
        );

        // Blank proxy string behaves identically to None.
        assert_eq!(compute_enclave_env(&direct_cfg, Some("   ")), no_proxy);

        // Bare host:port gets http:// prefix.
        let normalized = compute_enclave_env(&direct_cfg, Some("  127.0.0.1:18080  "));
        assert_eq!(
            normalized.get("HTTP_PROXY").map(String::as_str),
            Some("http://127.0.0.1:18080")
        );
        assert_eq!(
            normalized.get("HTTPS_PROXY").map(String::as_str),
            Some("http://127.0.0.1:18080")
        );
        assert_eq!(
            normalized.get("ALL_PROXY").map(String::as_str),
            Some("http://127.0.0.1:18080")
        );
        assert_eq!(
            normalized.get("NO_PROXY").map(String::as_str),
            Some(DEFAULT_NO_PROXY)
        );

        // Explicit scheme is preserved verbatim.
        let socks = compute_enclave_env(&direct_cfg, Some("socks5://127.0.0.1:1080"));
        assert_eq!(
            socks.get("ALL_PROXY").map(String::as_str),
            Some("socks5://127.0.0.1:1080")
        );

        // Proxy routing mode without live proxy_addr marks SAHASRA_PROXY_ROUTING and never leaks vault://.
        let mut proxy_cfg = EnclaveConfig::default_for("corp");
        proxy_cfg.network.routing_mode = RoutingMode::Proxy;
        proxy_cfg.network.upstream_proxy_ref = Some("vault://proxies/corp-exit".to_owned());
        let proxy_hint_env = compute_enclave_env(&proxy_cfg, None);
        assert_eq!(
            proxy_hint_env
                .get("SAHASRA_PROXY_ROUTING")
                .map(String::as_str),
            Some("proxy")
        );
        assert!(!proxy_hint_env.contains_key("HTTP_PROXY"));
        assert!(!proxy_hint_env.contains_key("HTTPS_PROXY"));
        assert!(!proxy_hint_env.contains_key("ALL_PROXY"));
        assert!(proxy_hint_env.values().all(|val| !val.contains("vault://")));
    }

    #[test]
    fn format_env_exports_escapes_all_dialects_safely() {
        let mut vars = BTreeMap::new();
        vars.insert(
            "A_SPECIAL".to_owned(),
            r#"it's a\path $HOME `id` "quoted""#.to_owned(),
        );
        vars.insert("SAHASRA_ENCLAVE".to_owned(), "dev".to_owned());

        let bash = format_env_exports(ShellKind::Bash, &vars);
        assert_eq!(
            bash,
            concat!(
                r#"export A_SPECIAL='it'\''s a\path $HOME `id` "quoted"'"#,
                "\n",
                "export SAHASRA_ENCLAVE='dev'"
            )
        );
        assert_eq!(format_env_exports(ShellKind::Zsh, &vars), bash);

        let fish = format_env_exports(ShellKind::Fish, &vars);
        assert_eq!(
            fish,
            concat!(
                r#"set -gx A_SPECIAL 'it\'s a\\path $HOME `id` "quoted"'"#,
                "\n",
                "set -gx SAHASRA_ENCLAVE 'dev'"
            )
        );

        let ps = format_env_exports(ShellKind::Powershell, &vars);
        assert_eq!(
            ps,
            concat!(
                r#"$env:A_SPECIAL = 'it''s a\path $HOME `id` "quoted"'"#,
                "\n",
                "$env:SAHASRA_ENCLAVE = 'dev'"
            )
        );
    }

    #[test]
    fn build_env_export_with_paths_populates_metadata_and_omits_none_proxy_in_json() {
        let home = TempHome::new("env");
        let paths = home.paths();

        let no_proxy = build_env_export_with_paths(&paths, "alpha", ShellKind::Fish, None).unwrap();
        assert_eq!(no_proxy.enclave, "alpha");
        assert_eq!(no_proxy.shell, ShellKind::Fish);
        assert_eq!(no_proxy.isolation_level, "l1");
        assert_eq!(no_proxy.proxy_addr, None);
        assert!(no_proxy.script.contains("set -gx SAHASRA_ENCLAVE 'alpha'"));
        let json_val = serde_json::to_value(&no_proxy).unwrap();
        assert!(json_val.get("proxy_addr").is_none());

        let with_proxy = build_env_export_with_paths(
            &paths,
            "alpha",
            ShellKind::Powershell,
            Some("127.0.0.1:18081/p?q=a'b"),
        )
        .unwrap();
        assert_eq!(
            with_proxy.proxy_addr.as_deref(),
            Some("http://127.0.0.1:18081/p?q=a'b")
        );
        assert!(
            with_proxy
                .script
                .contains("$env:HTTP_PROXY = 'http://127.0.0.1:18081/p?q=a''b'")
        );
    }

    #[tokio::test]
    async fn run_enclave_exec_validates_inputs_and_supports_dry_run_without_spawning() {
        let home = TempHome::new("dryrun");
        let paths = home.paths();

        let empty_cmd = run_enclave_exec_with_paths(&paths, "dev", "   ", &[], None, None, false)
            .await
            .unwrap_err();
        assert_eq!(empty_cmd.exit_code(), EXIT_USAGE_OR_CONFIG);
        assert_eq!(empty_cmd.to_error_body().code, "INVALID_CONFIG");

        let zero_timeout = run_enclave_exec_with_paths(
            &paths,
            "dev",
            "echo",
            &[],
            None,
            Some(Duration::ZERO),
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(zero_timeout.exit_code(), EXIT_USAGE_OR_CONFIG);
        assert_eq!(zero_timeout.to_error_body().code, "INVALID_CONFIG");

        let bad_enclave =
            run_enclave_exec_with_paths(&paths, "../escape", "echo", &[], None, None, true)
                .await
                .unwrap_err();
        assert_eq!(bad_enclave.exit_code(), EXIT_USAGE_OR_CONFIG);

        // Non-existent binary succeeds in dry-run because no process is spawned.
        let args = vec!["--flag".to_owned(), "value".to_owned()];
        let preview = run_enclave_exec_with_paths(
            &paths,
            "dev",
            "__sahasra_nonexistent_binary_for_dry_run__",
            &args,
            Some("127.0.0.1:19999"),
            Some(Duration::from_secs(10)),
            true,
        )
        .await
        .unwrap();

        assert_eq!(preview.enclave, "dev");
        assert_eq!(
            preview.command,
            "__sahasra_nonexistent_binary_for_dry_run__"
        );
        assert_eq!(preview.args, args);
        assert!(preview.dry_run);
        assert!(!preview.timed_out);
        assert_eq!(preview.exit_code, EXIT_OK);
        assert!(preview.stdout.is_empty());
        assert!(preview.stderr.is_empty());
        assert_eq!(preview.elapsed_ms, 0);
        assert_eq!(
            preview.env.get("SAHASRA_ENCLAVE").map(String::as_str),
            Some("dev")
        );
        assert_eq!(
            preview.env.get("HTTP_PROXY").map(String::as_str),
            Some("http://127.0.0.1:19999")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_enclave_exec_injects_enclave_env_and_captures_nonzero_exit_code() {
        let home = TempHome::new("exec-real");
        let paths = home.paths();

        let mut cfg = EnclaveConfig::default_for("qa-exec");
        cfg.network.isolation_level = IsolationLevel::L2;
        let cfg_path = paths.enclave_config_path("qa-exec");
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, cfg.to_toml_string().unwrap()).unwrap();

        let script = concat!(
            r#"printf '%s|%s|%s|%s' "$SAHASRA_ENCLAVE" "$SAHASRA_ISOLATION_LEVEL" "$HTTP_PROXY" "$NO_PROXY";"#,
            r#" printf 'stderr-line' >&2;"#,
            r#" exit 42"#
        );
        let args = vec!["-c".to_owned(), script.to_owned()];

        let result = run_enclave_exec_with_paths(
            &paths,
            "qa-exec",
            "sh",
            &args,
            Some("127.0.0.1:18888"),
            Some(Duration::from_secs(5)),
            false,
        )
        .await
        .unwrap();

        assert_eq!(result.enclave, "qa-exec");
        assert_eq!(result.command, "sh");
        assert!(!result.dry_run);
        assert!(!result.timed_out);
        assert_eq!(result.exit_code, 42);
        assert_eq!(
            result.stdout,
            "qa-exec|l2|http://127.0.0.1:18888|localhost,127.0.0.1,::1"
        );
        assert_eq!(result.stderr, "stderr-line");
        assert_eq!(
            result.env.get("SAHASRA_ENCLAVE").map(String::as_str),
            Some("qa-exec")
        );
        assert_eq!(
            result.env.get("HTTP_PROXY").map(String::as_str),
            Some("http://127.0.0.1:18888")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_enclave_exec_enforces_fast_timeout() {
        let home = TempHome::new("exec-timeout");
        let paths = home.paths();
        let args = vec!["-c".to_owned(), "exec sleep 10".to_owned()];

        let started = Instant::now();
        let result = run_enclave_exec_with_paths(
            &paths,
            "dev",
            "sh",
            &args,
            None,
            Some(Duration::from_millis(150)),
            false,
        )
        .await
        .unwrap();

        assert!(
            started.elapsed() < Duration::from_secs(3),
            "timeout enforcement took too long: {:?}",
            started.elapsed()
        );
        assert!(!result.dry_run);
        assert!(result.timed_out);
        assert_eq!(result.exit_code, EXIT_ENGINE_TIMEOUT);
        assert!(
            result.stderr.contains("timed out"),
            "expected timeout notice in stderr, got: {:?}",
            result.stderr
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bash_env_exports_roundtrip_verbatim_under_real_posix_shell() {
        let mut vars = BTreeMap::new();
        let tricky = r"http://127.0.0.1:8080/?a=1&b='quoted' $NO_EXPAND `uname` \slash";
        vars.insert("SAHASRA_TRICKY".to_owned(), tricky.to_owned());

        let export_script = format_env_exports(ShellKind::Bash, &vars);
        let eval_cmd = format!("{export_script}; printf '%s' \"$SAHASRA_TRICKY\"");
        let output = Command::new("sh")
            .args(["-c", &eval_cmd])
            .output()
            .await
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), tricky);
    }

    fn write_l3_enclave_config(paths: &SahasraPaths, name: &str, level: IsolationLevel) {
        let mut cfg = EnclaveConfig::default_for(name);
        cfg.network.isolation_level = level;
        let cfg_path = paths.enclave_config_path(name);
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(&cfg_path, cfg.to_toml_string().unwrap()).unwrap();
    }

    #[cfg(unix)]
    fn write_executable_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[tokio::test]
    async fn l3_linux_fails_closed_on_non_linux_hosts() {
        let home = TempHome::new("l3-linux-host");
        let paths = home.paths();
        write_l3_enclave_config(&paths, "sec-linux", IsolationLevel::L3Linux);

        for host_os in ["macos", "windows"] {
            for dry_run in [true, false] {
                let exec_env = L3ExecEnv {
                    host_os: host_os.to_owned(),
                    unshare_bin: Some(OsString::from("/usr/bin/unshare")),
                    container_runtime: None,
                    container_image: None,
                    path_env: None,
                };
                let args = vec!["hello".to_owned()];
                let req = EnclaveExecRequest {
                    enclave: "sec-linux",
                    command: "echo",
                    args: &args,
                    proxy_addr: None,
                    timeout: None,
                    dry_run,
                };
                let err = run_enclave_exec_with_env(&paths, &req, &exec_env)
                    .await
                    .unwrap_err();
                assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG);
                let body = err.to_error_body();
                assert_eq!(body.code, "L3_ISOLATION_UNAVAILABLE");
                assert!(body.message.contains("l3_linux requires a Linux host"));
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let err = run_enclave_exec_with_paths(
                &paths,
                "sec-linux",
                "echo",
                &[String::from("hi")],
                None,
                None,
                false,
            )
            .await
            .unwrap_err();
            assert_eq!(err.to_error_body().code, "L3_ISOLATION_UNAVAILABLE");
        }
    }

    #[tokio::test]
    async fn l3_linux_requires_unshare_binary_and_wraps_on_linux() {
        let home = TempHome::new("l3-linux-unshare");
        let paths = home.paths();
        write_l3_enclave_config(&paths, "linux-box", IsolationLevel::L3Linux);

        let missing_env = L3ExecEnv {
            host_os: "linux".to_owned(),
            unshare_bin: None,
            container_runtime: None,
            container_image: None,
            path_env: Some(OsString::new()),
        };
        let args = vec!["--version".to_owned()];
        let missing_req = EnclaveExecRequest {
            enclave: "linux-box",
            command: "curl",
            args: &args,
            proxy_addr: None,
            timeout: None,
            dry_run: true,
        };
        let missing_err = run_enclave_exec_with_env(&paths, &missing_req, &missing_env)
            .await
            .unwrap_err();
        assert_eq!(missing_err.to_error_body().code, "L3_ISOLATION_UNAVAILABLE");
        assert!(missing_err.to_error_body().message.contains("unshare"));

        #[cfg(unix)]
        {
            let bin_dir = home.dir.join("bin");
            std::fs::create_dir_all(&bin_dir).unwrap();
            let mock_unshare = write_executable_script(&bin_dir, "unshare", "#!/bin/sh\nexit 0\n");

            let ready_env = L3ExecEnv {
                host_os: "linux".to_owned(),
                unshare_bin: None,
                container_runtime: None,
                container_image: None,
                path_env: Some(bin_dir.as_os_str().to_os_string()),
            };
            let preview = run_enclave_exec_with_env(&paths, &missing_req, &ready_env)
                .await
                .unwrap();
            assert!(preview.dry_run);
            assert_eq!(
                preview.isolation_wrapper.as_deref(),
                Some("l3_linux_unshare")
            );
            assert_eq!(
                preview.effective_command,
                vec![
                    mock_unshare.to_string_lossy().into_owned(),
                    "--user".to_owned(),
                    "--map-root-user".to_owned(),
                    "--net".to_owned(),
                    "--".to_owned(),
                    "curl".to_owned(),
                    "--version".to_owned(),
                ]
            );
        }
    }

    #[tokio::test]
    async fn l3_container_fails_closed_when_no_runtime_present() {
        let home = TempHome::new("l3-container-missing");
        let paths = home.paths();
        write_l3_enclave_config(&paths, "vault-box", IsolationLevel::L3Container);

        for runtime_override in [None, Some(OsString::new()), Some(OsString::from("none"))] {
            for dry_run in [true, false] {
                let exec_env = L3ExecEnv {
                    host_os: std::env::consts::OS.to_owned(),
                    unshare_bin: None,
                    container_runtime: runtime_override.clone(),
                    container_image: None,
                    path_env: Some(OsString::new()),
                };
                let args = vec!["https://example.com".to_owned()];
                let req = EnclaveExecRequest {
                    enclave: "vault-box",
                    command: "curl",
                    args: &args,
                    proxy_addr: None,
                    timeout: None,
                    dry_run,
                };
                let err = run_enclave_exec_with_env(&paths, &req, &exec_env)
                    .await
                    .unwrap_err();
                assert_eq!(err.exit_code(), EXIT_USAGE_OR_CONFIG);
                let body = err.to_error_body();
                assert_eq!(body.code, "L3_ISOLATION_UNAVAILABLE");
                assert!(body.message.contains("l3_container"));
                assert!(body.message.contains("orb/colima/docker/podman"));
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn l3_container_dry_run_and_spawn_with_mock_runtime() {
        let home = TempHome::new("l3-container-mock");
        let paths = home.paths();
        write_l3_enclave_config(&paths, "isolated-c", IsolationLevel::L3Container);

        let bin_dir = home.dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let mock_docker =
            write_executable_script(&bin_dir, "docker", "#!/bin/sh\nprintf '%s\n' \"$@\"\n");

        let dry_env = L3ExecEnv {
            host_os: std::env::consts::OS.to_owned(),
            unshare_bin: None,
            container_runtime: None,
            container_image: None,
            path_env: Some(bin_dir.as_os_str().to_os_string()),
        };
        let args = vec!["-s".to_owned(), "https://example.com".to_owned()];
        let dry_req = EnclaveExecRequest {
            enclave: "isolated-c",
            command: "curl",
            args: &args,
            proxy_addr: Some("127.0.0.1:18080"),
            timeout: Some(Duration::from_secs(5)),
            dry_run: true,
        };
        let preview = run_enclave_exec_with_env(&paths, &dry_req, &dry_env)
            .await
            .unwrap();
        assert!(preview.dry_run);
        assert_eq!(
            preview.isolation_wrapper.as_deref(),
            Some("l3_container:docker")
        );
        assert_eq!(
            preview.effective_command.first().map(String::as_str),
            Some(mock_docker.to_string_lossy().as_ref())
        );
        assert!(
            preview
                .effective_command
                .windows(3)
                .any(|w| w == ["run", "--rm", "--network=none"])
        );
        assert!(
            preview
                .effective_command
                .windows(2)
                .any(|w| w == ["-e", "SAHASRA_ENCLAVE=isolated-c"])
        );
        assert!(
            preview
                .effective_command
                .windows(2)
                .any(|w| w == ["-e", "HTTP_PROXY=http://127.0.0.1:18080"])
        );
        assert!(preview.effective_command.ends_with(&[
            DEFAULT_L3_CONTAINER_IMAGE.to_owned(),
            "curl".to_owned(),
            "-s".to_owned(),
            "https://example.com".to_owned(),
        ]));

        let custom_env = L3ExecEnv {
            host_os: std::env::consts::OS.to_owned(),
            unshare_bin: None,
            container_runtime: Some(mock_docker.as_os_str().to_os_string()),
            container_image: Some("ghcr.io/sahasra/runner:latest".to_owned()),
            path_env: Some(OsString::new()),
        };
        let live_req = EnclaveExecRequest {
            enclave: "isolated-c",
            command: "curl",
            args: &args,
            proxy_addr: None,
            timeout: Some(Duration::from_secs(5)),
            dry_run: false,
        };
        let live = run_enclave_exec_with_env(&paths, &live_req, &custom_env)
            .await
            .unwrap();
        assert!(!live.dry_run);
        assert_eq!(live.exit_code, 0);
        assert_eq!(
            live.isolation_wrapper.as_deref(),
            Some("l3_container:docker")
        );
        assert!(live.stdout.contains("--network=none"));
        assert!(live.stdout.contains("SAHASRA_ENCLAVE=isolated-c"));
        assert!(live.stdout.contains("ghcr.io/sahasra/runner:latest"));
    }
}
