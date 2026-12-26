//! Compact AXTree pruner, stable `@hN:eM` handle registry, stale-ref protection,
//! and incremental Delta Diff engine.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

pub use sahasra_core::{AxStates, CheckedState};
use sahasra_core::{
    HandId, SahasraError, SahasraResult, SnapshotMode, SnapshotNode, SnapshotRequest,
    SnapshotResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Stable error marker included in [`SahasraError::ProtocolError`] messages when a handle
/// is unknown, invalidated by navigation, or mismatched against `expected_rev`.
pub const STALE_ELEMENT_REF_CODE: &str = "STALE_ELEMENT_REF";

/// Maximum number of historical snapshot revisions retained per hand for `since_rev` diffs.
const MAX_SNAPSHOT_HISTORY: usize = 32;

/// Maximum character length retained for non-interactive `cell` prose before clean word-boundary
/// truncation with `"..."`.
const MAX_CELL_TEXT_CHARS: usize = 72;

/// Axis-aligned bounding rectangle in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BoundingBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl BoundingBox {
    /// Returns the geometric center `(x, y)` of this bounding box.
    pub fn center(self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// Engine-neutral raw accessibility node ingested by [`SnapshotEngine`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RawAxNode {
    pub role: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Accessible state is distinct from the control's value and display name.
    #[serde(default, skip_serializing_if = "AxStates::is_empty")]
    pub states: AxStates,
    /// Rendering hints available only from native HTML parsing.
    #[serde(skip)]
    pub table: TableLayout,
    #[serde(default)]
    pub focusable: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_dom_node_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<BoundingBox>,
}

/// A DOM row identity never substitutes for a cell's own backend identity.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TableLayout {
    pub(crate) row: Option<usize>,
    pub(crate) prose: bool,
}

fn append_states(states: AxStates, line: &mut String) {
    if let Some(checked) = states.checked {
        line.push_str(match checked {
            CheckedState::True => " [checked=true]",
            CheckedState::False => " [checked=false]",
            CheckedState::Mixed => " [checked=mixed]",
        });
    }
    for (key, state) in [
        ("expanded", states.expanded),
        ("selected", states.selected),
        ("disabled", states.disabled),
        ("readonly", states.readonly),
    ] {
        if let Some(value) = state {
            let _ = write!(line, " [{key}={value}]");
        }
    }
}

/// Resolved target metadata returned by [`SnapshotEngine::resolve_handle`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedElement {
    pub handle: String,
    pub rev: u64,
    pub backend_dom_node_id: Option<i64>,
    pub bounds: Option<BoundingBox>,
    pub node: SnapshotNode,
}

#[derive(Debug, Clone)]
struct ActiveHandleEntry {
    rev: u64,
    backend_dom_node_id: Option<i64>,
    bounds: Option<BoundingBox>,
    node: SnapshotNode,
}

#[derive(Debug, Clone)]
struct StoredSnapshot {
    url: String,
    title: String,
    nodes: Vec<SnapshotNode>,
}

#[derive(Debug)]
struct HandSnapshotState {
    current_rev: u64,
    next_elem_seq: u64,
    invalidated: bool,
    has_full_baseline: bool,
    active_handles: BTreeMap<String, ActiveHandleEntry>,
    dom_id_to_handle: HashMap<i64, String>,
    key_to_handle: HashMap<(String, String, usize), String>,
    history: BTreeMap<u64, StoredSnapshot>,
}

impl Default for HandSnapshotState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
struct PreparedNode {
    table_row: Option<usize>,
    role: String,
    name: String,
    value: Option<String>,
    states: AxStates,
    focusable: bool,
    backend_dom_node_id: Option<i64>,
    bounds: Option<BoundingBox>,
}

type AssignedHandles = (
    Vec<SnapshotNode>,
    Vec<(String, Option<i64>, Option<BoundingBox>, SnapshotNode)>,
    HashMap<i64, String>,
    HashMap<(String, String, usize), String>,
);

impl HandSnapshotState {
    fn new() -> Self {
        Self {
            current_rev: 0,
            next_elem_seq: 1,
            invalidated: false,
            has_full_baseline: false,
            active_handles: BTreeMap::new(),
            dom_id_to_handle: HashMap::new(),
            key_to_handle: HashMap::new(),
            history: BTreeMap::new(),
        }
    }

    fn alloc_handle(&mut self, hand_id: &HandId) -> String {
        let seq = self.next_elem_seq;
        self.next_elem_seq = self.next_elem_seq.saturating_add(1);
        format!("@{}:e{seq}", hand_id.as_str())
    }

    fn invalidate(&mut self) {
        self.active_handles.clear();
        self.dom_id_to_handle.clear();
        self.key_to_handle.clear();
        self.invalidated = true;
        self.has_full_baseline = false;
    }

    fn prune_history(&mut self) {
        while self.history.len() > MAX_SNAPSHOT_HISTORY {
            if let Some(&oldest_rev) = self.history.keys().next() {
                self.history.remove(&oldest_rev);
            } else {
                break;
            }
        }
    }

    fn assign_handles(&mut self, hand_id: &HandId, kept: &[PreparedNode]) -> AssignedHandles {
        let mut next_nodes = Vec::with_capacity(kept.len());
        let mut next_entries = Vec::with_capacity(kept.len());
        let mut used_handles = HashSet::with_capacity(kept.len());
        let mut occurrence_counts: HashMap<(String, String), usize> = HashMap::new();
        let mut next_dom_map = HashMap::new();
        let mut next_key_map = HashMap::new();

        for item in kept {
            let occ_key = (item.role.clone(), item.name.clone());
            let occ_idx = *occurrence_counts.get(&occ_key).unwrap_or(&0);
            occurrence_counts.insert(occ_key, occ_idx + 1);
            let fallback_key = (item.role.clone(), item.name.clone(), occ_idx);

            let existing_handle = item
                .backend_dom_node_id
                .and_then(|dom_id| self.dom_id_to_handle.get(&dom_id).cloned())
                .filter(|handle| {
                    self.active_handles.get(handle).is_none_or(|entry| {
                        (entry.node.role == "upload") == (item.role == "upload")
                    })
                })
                // Matching by name is for backends without identity information.
                // An intervening snapshot must not make an old revision valid
                // for a different DOM node carrying the very same text.
                .or_else(|| {
                    if item.role == "upload" || item.backend_dom_node_id.is_some() {
                        None
                    } else {
                        self.key_to_handle.get(&fallback_key).cloned()
                    }
                });

            let handle = match existing_handle {
                Some(h) if !used_handles.contains(&h) => h,
                _ => self.alloc_handle(hand_id),
            };
            used_handles.insert(handle.clone());

            if let Some(dom_id) = item.backend_dom_node_id {
                next_dom_map.insert(dom_id, handle.clone());
            }
            next_key_map.insert(fallback_key, handle.clone());

            let snap_node = SnapshotNode {
                handle: handle.clone(),
                role: item.role.clone(),
                name: item.name.clone(),
                value: item.value.clone(),
                focusable: item.focusable,
                states: item.states,
            };
            next_nodes.push(snap_node.clone());
            next_entries.push((handle, item.backend_dom_node_id, item.bounds, snap_node));
        }

        (next_nodes, next_entries, next_dom_map, next_key_map)
    }
    fn capture_partial(
        &mut self,
        hand_id: &HandId,
        url: &str,
        title: &str,
        kept_full: &[PreparedNode],
        req: &SnapshotRequest,
        is_scoped: bool,
    ) -> SnapshotResponse {
        let limit = req
            .max_nodes
            .unwrap_or(kept_full.len())
            .min(kept_full.len());
        let kept_slice = &kept_full[..limit];
        let (next_nodes, next_entries, next_dom_map, next_key_map) =
            self.assign_handles(hand_id, kept_slice);

        let prev_latest_rev = self.current_rev;
        let response_rev = if !self.invalidated && prev_latest_rev > 0 {
            prev_latest_rev
        } else {
            let bumped = prev_latest_rev.saturating_add(1);
            self.current_rev = bumped;
            self.invalidated = false;
            bumped
        };

        for (handle, backend_dom_node_id, bounds, node) in next_entries {
            self.active_handles.insert(
                handle,
                ActiveHandleEntry {
                    rev: response_rev,
                    backend_dom_node_id,
                    bounds,
                    node,
                },
            );
        }
        self.dom_id_to_handle.extend(next_dom_map);
        for (key, handle) in next_key_map {
            if is_scoped {
                self.key_to_handle.entry(key).or_insert(handle);
            } else {
                self.key_to_handle.insert(key, handle);
            }
        }

        match req.mode {
            SnapshotMode::Full => {
                let text = render_full_snapshot(
                    hand_id,
                    response_rev,
                    url,
                    title,
                    &next_nodes,
                    kept_slice,
                );
                SnapshotResponse {
                    hand_id: hand_id.clone(),
                    rev: response_rev,
                    url: url.to_owned(),
                    title: title.to_owned(),
                    changed: true,
                    mode: SnapshotMode::Full,
                    nodes: next_nodes,
                    removed_handles: Vec::new(),
                    text,
                }
            }
            SnapshotMode::Diff => {
                let baseline_rev = req.since_rev.unwrap_or(prev_latest_rev);
                let baseline = self.history.get(&baseline_rev).cloned();
                if !is_scoped && let Some(ref base) = baseline {
                    let (full_nodes, full_entries, full_dom_map, full_key_map) =
                        self.assign_handles(hand_id, kept_full);
                    for (handle, backend_dom_node_id, bounds, node) in full_entries {
                        self.active_handles.insert(
                            handle,
                            ActiveHandleEntry {
                                rev: response_rev,
                                backend_dom_node_id,
                                bounds,
                                node,
                            },
                        );
                    }
                    self.dom_id_to_handle.extend(full_dom_map);
                    self.key_to_handle.extend(full_key_map);
                    build_diff_response(
                        hand_id,
                        baseline_rev,
                        Some(base),
                        response_rev,
                        url,
                        title,
                        &full_nodes,
                    )
                } else {
                    build_diff_response(
                        hand_id,
                        baseline_rev,
                        baseline.as_ref(),
                        response_rev,
                        url,
                        title,
                        &next_nodes,
                    )
                }
            }
        }
    }
}

/// Counters that belong to the Hand, not to the lifetime of its browser process.
/// There are deliberately no page contents or live DOM identifiers here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotSequence {
    pub rev: u64,
    pub next_elem_seq: u64,
}

/// Stateful per-hand AXTree compactor, stable `@hN:eM` handle registry, and Delta Diff engine.
#[derive(Debug, Default)]
pub struct SnapshotEngine {
    hands: HashMap<HandId, HandSnapshotState>,
}

impl SnapshotEngine {
    /// Creates an empty [`SnapshotEngine`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the latest committed `snapshot_rev` for `hand_id` (0 if never captured).
    pub fn current_rev(&self, hand_id: &HandId) -> u64 {
        self.hands.get(hand_id).map_or(0, |state| state.current_rev)
    }

    pub(crate) fn sequence(&self, hand_id: &HandId) -> SnapshotSequence {
        SnapshotSequence {
            rev: self.current_rev(hand_id),
            next_elem_seq: self
                .hands
                .get(hand_id)
                .map_or(1, |state| state.next_elem_seq),
        }
    }

    /// Start a replacement runtime with fresh bindings and no prior page baseline.
    pub(crate) fn continue_sequence(&mut self, hand_id: &HandId, sequence: SnapshotSequence) {
        let state = self.hands.entry(hand_id.clone()).or_default();
        state.invalidate();
        state.history.clear();
        state.current_rev = state.current_rev.max(sequence.rev);
        state.next_elem_seq = state.next_elem_seq.max(sequence.next_elem_seq);
    }

    /// Invalidates all active element handles for `hand_id` (for example after page navigation).
    ///
    /// Previously issued handles will subsequently fail with `STALE_ELEMENT_REF`.
    pub fn invalidate_hand(&mut self, hand_id: &HandId) {
        if let Some(state) = self.hands.get_mut(hand_id) {
            state.invalidate();
        }
    }

    /// Invalidates active handles across every tracked hand (for example after driver navigation).
    pub fn invalidate_all(&mut self) {
        for state in self.hands.values_mut() {
            state.invalidate();
        }
    }

    /// Drops element handles and diff baselines when switching page targets.
    pub(crate) fn invalidate_for_target_change(&mut self) {
        for state in self.hands.values_mut() {
            state.invalidate();
            state.history.clear();
        }
    }

    /// Prunes `raw_nodes`, assigns stable `@<hand_id>:e<seq>` handles, updates per-hand
    /// revision state, and renders either a full compact snapshot or an incremental Delta Diff.
    pub fn capture(
        &mut self,
        hand_id: &HandId,
        url: &str,
        title: &str,
        raw_nodes: &[RawAxNode],
        req: &SnapshotRequest,
    ) -> SnapshotResponse {
        let state = self.hands.entry(hand_id.clone()).or_default();

        let kept_full = compact_raw_nodes(
            raw_nodes,
            CompactOptions {
                include_text: req.include_text,
                include_iframes: req.include_iframes,
            },
        );
        let is_scoped = req
            .selector
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        let is_truncated = req.max_nodes.is_some_and(|limit| limit < kept_full.len());
        if is_scoped || is_truncated {
            // Preserve all existing page handles and the full-page `--diff` baseline when
            // capturing scoped (`--selector`) or truncated (`--max-nodes`) snapshots.
            return state.capture_partial(hand_id, url, title, &kept_full, req, is_scoped);
        }

        let (next_nodes, next_entries, next_dom_map, next_key_map) =
            state.assign_handles(hand_id, &kept_full);

        let prev_latest_rev = state.current_rev;

        let unchanged_vs_latest = state.has_full_baseline
            && !state.invalidated
            && prev_latest_rev > 0
            && state.history.get(&prev_latest_rev).is_some_and(|prev| {
                prev.url == url && prev.title == title && prev.nodes == next_nodes
            });

        let new_rev = if unchanged_vs_latest {
            prev_latest_rev
        } else {
            let bumped = prev_latest_rev.saturating_add(1);
            state.current_rev = bumped;
            state.invalidated = false;
            state.has_full_baseline = true;
            state.history.insert(
                bumped,
                StoredSnapshot {
                    url: url.to_owned(),
                    title: title.to_owned(),
                    nodes: next_nodes.clone(),
                },
            );
            state.prune_history();
            bumped
        };

        state.active_handles.clear();
        for (handle, backend_dom_node_id, bounds, node) in next_entries {
            state.active_handles.insert(
                handle,
                ActiveHandleEntry {
                    rev: new_rev,
                    backend_dom_node_id,
                    bounds,
                    node,
                },
            );
        }
        state.dom_id_to_handle = next_dom_map;
        state.key_to_handle = next_key_map;

        match req.mode {
            SnapshotMode::Full => {
                let text =
                    render_full_snapshot(hand_id, new_rev, url, title, &next_nodes, &kept_full);
                SnapshotResponse {
                    hand_id: hand_id.clone(),
                    rev: new_rev,
                    url: url.to_owned(),
                    title: title.to_owned(),
                    changed: !unchanged_vs_latest,
                    mode: SnapshotMode::Full,
                    nodes: next_nodes,
                    removed_handles: Vec::new(),
                    text,
                }
            }
            SnapshotMode::Diff => {
                let baseline_rev = req.since_rev.unwrap_or(prev_latest_rev);
                let baseline = if baseline_rev > 0 {
                    state.history.get(&baseline_rev)
                } else {
                    None
                };
                build_diff_response(
                    hand_id,
                    baseline_rev,
                    baseline,
                    new_rev,
                    url,
                    title,
                    &next_nodes,
                )
            }
        }
    }

    /// Backend nodes still referenced by active handles, including handles retained by a partial capture.
    pub(crate) fn active_backend_node_ids(&self) -> HashSet<i64> {
        self.hands
            .values()
            .flat_map(|state| state.active_handles.values())
            .filter_map(|entry| entry.backend_dom_node_id)
            .collect()
    }

    /// Resolves a short handle (`@h1:e3`) against its owning hand's active registry.
    ///
    /// Returns [`SahasraError::ProtocolError`] containing [`STALE_ELEMENT_REF_CODE`]
    /// if the handle format is invalid, unknown, removed, invalidated, or if
    /// `expected_rev` does not match the hand's current `snapshot_rev`.
    pub fn resolve_handle(
        &self,
        handle: &str,
        expected_rev: Option<u64>,
    ) -> SahasraResult<ResolvedElement> {
        let hand_id = parse_hand_id_from_handle(handle).ok_or_else(|| {
            stale_ref_error(handle, None, "malformed handle (expected `@<hand>:e<seq>`)")
        })?;
        self.resolve_handle_for_hand(&hand_id, handle, expected_rev)
    }

    /// Resolves `handle` while additionally enforcing that it belongs to `hand_id`.
    pub fn resolve_handle_for_hand(
        &self,
        hand_id: &HandId,
        handle: &str,
        expected_rev: Option<u64>,
    ) -> SahasraResult<ResolvedElement> {
        let Some(parsed_hand) = parse_hand_id_from_handle(handle) else {
            return Err(stale_ref_error(
                handle,
                self.hands.get(hand_id).map(|s| s.current_rev),
                "malformed handle (expected `@<hand>:e<seq>`)",
            ));
        };
        if &parsed_hand != hand_id {
            return Err(stale_ref_error(
                handle,
                self.hands.get(hand_id).map(|s| s.current_rev),
                &format!("handle belongs to hand `{parsed_hand}`, not `{hand_id}`"),
            ));
        }

        let Some(state) = self.hands.get(hand_id) else {
            return Err(stale_ref_error(handle, Some(0), "no snapshot captured yet"));
        };

        if let Some(exp) = expected_rev
            && exp != state.current_rev
        {
            return Err(stale_ref_error(
                handle,
                Some(state.current_rev),
                &format!(
                    "expected snapshot_rev {exp}, current snapshot_rev is {}",
                    state.current_rev
                ),
            ));
        }

        let Some(entry) = state.active_handles.get(handle) else {
            return Err(stale_ref_error(
                handle,
                Some(state.current_rev),
                "element no longer present in active snapshot",
            ));
        };

        Ok(ResolvedElement {
            handle: handle.to_owned(),
            rev: entry.rev,
            backend_dom_node_id: entry.backend_dom_node_id,
            bounds: entry.bounds,
            node: entry.node.clone(),
        })
    }

    /// Updates the cached `backend_dom_node_id` for an active handle after unambiguous
    /// DOM self-healing so subsequent actions reuse the newly mounted node directly.
    /// Reject a replacement that already belongs to another live handle.
    pub fn update_handle_backend_dom_node_id(
        &mut self,
        hand_id: &HandId,
        handle: &str,
        new_backend_dom_node_id: i64,
    ) -> bool {
        let Some(state) = self.hands.get_mut(hand_id) else {
            return false;
        };
        if let Some(owner) = state.dom_id_to_handle.get(&new_backend_dom_node_id)
            && owner != handle
            && state
                .active_handles
                .get(owner)
                .is_some_and(|entry| entry.backend_dom_node_id == Some(new_backend_dom_node_id))
        {
            return false;
        }
        let Some(entry) = state.active_handles.get_mut(handle) else {
            return false;
        };
        if let Some(old_id) = entry.backend_dom_node_id
            && state.dom_id_to_handle.get(&old_id).map(String::as_str) == Some(handle)
        {
            state.dom_id_to_handle.remove(&old_id);
        }
        // Unguarded actions may recover a unique remount. Such a recovery
        // cannot keep the old revision eligible for future guarded writes.
        state.invalidated |= entry.backend_dom_node_id != Some(new_backend_dom_node_id);
        entry.backend_dom_node_id = Some(new_backend_dom_node_id);
        state
            .dom_id_to_handle
            .insert(new_backend_dom_node_id, handle.to_owned());
        true
    }
}

fn parse_cdp_ax_tree_with_children(payload: &Value) -> (Vec<RawAxNode>, Vec<Vec<usize>>) {
    let Some(nodes) = payload.get("nodes").and_then(Value::as_array) else {
        return (Vec::new(), Vec::new());
    };

    let mut parsed = Vec::with_capacity(nodes.len());
    let mut id_to_idx: HashMap<String, usize> = HashMap::with_capacity(nodes.len());

    for (idx, raw) in nodes.iter().enumerate() {
        if let Some(node_id) = raw.get("nodeId").and_then(value_as_node_id) {
            id_to_idx.insert(node_id, idx);
        }
        parsed.push(parse_single_cdp_node(raw));
    }

    let children = build_cdp_children_index(nodes, &id_to_idx);
    hide_collapsed_select_popups(&mut parsed, &children);
    retain_layout_table_rows(&mut parsed, &children);
    hide_unnamed_static_prose_tables(&mut parsed, &children);
    hide_table_action_wrappers(&mut parsed, &children);
    (parsed, children)
}

fn collect_subtree_indices(seeds: Vec<usize>, children: &[Vec<usize>]) -> HashSet<usize> {
    let mut visited = HashSet::with_capacity(seeds.len());
    let mut stack = seeds;
    while let Some(cur) = stack.pop() {
        if !visited.insert(cur) {
            continue;
        }
        if let Some(child_list) = children.get(cur) {
            stack.extend(child_list.iter().copied());
        }
    }
    visited
}

/// Parses a CDP `Accessibility.getFullAXTree` response payload into engine-neutral [`RawAxNode`]s.
///
/// Tolerates missing or unknown fields so Chromium protocol updates do not cause deserialization
/// crashes (ADR-002). Uses tree parent/child links when present to hide invisible closed
/// `MenuListPopup` `<option>` subtrees, single-cell prose and redundant control wrappers.
pub fn parse_cdp_ax_tree(payload: &Value) -> Vec<RawAxNode> {
    parse_cdp_ax_tree_with_children(payload).0
}

/// Parses a CDP `Accessibility.getFullAXTree` payload and filters it to only the subtree
/// rooted at the AXNode(s) matching `root_backend_dom_node_id`.
///
/// Returns `None` if no AXNode in `payload` carries `root_backend_dom_node_id`.
pub fn parse_cdp_ax_tree_scoped(
    payload: &Value,
    root_backend_dom_node_id: i64,
) -> Option<Vec<RawAxNode>> {
    let (parsed, children) = parse_cdp_ax_tree_with_children(payload);
    let roots: Vec<usize> = parsed
        .iter()
        .enumerate()
        .filter_map(|(idx, node)| {
            (node.backend_dom_node_id == Some(root_backend_dom_node_id)).then_some(idx)
        })
        .collect();
    if roots.is_empty() {
        return None;
    }

    let included = collect_subtree_indices(roots, &children);
    Some(
        parsed
            .into_iter()
            .enumerate()
            .filter_map(|(idx, node)| included.contains(&idx).then_some(node))
            .collect(),
    )
}

/// Parses a CDP `Accessibility.getFullAXTree` payload and retains every AXNode whose
/// `backendDOMNodeId` is in `allowed_backend_dom_node_ids`, along with their AX subtrees.
///
/// Used as a fallback when a CSS selector matches a DOM container (such as a `display: contents`
/// wrapper) whose own node was elided from the accessibility tree while its descendants remain.
pub fn parse_cdp_ax_tree_by_dom_ids<S: std::hash::BuildHasher>(
    payload: &Value,
    allowed_backend_dom_node_ids: &HashSet<i64, S>,
) -> Vec<RawAxNode> {
    if allowed_backend_dom_node_ids.is_empty() {
        return Vec::new();
    }
    let (parsed, children) = parse_cdp_ax_tree_with_children(payload);
    let seeds: Vec<usize> = parsed
        .iter()
        .enumerate()
        .filter_map(|(idx, node)| {
            node.backend_dom_node_id
                .is_some_and(|id| allowed_backend_dom_node_ids.contains(&id))
                .then_some(idx)
        })
        .collect();
    if seeds.is_empty() {
        return Vec::new();
    }
    let included = collect_subtree_indices(seeds, &children);
    parsed
        .into_iter()
        .enumerate()
        .filter_map(|(idx, node)| included.contains(&idx).then_some(node))
        .collect()
}

fn parse_single_cdp_node(raw: &Value) -> RawAxNode {
    let ignored = raw.get("ignored").and_then(Value::as_bool).unwrap_or(false);
    let role = extract_ax_value_string(raw.get("role")).unwrap_or_default();
    let name = extract_ax_value_string(raw.get("name")).unwrap_or_default();
    let value = extract_ax_value_string(raw.get("value"));
    let backend_dom_node_id = raw.get("backendDOMNodeId").and_then(Value::as_i64);

    let mut focusable = raw
        .get("focusable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut hidden = raw.get("hidden").and_then(Value::as_bool).unwrap_or(false);
    let mut states = AxStates::default();

    if let Some(props) = raw.get("properties").and_then(Value::as_array) {
        for prop in props {
            let prop_name = prop.get("name").and_then(Value::as_str).unwrap_or_default();
            let Some(value) = prop.get("value").map(|v| v.get("value").unwrap_or(v)) else {
                continue;
            };
            // Chromium serializes AX tristates as strings, unlike plain booleans.
            let prop_bool = match value.as_str() {
                Some("true") => Some(true),
                Some("false") => Some(false),
                _ => value.as_bool(),
            };
            match (prop_name, prop_bool) {
                ("focusable", Some(b)) => focusable = b,
                ("hidden", Some(b)) => hidden = b,
                ("checked", Some(true)) => states.checked = Some(CheckedState::True),
                ("checked", Some(false)) => states.checked = Some(CheckedState::False),
                ("checked", None) if value == "mixed" => states.checked = Some(CheckedState::Mixed),
                ("expanded", Some(b)) => states.expanded = Some(b),
                ("selected", Some(b)) => states.selected = Some(b),
                ("disabled", Some(b)) => states.disabled = Some(b),
                ("readonly", Some(b)) => states.readonly = Some(b),
                _ => {}
            }
        }
    }

    let bounds = raw.get("bounds").and_then(|b| {
        Some(BoundingBox {
            x: b.get("x")?.as_f64()?,
            y: b.get("y")?.as_f64()?,
            width: b.get("width")?.as_f64()?,
            height: b.get("height")?.as_f64()?,
        })
    });

    RawAxNode {
        role,
        name,
        value,
        states,
        table: TableLayout::default(),
        focusable,
        hidden,
        ignored,
        backend_dom_node_id,
        bounds,
    }
}

fn value_as_node_id(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn build_cdp_children_index(
    nodes: &[Value],
    id_to_idx: &HashMap<String, usize>,
) -> Vec<Vec<usize>> {
    let mut children = vec![Vec::new(); nodes.len()];
    for (idx, raw) in nodes.iter().enumerate() {
        if let Some(child_ids) = raw.get("childIds").and_then(Value::as_array) {
            for cid in child_ids {
                if let Some(child_idx) = value_as_node_id(cid)
                    .and_then(|id| id_to_idx.get(&id))
                    .copied()
                    && !children[idx].contains(&child_idx)
                {
                    children[idx].push(child_idx);
                }
            }
        }
        if let Some(parent_idx) = raw
            .get("parentId")
            .and_then(value_as_node_id)
            .and_then(|id| id_to_idx.get(&id))
            .copied()
            && !children[parent_idx].contains(&idx)
        {
            children[parent_idx].push(idx);
        }
    }
    children
}

fn hide_collapsed_select_popups(parsed: &mut [RawAxNode], children: &[Vec<usize>]) {
    for idx in 0..parsed.len() {
        if parsed[idx].states.expanded != Some(false)
            || !matches!(
                normalize_role(&parsed[idx].role).as_str(),
                "combobox" | "select"
            )
        {
            continue;
        }
        for &child_idx in &children[idx] {
            if !parsed[child_idx]
                .role
                .trim()
                .eq_ignore_ascii_case("menulistpopup")
            {
                continue;
            }
            let mut stack = vec![child_idx];
            let mut visited = HashSet::new();
            while let Some(cur) = stack.pop() {
                if !visited.insert(cur) {
                    continue;
                }
                parsed[cur].hidden = true;
                stack.extend(children[cur].iter().copied());
            }
        }
    }
}

/// Chromium labels small headerless HTML tables as LayoutTable. Their cells
/// still carry stable backend IDs. Preserve those IDs for multi-row data
/// instead of dropping to text-only deduplication across unrelated rows.
fn retain_layout_table_rows(nodes: &mut [RawAxNode], children: &[Vec<usize>]) {
    for siblings in children {
        if siblings.len() < 2 {
            continue;
        }
        let row = |node: &RawAxNode| {
            !node.hidden && !node.ignored && node.role.eq_ignore_ascii_case("LayoutTableRow")
        };
        if siblings
            .iter()
            .filter(|&&idx| row(&nodes[idx]))
            .nth(1)
            .is_none()
        {
            continue;
        }
        for &idx in siblings {
            if row(&nodes[idx]) {
                for &cell in &children[idx] {
                    let node = &mut nodes[cell];
                    if node.role.eq_ignore_ascii_case("LayoutTableCell") && !node.focusable {
                        "cell".clone_into(&mut node.role);
                    }
                }
            }
        }
    }
}

fn hide_unnamed_static_prose_tables(parsed: &mut [RawAxNode], children: &[Vec<usize>]) {
    for idx in 0..parsed.len() {
        if parsed[idx].hidden
            || parsed[idx].ignored
            || normalize_role(&parsed[idx].role) != "table"
            || !normalize_inline_text(&parsed[idx].name).is_empty()
            || children[idx].is_empty()
        {
            continue;
        }

        let mut stack: Vec<usize> = children[idx].clone();
        let mut visited = HashSet::from([idx]);
        let mut subtree = Vec::new();
        let mut has_interactive = false;
        let mut rows = 0;
        let mut cells = 0;

        while let Some(cur) = stack.pop() {
            if !visited.insert(cur) {
                continue;
            }
            subtree.push(cur);
            if !parsed[cur].hidden && !parsed[cur].ignored {
                let role = normalize_role(&parsed[cur].role);
                if role == "row" {
                    rows += 1;
                } else if role == "cell" || role == "gridcell" {
                    cells += 1;
                }
                // Data in unnamed tables is still meaningful. Preserve every row
                // and column even if there are no links, controls or captions.
                if rows > 1
                    || cells > 1
                    || is_interactive_role(&role)
                    || (parsed[cur].focusable && !is_document_root_role(&role))
                {
                    has_interactive = true;
                    break;
                }
            }
            stack.extend(children[cur].iter().copied());
        }

        if !has_interactive {
            for cur in subtree {
                let role = normalize_role(&parsed[cur].role);
                if !parsed[cur].focusable
                    && matches!(
                        role.as_str(),
                        "cell" | "columnheader" | "rowheader" | "row" | "rowgroup"
                    )
                {
                    parsed[cur].hidden = true;
                }
            }
        }
    }
}

/// Only prune a cell whose own children account for its complete label. A button
/// on a different row (or in a toolbar) can have exactly the same text as data.
fn hide_table_action_wrappers(parsed: &mut [RawAxNode], children: &[Vec<usize>]) {
    for (idx, child_ids) in children.iter().enumerate() {
        let cell = &parsed[idx];
        if child_ids.is_empty()
            || cell.hidden
            || cell.ignored
            || cell.focusable
            || !is_dedupable_table_role(&normalize_role(&cell.role))
            || cell.value.as_ref().is_some_and(|v| !v.is_empty())
            || !cell.states.is_empty()
        {
            continue;
        }
        let mut names = Vec::new();
        for &child_idx in child_ids {
            let child = &parsed[child_idx];
            if !child.hidden && !child.ignored && is_interactive_role(&normalize_role(&child.role))
            {
                names.push(child.name.as_str());
            }
        }
        if !names.is_empty()
            && normalize_inline_text(&names.join(" ")) == normalize_inline_text(&cell.name)
        {
            parsed[idx].hidden = true;
        }
    }
}

fn extract_ax_value_string(field: Option<&Value>) -> Option<String> {
    let field = field?;
    if let Some(s) = field.as_str() {
        return Some(s.to_owned());
    }
    let inner = field.get("value")?;
    match inner {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn build_diff_response(
    hand_id: &HandId,
    baseline_rev: u64,
    baseline: Option<&StoredSnapshot>,
    new_rev: u64,
    url: &str,
    title: &str,
    next_nodes: &[SnapshotNode],
) -> SnapshotResponse {
    let Some(base) = baseline else {
        let mut lines = Vec::with_capacity(next_nodes.len() + 1);
        lines.push(format!(
            "[hand={} diff=0->{} url=\"{}\"]",
            hand_id.as_str(),
            new_rev,
            escape_quoted(url)
        ));
        for node in next_nodes {
            lines.push(format!("+ {}", format_node_line(node)));
        }
        return SnapshotResponse {
            hand_id: hand_id.clone(),
            rev: new_rev,
            url: url.to_owned(),
            title: title.to_owned(),
            changed: true,
            mode: SnapshotMode::Diff,
            nodes: next_nodes.to_vec(),
            removed_handles: Vec::new(),
            text: lines.join("\n"),
        };
    };

    let base_by_handle: HashMap<&str, &SnapshotNode> = base
        .nodes
        .iter()
        .map(|node| (node.handle.as_str(), node))
        .collect();
    let next_handles: HashSet<&str> = next_nodes.iter().map(|node| node.handle.as_str()).collect();

    let mut diff_nodes = Vec::new();
    let mut diff_lines = Vec::new();
    let mut removed_handles = Vec::new();

    for node in next_nodes {
        match base_by_handle.get(node.handle.as_str()) {
            Some(prev) if *prev == node => {}
            Some(_) => {
                diff_lines.push(format!("~ {}", format_node_line(node)));
                diff_nodes.push(node.clone());
            }
            None => {
                diff_lines.push(format!("+ {}", format_node_line(node)));
                diff_nodes.push(node.clone());
            }
        }
    }

    for prev in &base.nodes {
        if !next_handles.contains(prev.handle.as_str()) {
            removed_handles.push(prev.handle.clone());
            diff_lines.push(format!("- {}", format_removed_node_line(prev)));
        }
    }

    let meta_changed = base.url != url || base.title != title;
    let changed = meta_changed || !diff_lines.is_empty();

    let text = if changed {
        let mut out = format!(
            "[hand={} diff={}->{} url=\"{}\"]",
            hand_id.as_str(),
            baseline_rev,
            new_rev,
            escape_quoted(url)
        );
        for line in &diff_lines {
            out.push('\n');
            out.push_str(line);
        }
        out
    } else {
        String::new()
    };

    SnapshotResponse {
        hand_id: hand_id.clone(),
        rev: new_rev,
        url: url.to_owned(),
        title: title.to_owned(),
        changed,
        mode: SnapshotMode::Diff,
        nodes: diff_nodes,
        removed_handles,
        text,
    }
}

fn render_full_snapshot(
    hand_id: &HandId,
    rev: u64,
    url: &str,
    title: &str,
    nodes: &[SnapshotNode],
    prepared: &[PreparedNode],
) -> String {
    let mut out = if title.is_empty() {
        format!(
            "[hand={} rev={} url=\"{}\"]",
            hand_id.as_str(),
            rev,
            escape_quoted(url)
        )
    } else {
        format!(
            "[hand={} rev={} url=\"{}\" title=\"{}\"]",
            hand_id.as_str(),
            rev,
            escape_quoted(url),
            escape_quoted(title)
        )
    };
    let mut idx = 0;
    while idx < nodes.len() {
        out.push('\n');
        if let Some(count) = render_cell_run(&mut out, &nodes[idx..], &prepared[idx..]) {
            idx += count;
        } else {
            out.push_str(&format_node_line(&nodes[idx]));
            idx += 1;
        }
    }
    out
}

/// Native HTML reports the parent row. A consecutive range preserves every
/// handle and value in order. Interactive cells and all diffs keep one line
/// per node, and the structured nodes are always returned individually.
fn render_cell_run(
    out: &mut String,
    nodes: &[SnapshotNode],
    prepared: &[PreparedNode],
) -> Option<usize> {
    let row = prepared.first()?.table_row?;
    let first = &nodes.first()?.handle;
    let (_, seq) = first.rsplit_once(":e")?;
    let seq = seq.parse::<usize>().ok()?;
    let count = nodes
        .iter()
        .zip(prepared)
        .enumerate()
        .take_while(|(i, (node, item))| {
            item.table_row == Some(row)
                && item.role == "cell"
                && !item.focusable
                && item.value.is_none()
                && item.states.is_empty()
                && node
                    .handle
                    .rsplit_once(":e")
                    .and_then(|(_, n)| n.parse::<usize>().ok())
                    == seq.checked_add(*i)
        })
        .count();
    if count < 4 {
        return None;
    }
    let _ = write!(out, "{first}..e{} cell", seq + count - 1);
    for cell in &nodes[..count] {
        let _ = write!(out, " \"{}\"", escape_quoted(&cell.name));
    }
    Some(count)
}

fn format_node_line(node: &SnapshotNode) -> String {
    let mut line = format!(
        "{} {} \"{}\"",
        node.handle,
        node.role,
        escape_quoted(&node.name)
    );
    if let Some(val) = &node.value
        && !val.is_empty()
    {
        let _ = write!(line, " value=\"{}\"", escape_quoted(val));
    }
    append_states(node.states, &mut line);
    line
}

fn format_removed_node_line(node: &SnapshotNode) -> String {
    if !node.focusable && is_dedupable_table_role(&node.role) {
        format!("{} {}", node.handle, node.role)
    } else {
        format_node_line(node)
    }
}

fn escape_quoted(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            c => escaped.push(c),
        }
    }
    escaped
}

pub(crate) fn canonical_ax_role(role: &str) -> String {
    normalize_role(role)
}

pub(crate) fn canonical_ax_text(input: &str) -> String {
    normalize_inline_text(input)
}

fn normalize_role(role: &str) -> String {
    match role.trim().to_ascii_lowercase().as_str() {
        "genericcontainer" => "generic".to_owned(),
        "layouttable" | "layouttablerow" | "layouttablecell" | "listmarker" | "linebreak" => {
            "presentation".to_owned()
        }
        "labeltext" => "label".to_owned(),
        other => other.to_owned(),
    }
}

fn normalize_inline_text(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Merges parsed child-frame AXTree nodes into `main_nodes` when `include_iframes` is enabled.
///
/// Deduplicates any `backend_dom_node_id`s already present in `main_nodes` or earlier child
/// frames, skips child frames that produce no compactable nodes under `include_text`, and
/// inserts a lightweight `iframe` landmark node before each non-empty child frame while
/// preserving every child element's real `backend_dom_node_id`.
pub fn merge_iframe_ax_nodes(
    main_nodes: Vec<RawAxNode>,
    child_frames: Vec<(String, Vec<RawAxNode>)>,
    include_text: bool,
) -> Vec<RawAxNode> {
    let mut merged: Vec<RawAxNode> = main_nodes
        .into_iter()
        .filter(|node| normalize_role(&node.role) != "iframe")
        .collect();

    let mut seen_backend_ids: HashSet<i64> = merged
        .iter()
        .filter(|node| !node.hidden && !node.ignored)
        .filter_map(|node| node.backend_dom_node_id)
        .collect();

    for (raw_label, child_nodes) in child_frames {
        let mut frame_seen = HashSet::new();
        let mut deduped = Vec::with_capacity(child_nodes.len());
        for node in child_nodes {
            if normalize_role(&node.role) == "iframe" {
                continue;
            }
            if !node.hidden
                && !node.ignored
                && let Some(dom_id) = node.backend_dom_node_id
                && (seen_backend_ids.contains(&dom_id) || !frame_seen.insert(dom_id))
            {
                continue;
            }
            deduped.push(node);
        }

        if compact_raw_nodes(
            &deduped,
            CompactOptions {
                include_text,
                include_iframes: false,
            },
        )
        .is_empty()
        {
            continue;
        }

        for node in &deduped {
            if !node.hidden
                && !node.ignored
                && let Some(dom_id) = node.backend_dom_node_id
            {
                seen_backend_ids.insert(dom_id);
            }
        }

        let clean_label = normalize_inline_text(&raw_label);
        let landmark_name = if clean_label.is_empty() {
            "iframe".to_owned()
        } else {
            clean_label
        };
        merged.push(RawAxNode {
            role: "iframe".to_owned(),
            name: landmark_name,
            ..RawAxNode::default()
        });
        merged.extend(deduped);
    }

    merged
}

#[derive(Debug, Clone, Copy)]
struct CompactOptions {
    include_text: bool,
    include_iframes: bool,
}

pub(crate) fn has_compactable_nodes(raw_nodes: &[RawAxNode], include_text: bool) -> bool {
    !compact_raw_nodes(
        raw_nodes,
        CompactOptions {
            include_text,
            include_iframes: false,
        },
    )
    .is_empty()
}

fn compact_raw_nodes(raw_nodes: &[RawAxNode], opts: CompactOptions) -> Vec<PreparedNode> {
    let mut candidates = Vec::with_capacity(raw_nodes.len());
    let mut primary_node_names = HashSet::new();

    for raw in raw_nodes {
        if raw.ignored || (raw.hidden && !(raw.table.prose && opts.include_text)) {
            continue;
        }
        let role = normalize_role(&raw.role);
        if role.is_empty() {
            continue;
        }

        let name = normalize_inline_text(&raw.name);
        let value = raw.value.as_deref().map(normalize_inline_text);
        let interactive = is_interactive_role(&role);
        let has_content = !name.is_empty() || value.as_deref().is_some_and(|v| !v.is_empty());

        if !should_keep_raw_node(&role, has_content, raw.focusable, opts) {
            continue;
        }

        if !name.is_empty()
            && (interactive || raw.focusable || is_semantic_role(&role) || role == "paragraph")
        {
            primary_node_names.insert(name.to_lowercase());
        }

        candidates.push(PreparedNode {
            table_row: raw.table.row,
            role,
            name,
            value,
            states: raw.states,
            focusable: raw.focusable,
            backend_dom_node_id: raw.backend_dom_node_id,
            bounds: raw.bounds,
        });
    }

    filter_compact_candidates(candidates, &primary_node_names)
}

fn should_keep_raw_node(
    role: &str,
    has_content: bool,
    focusable: bool,
    opts: CompactOptions,
) -> bool {
    if is_interactive_role(role) {
        true
    } else if is_semantic_role(role) {
        has_content || focusable
    } else if (opts.include_iframes && role == "iframe")
        || (opts.include_text && is_text_content_role(role))
    {
        has_content
    } else {
        focusable && !is_document_root_role(role)
    }
}

fn filter_compact_candidates(
    candidates: Vec<PreparedNode>,
    primary_node_names: &HashSet<String>,
) -> Vec<PreparedNode> {
    let mut kept = Vec::with_capacity(candidates.len());
    let mut seen_table_cells = HashSet::new();
    let mut seen_text_nodes = HashSet::new();

    for mut node in candidates {
        if !node.focusable {
            if is_text_content_role(&node.role) {
                let lower_name = node.name.to_lowercase();
                if node.role == "statictext" && primary_node_names.contains(&lower_name) {
                    continue;
                }
                if !seen_text_nodes.insert((node.role.clone(), lower_name)) {
                    continue;
                }
            }
            // Backend IDs name actual cells, including frame routing. Text, even
            // before truncation, is never a safe identity for a table cell.
            if is_dedupable_table_role(&node.role)
                && let Some(id) = node.backend_dom_node_id
                && !seen_table_cells.insert(id)
            {
                continue;
            }
            if matches!(node.role.as_str(), "cell" | "gridcell") {
                node.name = truncate_at_word_boundary(&node.name, MAX_CELL_TEXT_CHARS);
            }
        }
        kept.push(node);
    }
    kept
}

fn is_dedupable_table_role(role: &str) -> bool {
    matches!(role, "cell" | "gridcell" | "rowheader" | "columnheader")
}

fn truncate_at_word_boundary(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let budget = max_chars.saturating_sub(3);
    let cut_byte = text
        .char_indices()
        .nth(budget)
        .map_or(text.len(), |(idx, _)| idx);
    let prefix = &text[..cut_byte];

    let trimmed = match prefix.rfind(char::is_whitespace) {
        Some(ws_idx) if prefix[..ws_idx].chars().count() >= budget / 2 => &prefix[..ws_idx],
        _ => prefix,
    };
    let clean =
        trimmed.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':'));
    if clean.is_empty() {
        format!("{prefix}...")
    } else {
        format!("{clean}...")
    }
}

fn is_interactive_role(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "link"
            | "textbox"
            | "searchbox"
            | "combobox"
            | "listbox"
            | "option"
            | "checkbox"
            | "radio"
            | "switch"
            | "slider"
            | "spinbutton"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "tab"
            | "treeitem"
            | "textarea"
            | "select"
            | "input"
            | "upload"
    )
}

fn is_semantic_role(role: &str) -> bool {
    matches!(
        role,
        "heading"
            | "status"
            | "alert"
            | "alertdialog"
            | "dialog"
            | "progressbar"
            | "img"
            | "image"
            | "table"
            | "gridcell"
            | "cell"
            | "columnheader"
            | "rowheader"
    )
}

fn is_text_content_role(role: &str) -> bool {
    matches!(
        role,
        "paragraph"
            | "statictext"
            | "blockquote"
            | "listitem"
            | "caption"
            | "definition"
            | "term"
            | "note"
    )
}

fn is_document_root_role(role: &str) -> bool {
    matches!(
        role,
        "none" | "presentation" | "rootwebarea" | "webarea" | "document"
    )
}

fn parse_hand_id_from_handle(handle: &str) -> Option<HandId> {
    let rest = handle.strip_prefix('@')?;
    let (hand, elem_seq) = rest.rsplit_once(":e")?;
    if hand.is_empty() || elem_seq.is_empty() || !elem_seq.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(HandId::new(hand))
}

fn stale_ref_error(handle: &str, current_rev: Option<u64>, detail: &str) -> SahasraError {
    match current_rev {
        Some(rev) => SahasraError::ProtocolError(format!(
            "{STALE_ELEMENT_REF_CODE}: handle `{handle}` is invalid at snapshot_rev={rev} ({detail})"
        )),
        None => SahasraError::ProtocolError(format!(
            "{STALE_ELEMENT_REF_CODE}: handle `{handle}` is invalid ({detail})"
        )),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn sample_checkout_nodes() -> Vec<RawAxNode> {
        vec![
            RawAxNode {
                role: "RootWebArea".to_owned(),
                name: "Checkout".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(1),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "generic".to_owned(),
                name: "layout wrapper".to_owned(),
                backend_dom_node_id: Some(2),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Hidden CTA".to_owned(),
                hidden: true,
                backend_dom_node_id: Some(3),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Ignored CTA".to_owned(),
                ignored: true,
                backend_dom_node_id: Some(4),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "heading".to_owned(),
                name: "Order Summary".to_owned(),
                backend_dom_node_id: Some(10),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "textbox".to_owned(),
                name: "Promo code".to_owned(),
                value: Some(String::new()),
                focusable: true,
                backend_dom_node_id: Some(11),
                bounds: Some(BoundingBox {
                    x: 100.0,
                    y: 200.0,
                    width: 240.0,
                    height: 36.0,
                }),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Apply".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(12),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "StaticText".to_owned(),
                name: "Apply".to_owned(),
                backend_dom_node_id: Some(13),
                ..RawAxNode::default()
            },
        ]
    }

    #[test]
    fn replacement_runtime_continues_counters_without_reusing_bindings() {
        let mut original = SnapshotEngine::new();
        let mut replacement = SnapshotEngine::new();
        let hand = HandId::new("h3");
        let capture = |engine: &mut SnapshotEngine| {
            engine.capture(
                &hand,
                "https://shop.example.com/checkout",
                "Checkout",
                &sample_checkout_nodes(),
                &SnapshotRequest::default(),
            )
        };
        let before = capture(&mut original);
        let sequence = original.sequence(&hand);
        replacement.continue_sequence(&hand, sequence);
        assert!(
            replacement
                .resolve_handle_for_hand(&hand, &before.nodes[0].handle, None)
                .is_err()
        );
        let after = capture(&mut replacement);
        assert_eq!(after.rev, before.rev + 1);
        assert_eq!(after.nodes[0].handle, "@h3:e4");
        assert!(
            replacement
                .resolve_handle_for_hand(&hand, &before.nodes[0].handle, None)
                .is_err()
        );
        assert_eq!(capture(&mut replacement).rev, after.rev);
    }

    #[test]
    fn prunes_layout_hidden_ignored_and_renders_spec_compact_text() {
        let mut engine = SnapshotEngine::new();
        let hand = HandId::new("h3");
        let resp = engine.capture(
            &hand,
            "https://shop.example.com/checkout",
            "Checkout",
            &sample_checkout_nodes(),
            &SnapshotRequest::default(),
        );

        assert_eq!(resp.hand_id, hand);
        assert_eq!(resp.rev, 1);
        assert!(resp.changed);
        assert_eq!(resp.mode, SnapshotMode::Full);
        assert_eq!(resp.nodes.len(), 3);
        assert_eq!(resp.nodes[0].handle, "@h3:e1");
        assert_eq!(resp.nodes[1].handle, "@h3:e2");
        assert_eq!(resp.nodes[2].handle, "@h3:e3");

        let expected = concat!(
            "[hand=h3 rev=1 url=\"https://shop.example.com/checkout\" title=\"Checkout\"]\n",
            "@h3:e1 heading \"Order Summary\"\n",
            "@h3:e2 textbox \"Promo code\"\n",
            "@h3:e3 button \"Apply\""
        );
        assert_eq!(resp.text, expected);
        assert_eq!(resp.nodes[1].value.as_deref(), Some(""));
    }

    #[test]
    fn delta_diff_emits_modified_added_removed_and_unchanged_false() {
        let mut engine = SnapshotEngine::new();
        let hand = HandId::new("h3");
        let base_nodes = sample_checkout_nodes();

        let rev1 = engine.capture(
            &hand,
            "https://shop.example.com/checkout",
            "Checkout",
            &base_nodes,
            &SnapshotRequest::default(),
        );
        assert_eq!(rev1.rev, 1);

        // Identical capture in Diff mode yields changed = false and empty text.
        let unchanged = engine.capture(
            &hand,
            "https://shop.example.com/checkout",
            "Checkout",
            &base_nodes,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(1),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        );
        assert!(!unchanged.changed);
        assert_eq!(unchanged.rev, 1);
        assert!(unchanged.nodes.is_empty());
        assert!(unchanged.removed_handles.is_empty());
        assert!(unchanged.text.is_empty());

        // Mutate Promo code value, remove Apply button, add Discount status.
        let mut updated = base_nodes;
        updated[5].value = Some("SAVE10".to_owned());
        updated.remove(6); // remove Apply button (backend_dom_node_id = 12)
        updated.push(RawAxNode {
            role: "status".to_owned(),
            name: "Discount -$10.00 applied".to_owned(),
            backend_dom_node_id: Some(18),
            ..RawAxNode::default()
        });

        let diff = engine.capture(
            &hand,
            "https://shop.example.com/checkout",
            "Checkout",
            &updated,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(1),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        );
        assert!(diff.changed);
        assert_eq!(diff.rev, 2);
        assert_eq!(diff.mode, SnapshotMode::Diff);
        assert_eq!(diff.nodes.len(), 2);
        assert_eq!(diff.removed_handles, vec!["@h3:e3"]);

        let expected = concat!(
            "[hand=h3 diff=1->2 url=\"https://shop.example.com/checkout\"]\n",
            "~ @h3:e2 textbox \"Promo code\" value=\"SAVE10\"\n",
            "+ @h3:e4 status \"Discount -$10.00 applied\"\n",
            "- @h3:e3 button \"Apply\""
        );
        assert_eq!(diff.text, expected);
    }

    #[test]
    fn max_nodes_truncates_deterministically() {
        let mut engine = SnapshotEngine::new();
        let hand = HandId::new("h1");
        let resp = engine.capture(
            &hand,
            "https://example.com",
            "Example",
            &sample_checkout_nodes(),
            &SnapshotRequest {
                mode: SnapshotMode::Full,
                since_rev: None,
                max_nodes: Some(2),
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        );
        assert_eq!(resp.nodes.len(), 2);
        assert_eq!(resp.nodes[0].role, "heading");
        assert_eq!(resp.nodes[1].role, "textbox");
    }

    #[test]
    fn resolve_handle_enforces_stale_ref_and_expected_rev() {
        let mut engine = SnapshotEngine::new();
        let hand = HandId::new("h3");
        let nodes = sample_checkout_nodes();
        let rev1 = engine.capture(
            &hand,
            "https://shop.example.com/checkout",
            "Checkout",
            &nodes,
            &SnapshotRequest::default(),
        );
        assert_eq!(rev1.rev, 1);

        let resolved = engine.resolve_handle("@h3:e2", Some(1)).unwrap();
        assert_eq!(resolved.backend_dom_node_id, Some(11));
        assert_eq!(resolved.bounds.unwrap().center(), (220.0, 218.0));

        // Wrong expected_rev fails with STALE_ELEMENT_REF.
        let err = engine.resolve_handle("@h3:e2", Some(99)).unwrap_err();
        assert!(matches!(err, SahasraError::ProtocolError(_)));
        assert!(err.to_string().contains(STALE_ELEMENT_REF_CODE));

        // Missing handle fails with STALE_ELEMENT_REF.
        let missing = engine.resolve_handle("@h3:e999", None).unwrap_err();
        assert!(missing.to_string().contains(STALE_ELEMENT_REF_CODE));

        // Malformed handle fails with STALE_ELEMENT_REF.
        let malformed = engine.resolve_handle("not-a-handle", None).unwrap_err();
        assert!(malformed.to_string().contains(STALE_ELEMENT_REF_CODE));

        // Cross-hand mismatch fails with STALE_ELEMENT_REF.
        let wrong_hand = engine
            .resolve_handle_for_hand(&HandId::new("h9"), "@h3:e2", None)
            .unwrap_err();
        assert!(wrong_hand.to_string().contains(STALE_ELEMENT_REF_CODE));

        // After invalidation (navigation), previous handles are rejected and new handles
        // never alias old sequence numbers.
        engine.invalidate_hand(&hand);
        let invalidated = engine.resolve_handle("@h3:e2", None).unwrap_err();
        assert!(invalidated.to_string().contains(STALE_ELEMENT_REF_CODE));

        let rev2 = engine.capture(
            &hand,
            "https://shop.example.com/done",
            "Done",
            &nodes,
            &SnapshotRequest::default(),
        );
        assert_eq!(rev2.rev, 2);
        assert_eq!(rev2.nodes[0].handle, "@h3:e4");
        assert!(engine.resolve_handle("@h3:e2", None).is_err());
        assert!(engine.resolve_handle("@h3:e4", Some(2)).is_ok());
    }

    #[test]
    fn parse_cdp_ax_tree_extracts_nested_values_and_properties() {
        let payload = serde_json::json!({
            "nodes": [
                {
                    "nodeId": "10",
                    "ignored": false,
                    "role": { "type": "role", "value": "textbox" },
                    "name": { "type": "computedString", "value": "Search" },
                    "value": { "type": "string", "value": "rust" },
                    "backendDOMNodeId": 77,
                    "properties": [
                        { "name": "focusable", "value": { "type": "boolean", "value": true } },
                        { "name": "hidden", "value": { "type": "boolean", "value": false } }
                    ]
                },
                {
                    "nodeId": "11",
                    "ignored": true,
                    "role": { "type": "role", "value": "generic" }
                }
            ]
        });

        let parsed = parse_cdp_ax_tree(&payload);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].role, "textbox");
        assert_eq!(parsed[0].name, "Search");
        assert_eq!(parsed[0].value.as_deref(), Some("rust"));
        assert!(parsed[0].focusable);
        assert!(!parsed[0].hidden);
        assert_eq!(parsed[0].backend_dom_node_id, Some(77));
        assert!(parsed[1].ignored);
    }

    fn fallback_nodes_fixture() -> Vec<RawAxNode> {
        vec![
            RawAxNode {
                role: "heading".to_owned(),
                name: "Welcome \"User\"\nLine 2".to_owned(),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "textbox".to_owned(),
                name: "Query".to_owned(),
                value: Some("a\\b".to_owned()),
                focusable: true,
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Delete".to_owned(),
                focusable: true,
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "button".to_owned(),
                name: "Delete".to_owned(),
                focusable: true,
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "generic".to_owned(),
                name: "Focusable Widget".to_owned(),
                focusable: true,
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "heading".to_owned(),
                name: "   ".to_owned(),
                ..RawAxNode::default()
            },
        ]
    }

    #[test]
    fn multi_hand_isolation_escaping_and_zero_max_nodes() {
        let mut engine = SnapshotEngine::new();
        let h1 = HandId::new("h1");
        let h2 = HandId::new("h2");
        let v1_nodes = fallback_nodes_fixture();

        let r1 = engine.capture(
            &h1,
            "https://example.com/a",
            "Page A",
            &v1_nodes,
            &SnapshotRequest::default(),
        );
        assert_eq!(r1.rev, 1);
        assert_eq!(r1.nodes.len(), 5);
        assert_eq!(r1.nodes[0].name, "Welcome \"User\" Line 2");
        assert!(r1.text.contains("Welcome \\\"User\\\" Line 2"));
        assert!(r1.text.contains("value=\"a\\\\b\""));
        assert_eq!(r1.nodes[2].handle, "@h1:e3");
        assert_eq!(r1.nodes[3].handle, "@h1:e4");

        let h2_snap = engine.capture(
            &h2,
            "https://example.com/b",
            "Page B",
            &v1_nodes[..1],
            &SnapshotRequest::default(),
        );
        assert_eq!(h2_snap.rev, 1);
        assert_eq!(h2_snap.nodes[0].handle, "@h2:e1");
        assert_eq!(engine.current_rev(&h2), 1);

        let zero = engine.capture(
            &h2,
            "https://example.com/b",
            "Page B",
            &v1_nodes,
            &SnapshotRequest {
                mode: SnapshotMode::Full,
                since_rev: None,
                max_nodes: Some(0),
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        );
        assert!(zero.nodes.is_empty());
    }

    #[test]
    fn fallback_handle_matching_and_historical_since_rev_diff() {
        let mut engine = SnapshotEngine::new();
        let h1 = HandId::new("h1");
        let v1_nodes = fallback_nodes_fixture();

        let r1 = engine.capture(
            &h1,
            "https://example.com/a",
            "Page A",
            &v1_nodes,
            &SnapshotRequest::default(),
        );
        assert_eq!(r1.rev, 1);

        let mut v2_nodes = v1_nodes;
        v2_nodes[1].value = Some("rust".to_owned());
        let r2 = engine.capture(
            &h1,
            "https://example.com/a",
            "Page A",
            &v2_nodes,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(1),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        );
        assert!(r2.changed);
        assert_eq!(r2.rev, 2);
        assert!(
            r2.text
                .contains("~ @h1:e2 textbox \"Query\" value=\"rust\"")
        );

        let mut v3_nodes = v2_nodes;
        v3_nodes.push(RawAxNode {
            role: "status".to_owned(),
            name: "Saved".to_owned(),
            ..RawAxNode::default()
        });
        let r3 = engine.capture(
            &h1,
            "https://example.com/a",
            "Page A",
            &v3_nodes,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(1),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        );
        assert!(r3.changed);
        assert_eq!(r3.rev, 3);
        assert!(
            r3.text
                .contains("[hand=h1 diff=1->3 url=\"https://example.com/a\"]")
        );
        assert!(
            r3.text
                .contains("~ @h1:e2 textbox \"Query\" value=\"rust\"")
        );
        assert!(r3.text.contains("+ @h1:e6 status \"Saved\""));
    }

    #[test]
    fn drops_non_focusable_row_label_and_canonicalizes_chromium_noise_roles() {
        let mut engine = SnapshotEngine::new();
        let hand = HandId::new("h4");
        let nodes = vec![
            RawAxNode {
                role: "row".to_owned(),
                name: "hand-01 eco running Observe Takeover hand-01".to_owned(),
                backend_dom_node_id: Some(1),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "label".to_owned(),
                name: "Promo code".to_owned(),
                backend_dom_node_id: Some(2),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "LabelText".to_owned(),
                name: "Account email".to_owned(),
                backend_dom_node_id: Some(3),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "LayoutTable".to_owned(),
                name: "layout".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(4),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "LayoutTableRow".to_owned(),
                name: "layout row".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(5),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "LayoutTableCell".to_owned(),
                name: "layout cell".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(6),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "ListMarker".to_owned(),
                name: "•".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(7),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "LineBreak".to_owned(),
                name: "\n".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(8),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "GenericContainer".to_owned(),
                name: "Custom Focusable Panel".to_owned(),
                focusable: true,
                backend_dom_node_id: Some(9),
                ..RawAxNode::default()
            },
            RawAxNode {
                role: "textbox".to_owned(),
                name: "Promo code".to_owned(),
                value: Some(String::new()),
                focusable: true,
                backend_dom_node_id: Some(10),
                ..RawAxNode::default()
            },
        ];

        let snap = engine.capture(
            &hand,
            "https://example.com/form",
            "",
            &nodes,
            &SnapshotRequest::default(),
        );
        assert_eq!(snap.nodes.len(), 2);
        assert_eq!(snap.nodes[0].role, "generic");
        assert_eq!(snap.nodes[0].name, "Custom Focusable Panel");
        assert_eq!(snap.nodes[1].role, "textbox");
        assert_eq!(snap.nodes[1].name, "Promo code");
        assert!(!snap.text.contains("title=\"\""));
        assert!(!snap.text.contains("value=\"\""));
        assert!(
            snap.text
                .starts_with("[hand=h4 rev=1 url=\"https://example.com/form\"]\n")
        );
    }

    fn raw_node(role: &str, name: &str, focusable: bool, dom_id: i64) -> RawAxNode {
        RawAxNode {
            role: role.to_owned(),
            name: name.to_owned(),
            focusable,
            backend_dom_node_id: Some(dom_id),
            ..RawAxNode::default()
        }
    }

    fn table_compaction_fixture() -> Vec<RawAxNode> {
        let long_prose = "Complex technical documentation table prose explaining multi-engine routing, fallback policies, and zero-restart takeover constraints in detail";
        parse_cdp_ax_tree(&serde_json::json!({ "nodes": [
            cdp_node(1, "link", "Deployments", &[], &[]),
            cdp_node(2, "heading", "Deployments", &[], &[]),
            cdp_node(3, "columnheader", "Sort by Hand", &["4"], &[]),
            cdp_node(4, "button", "Sort by Hand", &[], &[]),
            cdp_node(5, "cell", "hand-01", &[], &[]),
            cdp_node(6, "cell", "Healthy", &[], &[]),
            cdp_node(7, "cell", "Healthy", &[], &[]),
            cdp_node(8, "cell", "Observe hand-01 Takeover hand-01", &["11","12"], &[]),
            cdp_node(9, "cell", "Healthy", &[], &[]),
            cdp_node(10, "cell", long_prose, &[], &[]),
            cdp_node(11, "button", "Observe hand-01", &[], &[]),
            cdp_node(12, "button", "Takeover hand-01", &[], &[]),
            cdp_node(13, "button", "Delete", &[], &[]),
            cdp_node(14, "button", "Delete", &[], &[]),
        ] }))
    }

    #[test]
    fn keeps_distinct_data_cells_and_drops_only_their_own_action_wrappers() {
        let mut engine = SnapshotEngine::new();
        let hand = HandId::new("h5");
        let snap = engine.capture(
            &hand,
            "https://app.example.com/spa",
            "Fleet",
            &table_compaction_fixture(),
            &SnapshotRequest::default(),
        );

        // Link + heading "Deployments" are BOTH kept (never drop headings matching links).
        assert!(
            snap.nodes
                .iter()
                .any(|n| n.role == "link" && n.name == "Deployments")
        );
        assert!(
            snap.nodes
                .iter()
                .any(|n| n.role == "heading" && n.name == "Deployments")
        );
        // Duplicate sort columnheader is dropped while the button is kept.
        assert!(
            !snap
                .nodes
                .iter()
                .any(|n| n.role == "columnheader" && n.name == "Sort by Hand")
        );
        assert!(
            snap.nodes
                .iter()
                .any(|n| n.role == "button" && n.name == "Sort by Hand")
        );
        // Repeated values on distinct cells retain distinct handles.
        assert_eq!(
            snap.nodes
                .iter()
                .filter(|n| n.role == "cell" && n.name == "Healthy")
                .count(),
            3
        );
        assert!(
            snap.nodes
                .iter()
                .any(|n| n.role == "cell" && n.name == "hand-01")
        );
        assert!(
            !snap
                .nodes
                .iter()
                .any(|n| n.role == "cell" && n.name.contains("Observe"))
        );
        // Long cell prose is cleanly truncated at word boundary <= MAX_CELL_TEXT_CHARS.
        let truncated_cell = snap
            .nodes
            .iter()
            .find(|n| n.role == "cell" && n.name.starts_with("Complex technical"))
            .unwrap();
        assert!(truncated_cell.name.ends_with("..."));
        assert!(truncated_cell.name.chars().count() <= MAX_CELL_TEXT_CHARS);
        // Duplicate interactive buttons ("Delete", "Delete") are BOTH retained!
        assert_eq!(
            snap.nodes
                .iter()
                .filter(|n| n.role == "button" && n.name == "Delete")
                .count(),
            2
        );
    }

    #[test]
    fn empty_value_and_title_omission_preserves_delta_diff_transitions() {
        let mut engine = SnapshotEngine::new();
        let hand = HandId::new("h6");
        let mut nodes = vec![RawAxNode {
            role: "textbox".to_owned(),
            name: "Promo code".to_owned(),
            value: Some(String::new()),
            focusable: true,
            backend_dom_node_id: Some(11),
            ..RawAxNode::default()
        }];

        let rev1 = engine.capture(
            &hand,
            "https://shop.example.com/checkout",
            "",
            &nodes,
            &SnapshotRequest::default(),
        );
        assert_eq!(
            rev1.text,
            "[hand=h6 rev=1 url=\"https://shop.example.com/checkout\"]\n@h6:e1 textbox \"Promo code\""
        );
        assert_eq!(rev1.nodes[0].value.as_deref(), Some(""));

        // Mutate "" -> "SAVE10" must be detected and emitted in Diff mode.
        nodes[0].value = Some("SAVE10".to_owned());
        let rev2 = engine.capture(
            &hand,
            "https://shop.example.com/checkout",
            "",
            &nodes,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(1),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        );
        assert!(rev2.changed);
        assert_eq!(rev2.rev, 2);
        assert!(
            rev2.text
                .contains("~ @h6:e1 textbox \"Promo code\" value=\"SAVE10\"")
        );

        // Clearing "SAVE10" -> "" must also emit a modified diff line without empty value="".
        nodes[0].value = Some(String::new());
        let rev3 = engine.capture(
            &hand,
            "https://shop.example.com/checkout",
            "",
            &nodes,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(2),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        );
        assert!(rev3.changed);
        assert_eq!(rev3.rev, 3);
        assert!(rev3.text.contains("~ @h6:e1 textbox \"Promo code\""));
        assert!(!rev3.text.contains("value=\"\""));
    }

    fn cdp_node(id: i64, role: &str, name: &str, child_ids: &[&str], props: &[Value]) -> Value {
        serde_json::json!({
            "nodeId": id.to_string(),
            "ignored": false,
            "role": { "type": "role", "value": role },
            "name": { "type": "computedString", "value": name },
            "properties": props,
            "childIds": child_ids,
            "backendDOMNodeId": id
        })
    }

    fn bool_prop(name: &str, value: bool) -> Value {
        serde_json::json!({ "name": name, "value": { "type": "boolean", "value": value } })
    }

    #[test]
    fn state_only_changes_survive_full_diff_partial_and_missing_properties() {
        let snapshot = |checked: Option<&str>, disabled: bool| {
            let mut props = vec![
                bool_prop("expanded", false),
                bool_prop("selected", true),
                bool_prop("disabled", disabled),
                bool_prop("readonly", true),
            ];
            if let Some(value) = checked {
                props.push(serde_json::json!({"name": "checked", "value": {"type":"tristate", "value": value}}));
            }
            let mut node = cdp_node(31, "switch", "Notify", &[], &props);
            node["value"] = serde_json::json!({"type":"string", "value":"original"});
            parse_cdp_ax_tree(&serde_json::json!({"nodes":[node]}))
        };
        let mut engine = SnapshotEngine::new();
        let hand = HandId::new("h1");
        let capture = |engine: &mut SnapshotEngine, checked, disabled, req: &SnapshotRequest| {
            engine.capture(
                &hand,
                "https://example.org",
                "",
                &snapshot(checked, disabled),
                req,
            )
        };
        let first = capture(
            &mut engine,
            Some("false"),
            false,
            &SnapshotRequest::default(),
        );
        assert!(first.text.contains(
            "[checked=false] [expanded=false] [selected=true] [disabled=false] [readonly=true]"
        ));
        assert_eq!(first.nodes[0].name, "Notify");
        assert_eq!(first.nodes[0].value.as_deref(), Some("original"));
        let scoped = SnapshotRequest {
            selector: Some("#switch".into()),
            ..SnapshotRequest::default()
        };
        let partial = capture(&mut engine, Some("true"), true, &scoped);
        assert_eq!(partial.rev, first.rev);
        let diff = SnapshotRequest {
            mode: SnapshotMode::Diff,
            ..SnapshotRequest::default()
        };
        let changed = capture(&mut engine, Some("true"), true, &diff);
        assert_eq!(changed.rev, first.rev + 1);
        let before = &first.nodes[0];
        let after = &changed.nodes[0];
        assert_eq!(before.handle, after.handle);
        assert_eq!(before.states.checked, Some(CheckedState::False));
        assert_eq!(after.states.checked, Some(CheckedState::True));
        let wire = serde_json::to_value(after).unwrap();
        assert_eq!(wire["states"]["checked"], true);
        assert_eq!(wire["states"]["expanded"], false);
        assert_eq!(
            serde_json::from_value::<SnapshotNode>(wire).unwrap(),
            *after
        );
        assert!(
            changed
                .text
                .contains("~ @h1:e1 switch \"Notify\" value=\"original\" [checked=true]")
        );
        assert!(changed.text.contains("[disabled=true]"));
        assert!(!capture(&mut engine, Some("true"), true, &diff).changed);
        let mixed = capture(&mut engine, Some("mixed"), true, &diff);
        assert!(mixed.text.contains("[checked=mixed]"));
        assert_eq!(
            serde_json::to_value(&mixed.nodes[0]).unwrap()["states"]["checked"],
            "mixed"
        );
        let omitted = capture(&mut engine, None, true, &diff);
        assert!(omitted.changed && !omitted.text.contains("checked="));
        assert!(!capture(&mut engine, Some("unknown"), true, &diff).changed);
        let original = SnapshotRequest {
            since_rev: Some(first.rev),
            ..diff
        };
        assert!(!capture(&mut engine, Some("false"), false, &original).changed);
    }

    #[test]
    fn multiple_rows_of_the_same_value_keep_their_handles_and_only_changed_cells_diff() {
        let mut engine = SnapshotEngine::new();
        let hand = HandId::new("h1");
        let rows = |second: &str| {
            parse_cdp_ax_tree(&serde_json::json!({"nodes":[
                cdp_node(1,"table","",&["2","3"],&[]),
                cdp_node(2,"row","",&["4","5"],&[]),
                cdp_node(3,"row","",&["6","7"],&[]),
                cdp_node(4,"cell","RowAlpha",&[],&[]),
                cdp_node(5,"cell","Pending",&["8"],&[]),
                cdp_node(6,"cell","RowBeta",&[],&[]),
                cdp_node(7,"cell",second,&["9"],&[]),
                cdp_node(8,"StaticText","Pending",&[],&[]),
                cdp_node(9,"StaticText",second,&[],&[]),
                cdp_node(10,"button","Pending",&[],&[])
            ]}))
        };
        let full = SnapshotRequest {
            include_text: true,
            ..SnapshotRequest::default()
        };
        let first = engine.capture(&hand, "", "", &rows("Pending"), &full);
        assert_eq!(first.text.matches("cell \"Pending\"").count(), 2);
        assert!(!first.text.contains("statictext"));
        let diff = SnapshotRequest {
            mode: SnapshotMode::Diff,
            ..full
        };
        let changed = engine.capture(&hand, "", "", &rows("Done"), &diff);
        assert_eq!(changed.nodes.len(), 1);
        assert!(changed.text.contains("~ @h1:e4 cell \"Done\""));
        assert!(changed.removed_handles.is_empty());

        let mut inserted = rows("Done");
        let added = raw_node("cell", "Pending", false, 20);
        inserted.insert(0, added.clone());
        inserted.push(added);
        let next = engine.capture(&hand, "", "", &inserted, &diff);
        assert_eq!(next.nodes.len(), 1);
        assert_eq!(next.nodes[0].handle, "@h1:e6");
        assert_eq!(
            engine
                .resolve_handle("@h1:e2", None)
                .unwrap()
                .backend_dom_node_id,
            Some(5)
        );
    }

    #[test]
    fn retain_distinct_cells_in_chromium_headerless_layout_tables() {
        let payload = serde_json::json!({
            "nodes": [
                cdp_node(1,"LayoutTable","",&["2"],&[]),
                cdp_node(2,"none","",&["3","4"],&[]),
                cdp_node(3,"LayoutTableRow","",&["5"],&[]),
                cdp_node(4,"LayoutTableRow","",&["6"],&[]),
                cdp_node(5,"LayoutTableCell","Pending",&["7"],&[]),
                cdp_node(6,"LayoutTableCell","Pending",&["8"],&[]),
                cdp_node(7,"StaticText","Pending",&[],&[]),
                cdp_node(8,"StaticText","Pending",&[],&[])
            ]
        });
        let mut engine = SnapshotEngine::new();
        for include_text in [false, true] {
            let req = SnapshotRequest {
                include_text,
                ..SnapshotRequest::default()
            };
            let snapshot = engine.capture(
                &HandId::new("h1"),
                "about:blank",
                "",
                &parse_cdp_ax_tree(&payload),
                &req,
            );
            assert_eq!(snapshot.text.matches("cell \"Pending\"").count(), 2);
            assert_eq!(snapshot.text.matches("Pending").count(), 2);
        }
    }

    #[test]
    fn parse_cdp_ax_tree_hides_closed_select_popups_and_unnamed_static_tables() {
        let payload = serde_json::json!({
            "nodes": [
                cdp_node(1, "RootWebArea", "", &["2", "6", "10", "14"], &[]),
                cdp_node(
                    2,
                    "combobox",
                    "Status filter",
                    &["3"],
                    &[bool_prop("focusable", true), bool_prop("expanded", false)],
                ),
                cdp_node(3, "MenuListPopup", "", &["4", "5"], &[]),
                cdp_node(4, "option", "All", &[], &[bool_prop("focusable", true)]),
                cdp_node(5, "option", "Running", &[], &[bool_prop("focusable", true)]),
                cdp_node(
                    6,
                    "combobox",
                    "Open picker",
                    &["7"],
                    &[bool_prop("focusable", true), bool_prop("expanded", true)],
                ),
                cdp_node(7, "MenuListPopup", "", &["8"], &[]),
                cdp_node(
                    8,
                    "option",
                    "Expanded Choice",
                    &[],
                    &[bool_prop("focusable", true)],
                ),
                cdp_node(10, "table", "", &["11"], &[]),
                cdp_node(11, "row", "", &["12", "13"], &[]),
                cdp_node(12, "columnheader", "Static Column", &[], &[]),
                cdp_node(13, "cell", "Static prose cell", &[], &[]),
                cdp_node(14, "table", "Active Fleet", &["15"], &[]),
                cdp_node(15, "cell", "48 MiB", &[], &[]),
            ]
        });

        let parsed = parse_cdp_ax_tree(&payload);
        let mut engine = SnapshotEngine::new();
        let snap = engine.capture(
            &HandId::new("h7"),
            "https://example.com/tables",
            "Tables",
            &parsed,
            &SnapshotRequest::default(),
        );

        assert!(snap.nodes.iter().any(|n| n.name == "Status filter"));
        assert!(!snap.nodes.iter().any(|n| n.name == "Running"));
        assert!(snap.nodes.iter().any(|n| n.name == "Expanded Choice"));
        assert!(!snap.nodes.iter().any(|n| n.name == "Static prose cell"));
        assert!(!snap.nodes.iter().any(|n| n.name == "Static Column"));
        assert!(
            snap.nodes
                .iter()
                .any(|n| n.role == "table" && n.name == "Active Fleet")
        );
        assert!(
            snap.nodes
                .iter()
                .any(|n| n.role == "cell" && n.name == "48 MiB")
        );
    }

    fn build_realistic_spa_cdp_payload() -> (Value, Vec<String>) {
        let mut nodes = vec![
            cdp_node(
                1,
                "RootWebArea",
                "Fleet Console",
                &[],
                &[bool_prop("focusable", true)],
            ),
            serde_json::json!({
                "nodeId": "2",
                "ignored": false,
                "role": { "type": "role", "value": "searchbox" },
                "name": { "type": "computedString", "value": "Filter hands" },
                "value": { "type": "string", "value": "" },
                "properties": [bool_prop("focusable", true)],
                "backendDOMNodeId": 2
            }),
            cdp_node(3, "table", "Active Swarm Hands", &[], &[]),
        ];

        let mut next_id = 10_i64;
        let mut expected_buttons = Vec::new();
        for idx in 1..=8 {
            let hand_label = format!("hand-0{idx}");
            let engine_val = if idx % 2 == 0 { "full" } else { "eco" };
            let status_val = if idx % 3 == 0 { "paused" } else { "running" };
            let obs = format!("Observe {hand_label}");
            let act = format!("Takeover {hand_label}");
            expected_buttons.push(obs.clone());
            expected_buttons.push(act.clone());

            for (role, name, focusable) in [
                (
                    "row",
                    format!("{hand_label} {engine_val} {status_val} {obs} {act}"),
                    false,
                ),
                ("LabelText", format!("Row {hand_label}"), false),
                ("cell", hand_label.clone(), false),
                ("cell", engine_val.to_owned(), false),
                ("cell", status_val.to_owned(), false),
                ("cell", format!("{obs} {act}"), false),
                ("button", obs, true),
                ("button", act, true),
                (
                    "StaticText",
                    format!("Decorative subtitle for {hand_label}"),
                    false,
                ),
            ] {
                let mut node = cdp_node(
                    next_id,
                    role,
                    &name,
                    &[],
                    &[bool_prop("focusable", focusable)],
                );
                if role == "cell" && name.starts_with("Observe ") {
                    node["childIds"] = serde_json::json!([next_id + 1, next_id + 2]);
                }
                nodes.push(node);
                next_id += 1;
            }
        }
        (serde_json::json!({ "nodes": nodes }), expected_buttons)
    }

    #[test]
    fn realistic_spa_and_docs_axtree_exceeds_ninety_percent_reduction_with_full_recall() {
        let (payload, expected_buttons) = build_realistic_spa_cdp_payload();
        let raw_json = serde_json::to_string(&payload).unwrap();
        let parsed = parse_cdp_ax_tree(&payload);
        let mut engine = SnapshotEngine::new();
        let snap = engine.capture(
            &HandId::new("h8"),
            "https://console.example.com/spa",
            "Fleet Console",
            &parsed,
            &SnapshotRequest::default(),
        );

        let raw_bytes = f64::from(u32::try_from(raw_json.len()).unwrap());
        let compact_bytes = f64::from(u32::try_from(snap.text.len()).unwrap());
        let reduction_pct = (1.0 - compact_bytes / raw_bytes) * 100.0;
        assert!(
            reduction_pct >= 90.0,
            "expected >= 90% reduction on realistic SPA table AXTree, got {reduction_pct:.2}%"
        );
        assert!(
            snap.nodes
                .iter()
                .any(|n| n.role == "searchbox" && n.name == "Filter hands")
        );
        for btn in &expected_buttons {
            assert!(
                snap.nodes
                    .iter()
                    .any(|n| n.role == "button" && &n.name == btn),
                "missing interactive button `{btn}` in compact snapshot:\n{}",
                snap.text
            );
        }
        // Each row keeps its ID, engine, and status, even if their values recur.
        assert_eq!(
            snap.nodes.iter().filter(|n| n.role == "cell").count(),
            8 * 3
        );
    }

    #[test]
    fn include_text_retains_non_redundant_paragraphs_and_tracks_text_mutations() {
        let mut engine = SnapshotEngine::new();
        let hand = HandId::new("h9");
        let make_nodes = |msg: &str| {
            vec![
                RawAxNode {
                    role: "button".to_owned(),
                    name: "Increment".to_owned(),
                    focusable: true,
                    backend_dom_node_id: Some(1),
                    ..RawAxNode::default()
                },
                RawAxNode {
                    role: "StaticText".to_owned(),
                    name: "Increment".to_owned(),
                    backend_dom_node_id: Some(2),
                    ..RawAxNode::default()
                },
                RawAxNode {
                    role: "paragraph".to_owned(),
                    name: msg.to_owned(),
                    backend_dom_node_id: Some(3),
                    ..RawAxNode::default()
                },
                RawAxNode {
                    role: "StaticText".to_owned(),
                    name: msg.to_owned(),
                    backend_dom_node_id: Some(4),
                    ..RawAxNode::default()
                },
            ]
        };

        // Default compact mode prunes prose paragraphs.
        let compact = engine.capture(
            &hand,
            "https://example.test/",
            "Counter",
            &make_nodes("Count: 0"),
            &SnapshotRequest::default(),
        );
        assert_eq!(compact.nodes.len(), 1);
        assert_eq!(compact.nodes[0].role, "button");

        // Opt-in include_text captures non-redundant paragraph text without duplicating the button label.
        let req = SnapshotRequest {
            include_text: true,
            ..SnapshotRequest::default()
        };
        let first = engine.capture(
            &hand,
            "https://example.test/",
            "Counter",
            &make_nodes("Count: 0"),
            &req,
        );
        assert!(
            first
                .nodes
                .iter()
                .any(|n| n.role == "paragraph" && n.name == "Count: 0"),
            "expected paragraph text when include_text=true, got:\n{}",
            first.text
        );
        assert!(
            !first
                .nodes
                .iter()
                .any(|n| n.role == "statictext" && n.name == "Increment"),
            "redundant button StaticText should stay pruned"
        );

        let after_click = engine.capture(
            &hand,
            "https://example.test/",
            "Counter",
            &make_nodes("Count: 1"),
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(first.rev),
                max_nodes: None,
                include_text: true,
                selector: None,
                include_iframes: false,
            },
        );
        assert!(after_click.changed);
        assert!(after_click.rev > first.rev);
        assert!(after_click.text.contains("Count: 1"));
    }

    #[test]
    fn parse_cdp_ax_tree_scoped_filters_to_target_subtree_and_updates_healed_dom_id() {
        let payload = serde_json::json!({
            "nodes": [
                {
                    "nodeId": "1",
                    "role": { "value": "RootWebArea" },
                    "name": { "value": "Scoped Demo" },
                    "backendDOMNodeId": 1,
                    "childIds": ["2", "5"]
                },
                {
                    "nodeId": "2",
                    "role": { "value": "generic" },
                    "name": { "value": "" },
                    "backendDOMNodeId": 20,
                    "childIds": ["3", "4"]
                },
                {
                    "nodeId": "3",
                    "role": { "value": "heading" },
                    "name": { "value": "Target Section" },
                    "backendDOMNodeId": 21
                },
                {
                    "nodeId": "4",
                    "role": { "value": "button" },
                    "name": { "value": "Confirm" },
                    "backendDOMNodeId": 22,
                    "properties": [
                        { "name": "focusable", "value": { "type": "boolean", "value": true } }
                    ]
                },
                {
                    "nodeId": "5",
                    "role": { "value": "generic" },
                    "name": { "value": "" },
                    "backendDOMNodeId": 30,
                    "childIds": ["6"]
                },
                {
                    "nodeId": "6",
                    "role": { "value": "button" },
                    "name": { "value": "Outside Action" },
                    "backendDOMNodeId": 31,
                    "properties": [
                        { "name": "focusable", "value": { "type": "boolean", "value": true } }
                    ]
                }
            ]
        });

        let scoped = parse_cdp_ax_tree_scoped(&payload, 20).expect("root node 20 must match");
        let names: Vec<&str> = scoped.iter().map(|n| n.name.as_str()).collect();
        assert!(names.contains(&"Target Section"));
        assert!(names.contains(&"Confirm"));
        assert!(!names.contains(&"Outside Action"));
        assert!(parse_cdp_ax_tree_scoped(&payload, 999).is_none());

        let allowed = HashSet::from([21, 22]);
        let by_dom = parse_cdp_ax_tree_by_dom_ids(&payload, &allowed);
        let by_dom_names: Vec<&str> = by_dom.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(by_dom_names, vec!["Target Section", "Confirm"]);

        let mut engine = SnapshotEngine::new();
        let hand = HandId::new("h7");
        let snap = engine.capture(
            &hand,
            "https://example.test/scoped",
            "Scoped Demo",
            &scoped,
            &SnapshotRequest::default(),
        );
        let confirm = snap
            .nodes
            .iter()
            .find(|n| n.role == "button" && n.name == "Confirm")
            .expect("confirm button");
        assert!(engine.update_handle_backend_dom_node_id(&hand, &confirm.handle, 222));
        let resolved = engine
            .resolve_handle_for_hand(&hand, &confirm.handle, None)
            .unwrap();
        assert_eq!(resolved.backend_dom_node_id, Some(222));
    }
}
