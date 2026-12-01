//! Bounded parallel Swarm fan-out scheduler, `petgraph`-backed DAG orchestration engine,
//! and topic-filtered Multi-Cursor event broadcast bus for Sahasra.

pub mod bus;
pub mod dag;
pub mod scheduler;

pub use bus::{
    CURSOR_COLOR_TOKENS, CursorPalette, DEFAULT_BUS_CAPACITY, EventEnvelope, EventFilter,
    EventTopic, FilteredEventStream, SwarmEventBus, event_hand_id, topic_of,
};
pub use dag::{
    DagCheckpoint, DagEngine, DagNodeKind, DagNodeOutcome, DagNodeSpec, DagNodeState, DagRunReport,
    DagWorkflowSpec,
};
pub use scheduler::{
    DEFAULT_MAX_RETRIES, DEFAULT_RETRY_BACKOFF_BASE, DEFAULT_TASK_TIMEOUT, SwarmExecutionConfig,
    SwarmHandle, SwarmScheduler, request_from_task_file,
};
