//! Async execution contract shared by `SwarmScheduler` and `WorkflowDag`, along with
//! a deterministic `MockHandExecutor` for concurrency, retry, timeout, and cancellation tests.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use dashmap::DashMap;
use sahasra_core::{ActKind, HandId, HandKind, SahasraError, SwarmTaskSpec};
use serde::{Deserialize, Serialize};

use crate::error::{SwarmError, SwarmResult};

/// Heap-allocated, `Send`-bound future returned by [`HandTaskExecutor::execute`].
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Normalized execution payload passed to a [`HandTaskExecutor`] for either a Browser or CLI Hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandTaskInput {
    pub task_id: String,
    pub name: Option<String>,
    pub enclave: String,
    pub kind: HandKind,
    pub url: Option<String>,
    pub actions: Vec<ActKind>,
    pub command: Option<Vec<String>>,
    pub env: BTreeMap<String, String>,
    pub attempt: u32,
}

impl HandTaskInput {
    /// Builds a browser [`HandTaskInput`] from a declarative [`SwarmTaskSpec`].
    pub fn from_swarm_spec(spec: &SwarmTaskSpec, default_enclave: &str, attempt: u32) -> Self {
        let enclave = spec
            .enclave
            .clone()
            .unwrap_or_else(|| default_enclave.to_owned());
        Self {
            task_id: spec.id.clone(),
            name: spec.name.clone(),
            enclave,
            kind: HandKind::Browser,
            url: Some(spec.url.clone()),
            actions: spec.actions.clone(),
            command: None,
            env: BTreeMap::new(),
            attempt,
        }
    }

    /// Constructs a [`HandKind::Browser`] execution input.
    pub fn browser(
        task_id: impl Into<String>,
        enclave: impl Into<String>,
        url: impl Into<String>,
        actions: Vec<ActKind>,
        attempt: u32,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            name: None,
            enclave: enclave.into(),
            kind: HandKind::Browser,
            url: Some(url.into()),
            actions,
            command: None,
            env: BTreeMap::new(),
            attempt,
        }
    }

    /// Constructs a [`HandKind::Cli`] execution input.
    pub fn cli(
        task_id: impl Into<String>,
        enclave: impl Into<String>,
        command: Vec<String>,
        env: BTreeMap<String, String>,
        attempt: u32,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            name: None,
            enclave: enclave.into(),
            kind: HandKind::Cli,
            url: None,
            actions: Vec::new(),
            command: Some(command),
            env,
            attempt,
        }
    }
}

/// Execution output returned by a [`HandTaskExecutor`] upon task completion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandTaskOutput {
    pub hand_id: HandId,
    pub url: Option<String>,
    pub snapshot_rev: Option<u64>,
    pub output: Option<String>,
    pub artifacts: BTreeMap<String, serde_json::Value>,
}

/// Polymorphic async task execution contract implemented by real runtime drivers and mocks.
pub trait HandTaskExecutor: Send + Sync + std::fmt::Debug {
    /// Executes a single task attempt and returns its structured [`HandTaskOutput`].
    fn execute(&self, input: HandTaskInput) -> BoxFuture<'_, SwarmResult<HandTaskOutput>>;
}

/// Scripted per-task execution behavior used by [`MockHandExecutor`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MockTaskBehavior {
    /// Sleeps for `delay_ms` (if non-zero) and succeeds with the configured output and artifacts.
    Succeed {
        delay_ms: u64,
        output: String,
        snapshot_rev: u64,
        artifacts: BTreeMap<String, serde_json::Value>,
    },
    /// Fails for the first `fail_times` invocations and succeeds on all subsequent invocations.
    FailNTimesThenSucceed {
        fail_times: u32,
        error_message: String,
        retryable: bool,
        delay_ms: u64,
        output: String,
    },
    /// Fails on every invocation with either a retryable or non-retryable [`SwarmError`].
    AlwaysFail {
        error_message: String,
        retryable: bool,
        delay_ms: u64,
    },
    /// Never resolves; used for deterministic timeout and cooperative cancellation testing.
    SleepForever,
}

/// RAII guard that tracks active in-flight executions and peak concurrency even across
/// timeout or cancellation drops.
struct ActiveExecutionGuard<'a> {
    active_count: &'a AtomicUsize,
}

impl<'a> ActiveExecutionGuard<'a> {
    fn enter(active_count: &'a AtomicUsize, peak_concurrency: &AtomicUsize) -> Self {
        let current = active_count.fetch_add(1, Ordering::AcqRel) + 1;
        peak_concurrency.fetch_max(current, Ordering::AcqRel);
        Self { active_count }
    }
}

impl Drop for ActiveExecutionGuard<'_> {
    fn drop(&mut self) {
        self.active_count.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Deterministic in-memory [`HandTaskExecutor`] with per-task scripted behaviors,
/// atomic concurrency high-water tracking, and invocation recording.
#[derive(Debug)]
pub struct MockHandExecutor {
    behaviors: DashMap<String, MockTaskBehavior>,
    default_delay_ms: u64,
    default_output: Option<String>,
    active_count: AtomicUsize,
    peak_concurrency: AtomicUsize,
    invocation_counts: DashMap<String, u32>,
    recorded_inputs: DashMap<String, Vec<HandTaskInput>>,
}

impl Default for MockHandExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl MockHandExecutor {
    /// Creates a new [`MockHandExecutor`] with zero default delay and no scripted failures.
    pub fn new() -> Self {
        Self {
            behaviors: DashMap::new(),
            default_delay_ms: 0,
            default_output: None,
            active_count: AtomicUsize::new(0),
            peak_concurrency: AtomicUsize::new(0),
            invocation_counts: DashMap::new(),
            recorded_inputs: DashMap::new(),
        }
    }

    /// Sets the default delay applied to tasks without an explicit [`MockTaskBehavior`].
    pub const fn with_default_delay_ms(mut self, delay_ms: u64) -> Self {
        self.default_delay_ms = delay_ms;
        self
    }

    /// Sets a custom default output string for tasks without an explicit [`MockTaskBehavior`].
    pub fn with_default_output(mut self, output: impl Into<String>) -> Self {
        self.default_output = Some(output.into());
        self
    }

    /// Registers or replaces the scripted [`MockTaskBehavior`] for `task_id`.
    pub fn set_behavior(&self, task_id: impl Into<String>, behavior: MockTaskBehavior) {
        self.behaviors.insert(task_id.into(), behavior);
    }

    /// Removes any scripted behavior for `task_id`, restoring default success behavior.
    pub fn clear_behavior(&self, task_id: &str) {
        self.behaviors.remove(task_id);
    }

    /// Returns the maximum number of concurrently executing tasks observed so far.
    pub fn peak_concurrency(&self) -> usize {
        self.peak_concurrency.load(Ordering::Acquire)
    }

    /// Returns the number of currently in-flight executions.
    pub fn active_count(&self) -> usize {
        self.active_count.load(Ordering::Acquire)
    }

    /// Returns the total number of invocations recorded for `task_id`.
    pub fn attempts_for(&self, task_id: &str) -> u32 {
        self.invocation_counts
            .get(task_id)
            .map_or(0, |entry| *entry.value())
    }

    /// Returns a cloned snapshot of all [`HandTaskInput`]s received for `task_id`.
    pub fn recorded_inputs(&self, task_id: &str) -> Vec<HandTaskInput> {
        self.recorded_inputs
            .get(task_id)
            .map_or_else(Vec::new, |entry| entry.value().clone())
    }

    /// Resets concurrency high-water marks, invocation counters, and recorded inputs
    /// while preserving configured per-task behaviors.
    pub fn reset_metrics(&self) {
        self.active_count.store(0, Ordering::Release);
        self.peak_concurrency.store(0, Ordering::Release);
        self.invocation_counts.clear();
        self.recorded_inputs.clear();
    }
    fn record_invocation(&self, input: &HandTaskInput) -> (u32, Option<MockTaskBehavior>) {
        let invocation = {
            let mut count = self
                .invocation_counts
                .entry(input.task_id.clone())
                .or_insert(0);
            *count = count.saturating_add(1);
            *count
        };
        self.recorded_inputs
            .entry(input.task_id.clone())
            .or_default()
            .push(input.clone());
        let behavior = self
            .behaviors
            .get(&input.task_id)
            .map(|entry| entry.value().clone());
        (invocation, behavior)
    }

    async fn evaluate_behavior(
        &self,
        input: HandTaskInput,
        invocation: u32,
        behavior: Option<MockTaskBehavior>,
    ) -> SwarmResult<HandTaskOutput> {
        let task_id = input.task_id;
        let hand_id = HandId::new(format!("mock-{task_id}-a{invocation}"));

        match behavior {
            Some(MockTaskBehavior::Succeed {
                delay_ms,
                output,
                snapshot_rev,
                artifacts,
            }) => {
                sleep_if_positive(delay_ms).await;
                Ok(HandTaskOutput {
                    hand_id,
                    url: input.url,
                    snapshot_rev: Some(snapshot_rev),
                    output: Some(output),
                    artifacts,
                })
            }
            Some(MockTaskBehavior::FailNTimesThenSucceed {
                fail_times,
                error_message,
                retryable,
                delay_ms,
                output,
            }) => {
                sleep_if_positive(delay_ms).await;
                if invocation <= fail_times {
                    Err(mock_failure(task_id, invocation, error_message, retryable))
                } else {
                    Ok(HandTaskOutput {
                        hand_id,
                        url: input.url,
                        snapshot_rev: Some(u64::from(invocation)),
                        output: Some(output),
                        artifacts: BTreeMap::new(),
                    })
                }
            }
            Some(MockTaskBehavior::AlwaysFail {
                error_message,
                retryable,
                delay_ms,
            }) => {
                sleep_if_positive(delay_ms).await;
                Err(mock_failure(task_id, invocation, error_message, retryable))
            }
            Some(MockTaskBehavior::SleepForever) => {
                std::future::pending::<SwarmResult<HandTaskOutput>>().await
            }
            None => {
                sleep_if_positive(self.default_delay_ms).await;
                let output = self
                    .default_output
                    .clone()
                    .unwrap_or_else(|| format!("ok:{task_id}"));
                Ok(HandTaskOutput {
                    hand_id,
                    url: input.url,
                    snapshot_rev: Some(1),
                    output: Some(output),
                    artifacts: BTreeMap::new(),
                })
            }
        }
    }
}

async fn sleep_if_positive(delay_ms: u64) {
    if delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }
}

fn mock_failure(
    task_id: String,
    attempts: u32,
    error_message: String,
    retryable: bool,
) -> SwarmError {
    if retryable {
        SwarmError::TaskExecutionFailed {
            task_id,
            attempts,
            message: error_message,
        }
    } else {
        SwarmError::Core(SahasraError::PolicyDenied(error_message))
    }
}

impl HandTaskExecutor for MockHandExecutor {
    fn execute(&self, input: HandTaskInput) -> BoxFuture<'_, SwarmResult<HandTaskOutput>> {
        Box::pin(async move {
            let guard = ActiveExecutionGuard::enter(&self.active_count, &self.peak_concurrency);
            let (invocation, behavior) = self.record_invocation(&input);
            let result = self.evaluate_behavior(input, invocation, behavior).await;
            drop(guard);
            result
        })
    }
}
