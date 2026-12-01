//! Compact AXTree pruner, stable `@hN:eM` handle registry, stale-ref protection,
//! and incremental Delta Diff engine.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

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

    fn assign_handles(&mut self, hand_id: &HandId, kept: &[&RawAxNode]) -> AssignedHandles {
        let mut next_nodes = Vec::with_capacity(kept.len());
        let mut next_entries = Vec::with_capacity(kept.len());
        let mut used_handles = HashSet::with_capacity(kept.len());
        let mut occurrence_counts: HashMap<(String, String), usize> = HashMap::new();
        let mut next_dom_map = HashMap::new();
        let mut next_key_map = HashMap::new();

        for raw in kept {
            let role = normalize_role(&raw.role);
            let name = normalize_inline_text(&raw.name);
            let value = raw.value.as_deref().map(normalize_inline_text);

            let occ_key = (role.clone(), name.clone());
            let occ_idx = *occurrence_counts.get(&occ_key).unwrap_or(&0);
            occurrence_counts.insert(occ_key, occ_idx + 1);
            let fallback_key = (role.clone(), name.clone(), occ_idx);

            let existing_handle = raw
                .backend_dom_node_id
                .and_then(|dom_id| self.dom_id_to_handle.get(&dom_id).cloned())
                .or_else(|| self.key_to_handle.get(&fallback_key).cloned());

            let handle = match existing_handle {
                Some(h) if !used_handles.contains(&h) => h,
                _ => self.alloc_handle(hand_id),
            };
            used_handles.insert(handle.clone());

            if let Some(dom_id) = raw.backend_dom_node_id {
                next_dom_map.insert(dom_id, handle.clone());
            }
            next_key_map.insert(fallback_key, handle.clone());

            let snap_node = SnapshotNode {
                handle: handle.clone(),
                role,
                name,
                value,
                focusable: raw.focusable,
            };
            next_nodes.push(snap_node.clone());
            next_entries.push((handle, raw.backend_dom_node_id, raw.bounds, snap_node));
        }

        (next_nodes, next_entries, next_dom_map, next_key_map)
    }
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

        let kept: Vec<&RawAxNode> = raw_nodes
            .iter()
            .filter(|node| should_keep_node(node))
            .collect();
        let limit = req.max_nodes.unwrap_or(usize::MAX);
        let kept = &kept[..kept.len().min(limit)];

        let (next_nodes, next_entries, next_dom_map, next_key_map) =
            state.assign_handles(hand_id, kept);

        let prev_latest_rev = state.current_rev;
        let unchanged_vs_latest = !state.invalidated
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
                let text = render_full_snapshot(hand_id, new_rev, url, title, &next_nodes);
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
}

/// Parses a CDP `Accessibility.getFullAXTree` response payload into engine-neutral [`RawAxNode`]s.
///
/// Tolerates missing or unknown fields so Chromium protocol updates do not cause deserialization
/// crashes (ADR-002).
pub fn parse_cdp_ax_tree(payload: &Value) -> Vec<RawAxNode> {
    let Some(nodes) = payload.get("nodes").and_then(Value::as_array) else {
        return Vec::new();
    };

    nodes
        .iter()
        .map(|raw| {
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

            if let Some(props) = raw.get("properties").and_then(Value::as_array) {
                for prop in props {
                    let prop_name = prop.get("name").and_then(Value::as_str).unwrap_or_default();
                    let prop_bool = prop
                        .get("value")
                        .and_then(|v| v.get("value").or(Some(v)))
                        .and_then(Value::as_bool);
                    match (prop_name, prop_bool) {
                        ("focusable", Some(b)) => focusable = b,
                        ("hidden", Some(b)) => hidden = b,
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
                focusable,
                hidden,
                ignored,
                backend_dom_node_id,
                bounds,
            }
        })
        .collect()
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
            diff_lines.push(format!("- {}", format_node_line(prev)));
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
) -> String {
    let mut out = format!(
        "[hand={} rev={} url=\"{}\" title=\"{}\"]",
        hand_id.as_str(),
        rev,
        escape_quoted(url),
        escape_quoted(title)
    );
    for node in nodes {
        out.push('\n');
        out.push_str(&format_node_line(node));
    }
    out
}

fn format_node_line(node: &SnapshotNode) -> String {
    let mut line = format!(
        "{} {} \"{}\"",
        node.handle,
        node.role,
        escape_quoted(&node.name)
    );
    if let Some(val) = &node.value {
        let _ = write!(line, " value=\"{}\"", escape_quoted(val));
    }
    line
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

fn normalize_role(role: &str) -> String {
    role.trim().to_ascii_lowercase()
}

fn normalize_inline_text(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn should_keep_node(node: &RawAxNode) -> bool {
    if node.hidden || node.ignored {
        return false;
    }
    let role = normalize_role(&node.role);
    if role.is_empty() {
        return false;
    }

    if is_interactive_role(&role) {
        return true;
    }

    let has_content = !normalize_inline_text(&node.name).is_empty()
        || node
            .value
            .as_deref()
            .is_some_and(|v| !normalize_inline_text(v).is_empty());

    if is_semantic_role(&role) {
        return has_content || node.focusable;
    }

    if node.focusable && !is_document_root_role(&role) {
        return true;
    }

    false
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
            | "row"
            | "cell"
            | "columnheader"
            | "rowheader"
            | "label"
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
            "@h3:e2 textbox \"Promo code\" value=\"\"\n",
            "@h3:e3 button \"Apply\""
        );
        assert_eq!(resp.text, expected);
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
}
