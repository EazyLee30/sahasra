//! W2 Benchmark Gate integration tests for AXTree Token Compression & Delta Diff ratios.
//!
//! Reference:
//! - `docs/04-project-plan-and-roadmap.md` (§4.2 `BG-04`: Token Compression & Lossless Recall Gate)
//! - `docs/05-mvp-specification.md` (§1.4 W2 Gate & §3.2 Short Handles / Compact AXTree / Delta Diff)
//!
//! Every fixture serializes a realistic multi-section Chromium CDP `Accessibility.getFullAXTree`
//! payload (minified wire JSON — never pretty-printed or artificially padded), feeds it through
//! [`parse_cdp_ax_tree`] and [`SnapshotEngine`], and asserts measurable compression ratios,
//! 100% interactive control recall, Delta Diff minimality, and deterministic `max_nodes` truncation.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;

use sahasra_core::{HandId, SnapshotMode, SnapshotRequest, SnapshotResponse};
use sahasra_proto::{BoundingBox, STALE_ELEMENT_REF_CODE, SnapshotEngine, parse_cdp_ax_tree};
use serde_json::{Value, json};

/// Minimum compact-vs-raw-AXTree byte reduction required by the W2 / BG-04 gate.
const MIN_FULL_REDUCTION_PCT: f64 = 60.0;

/// Minimum Delta-Diff-vs-compact-full byte reduction required on single-field updates (BG-04).
const MIN_DIFF_VS_FULL_REDUCTION_PCT: f64 = 70.0;

/// Roles that represent pure document roots or decorative/layout wrappers and must never leak
/// when non-focusable.
const DECORATIVE_ROLES: &[&str] = &[
    "rootwebarea",
    "webarea",
    "document",
    "generic",
    "none",
    "presentation",
    "statictext",
    "inlinetextbox",
    "linebreak",
    "navigation",
    "banner",
    "main",
    "complementary",
    "contentinfo",
    "section",
    "paragraph",
    "list",
    "listitem",
    "article",
];

/// Realistic Chromium CDP `Accessibility.getFullAXTree` JSON fixture builder.
#[derive(Debug)]
struct CdpAxTreeBuilder {
    next_node_id: u64,
    next_dom_id: i64,
    nodes: Vec<Value>,
    expected_interactive: Vec<(String, String)>,
    expected_semantic: Vec<(String, String)>,
    forbidden_names: Vec<String>,
}

impl CdpAxTreeBuilder {
    fn new(url: &str, title: &str) -> Self {
        let mut builder = Self {
            next_node_id: 1,
            next_dom_id: 100,
            nodes: Vec::new(),
            expected_interactive: Vec::new(),
            expected_semantic: Vec::new(),
            forbidden_names: Vec::new(),
        };
        let node_id = builder.alloc_node_id();
        let dom_id = builder.alloc_dom_id();
        builder.nodes.push(json!({
            "nodeId": node_id,
            "ignored": false,
            "role": { "type": "role", "value": "RootWebArea" },
            "chromeRole": { "type": "internalRole", "value": 144 },
            "name": {
                "type": "computedString",
                "value": title,
                "sources": [{ "type": "relatedElement", "attribute": "title" }]
            },
            "properties": [
                { "name": "focusable", "value": { "type": "booleanOrUndefined", "value": true } },
                { "name": "url", "value": { "type": "string", "value": url } }
            ],
            "childIds": [],
            "backendDOMNodeId": dom_id,
            "frameId": "MAIN_FRAME_01"
        }));
        builder
    }

    fn alloc_node_id(&mut self) -> String {
        let id = self.next_node_id;
        self.next_node_id += 1;
        id.to_string()
    }

    fn alloc_dom_id(&mut self) -> i64 {
        let id = self.next_dom_id;
        self.next_dom_id += 1;
        id
    }

    /// Adds a visible non-focusable layout/landmark container (`generic`, `navigation`, `section`,
    /// `list`, `listitem`, `paragraph`, `presentation`, `none`, etc.).
    fn add_container(&mut self, parent_id: &str, role: &str, label: &str) -> String {
        let node_id = self.alloc_node_id();
        let dom_id = self.alloc_dom_id();
        self.nodes.push(json!({
            "nodeId": node_id,
            "ignored": false,
            "role": { "type": "role", "value": role },
            "name": { "type": "computedString", "value": label },
            "properties": [],
            "parentId": parent_id,
            "childIds": [],
            "backendDOMNodeId": dom_id
        }));
        node_id
    }

    /// Adds a Chromium `StaticText` + `InlineTextBox` leaf pair (emitted for every visible text run).
    fn add_static_text(&mut self, parent_id: &str, text: &str) {
        let static_id = self.alloc_node_id();
        let inline_id = self.alloc_node_id();
        let dom_id = self.alloc_dom_id();
        self.nodes.push(json!({
            "nodeId": static_id,
            "ignored": false,
            "role": { "type": "role", "value": "StaticText" },
            "name": {
                "type": "computedString",
                "value": text,
                "sources": [{ "type": "contents", "value": { "type": "computedString", "value": text } }]
            },
            "parentId": parent_id,
            "childIds": [inline_id],
            "backendDOMNodeId": dom_id
        }));
        self.nodes.push(json!({
            "nodeId": inline_id,
            "ignored": false,
            "role": { "type": "role", "value": "InlineTextBox" },
            "name": { "type": "computedString", "value": text },
            "parentId": static_id,
            "childIds": []
        }));
    }

    /// Adds an `ignored: true` DOM/SVG wrapper node (e.g. `div`, `span`, `aria-hidden` icon).
    fn add_ignored(&mut self, parent_id: &str, role: &str, name: &str, reason: &str) {
        let node_id = self.alloc_node_id();
        let dom_id = self.alloc_dom_id();
        if !name.is_empty() {
            self.forbidden_names.push(name.to_owned());
        }
        self.nodes.push(json!({
            "nodeId": node_id,
            "ignored": true,
            "ignoredReasons": [
                { "name": reason, "value": { "type": "boolean", "value": true } }
            ],
            "role": { "type": "role", "value": role },
            "name": { "type": "computedString", "value": name },
            "parentId": parent_id,
            "childIds": [],
            "backendDOMNodeId": dom_id
        }));
    }

    /// Adds a `hidden: true` node (via CDP `properties`) such as a closed modal or collapsed drawer.
    fn add_hidden(&mut self, parent_id: &str, role: &str, name: &str, focusable: bool) {
        let node_id = self.alloc_node_id();
        let dom_id = self.alloc_dom_id();
        if !name.is_empty() {
            self.forbidden_names.push(name.to_owned());
        }
        self.nodes.push(json!({
            "nodeId": node_id,
            "ignored": false,
            "role": { "type": "role", "value": role },
            "name": { "type": "computedString", "value": name },
            "properties": [
                { "name": "hidden", "value": { "type": "boolean", "value": true } },
                { "name": "focusable", "value": { "type": "booleanOrUndefined", "value": focusable } }
            ],
            "parentId": parent_id,
            "childIds": [],
            "backendDOMNodeId": dom_id
        }));
    }

    /// Adds an empty semantic node (e.g. decorative `<img alt="">` or empty live status region).
    fn add_empty_semantic(&mut self, parent_id: &str, role: &str) {
        let node_id = self.alloc_node_id();
        let dom_id = self.alloc_dom_id();
        self.nodes.push(json!({
            "nodeId": node_id,
            "ignored": false,
            "role": { "type": "role", "value": role },
            "name": { "type": "computedString", "value": "" },
            "properties": [],
            "parentId": parent_id,
            "childIds": [],
            "backendDOMNodeId": dom_id
        }));
    }

    /// Adds a visible interactive control (`button`, `textbox`, `link`, `combobox`, `checkbox`,
    /// `radio`, `searchbox`, `switch`, `spinbutton`, `tab`) along with its realistic Chromium
    /// child text run when applicable. Returns its `backendDOMNodeId`.
    fn add_interactive(
        &mut self,
        parent_id: &str,
        role: &str,
        name: &str,
        value: Option<&str>,
        bounds: BoundingBox,
        emit_child_text: bool,
    ) -> i64 {
        let node_id = self.alloc_node_id();
        let dom_id = self.alloc_dom_id();
        let mut node = json!({
            "nodeId": node_id,
            "ignored": false,
            "role": { "type": "role", "value": role },
            "name": {
                "type": "computedString",
                "value": name,
                "sources": [{ "type": "contents", "value": { "type": "computedString", "value": name } }]
            },
            "properties": [
                { "name": "focusable", "value": { "type": "booleanOrUndefined", "value": true } },
                { "name": "hidden", "value": { "type": "boolean", "value": false } }
            ],
            "parentId": parent_id,
            "childIds": [],
            "backendDOMNodeId": dom_id,
            "bounds": {
                "x": bounds.x,
                "y": bounds.y,
                "width": bounds.width,
                "height": bounds.height
            }
        });
        if let Some(val) = value {
            node["value"] = json!({ "type": "string", "value": val });
        }
        self.nodes.push(node);
        if emit_child_text && !name.is_empty() {
            self.add_static_text(&node_id, name);
        }
        self.expected_interactive
            .push((role.to_ascii_lowercase(), name.to_owned()));
        dom_id
    }

    /// Adds a visible non-empty semantic node (`heading`, `status`, `alert`, `columnheader`,
    /// `cell`, `img`, `label`) and its child text leaf. Returns its `backendDOMNodeId`.
    fn add_semantic(
        &mut self,
        parent_id: &str,
        role: &str,
        name: &str,
        emit_child_text: bool,
    ) -> i64 {
        let node_id = self.alloc_node_id();
        let dom_id = self.alloc_dom_id();
        self.nodes.push(json!({
            "nodeId": node_id,
            "ignored": false,
            "role": { "type": "role", "value": role },
            "name": {
                "type": "computedString",
                "value": name,
                "sources": [{ "type": "contents", "value": { "type": "computedString", "value": name } }]
            },
            "properties": [],
            "parentId": parent_id,
            "childIds": [],
            "backendDOMNodeId": dom_id
        }));
        if emit_child_text && !name.is_empty() {
            self.add_static_text(&node_id, name);
        }
        self.expected_semantic
            .push((role.to_ascii_lowercase(), name.to_owned()));
        dom_id
    }

    fn build_payload(&self) -> Value {
        json!({ "nodes": self.nodes })
    }
}

/// A single realistic web page benchmark fixture + its deterministic single-field mutation.
#[derive(Debug)]
struct PageFixture {
    id: &'static str,
    url: &'static str,
    title: &'static str,
    base_payload: Value,
    mutated_payload: Value,
    expected_interactive: Vec<(String, String)>,
    expected_semantic: Vec<(String, String)>,
    forbidden_names: Vec<String>,
    mutated_dom_id: i64,
    mutated_expected_value: &'static str,
    added_status_name: &'static str,
}

/// Measured W2 benchmark metrics computed directly from engine outputs (never hardcoded).
#[derive(Debug, Clone)]
struct FixtureMetrics {
    fixture_id: &'static str,
    raw_nodes: usize,
    kept_nodes: usize,
    raw_cdp_json_bytes: usize,
    compact_full_bytes: usize,
    delta_diff_bytes: usize,
    unchanged_diff_bytes: usize,
    interactive_expected: usize,
    interactive_retained: usize,
    full_reduction_pct: f64,
    diff_vs_full_reduction_pct: f64,
    diff_vs_raw_reduction_pct: f64,
}

fn bytes_to_f64(bytes: usize) -> f64 {
    f64::from(u32::try_from(bytes).expect("fixture byte count fits within u32"))
}

fn reduction_pct(reduced: usize, baseline: usize) -> f64 {
    assert!(baseline > 0, "baseline byte count must be positive");
    let ratio = bytes_to_f64(reduced) / bytes_to_f64(baseline);
    (1.0 - ratio) * 100.0
}

fn idx_f64(idx: usize) -> f64 {
    f64::from(u32::try_from(idx).expect("fixture index fits within u32"))
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> BoundingBox {
    BoundingBox {
        x,
        y,
        width,
        height,
    }
}

fn mutate_cdp_value(payload: &mut Value, target_dom_id: i64, new_value: &str) {
    let nodes = payload
        .get_mut("nodes")
        .and_then(Value::as_array_mut)
        .expect("CDP payload must contain `nodes` array");
    let target = nodes
        .iter_mut()
        .find(|node| node.get("backendDOMNodeId").and_then(Value::as_i64) == Some(target_dom_id))
        .expect("target backendDOMNodeId must exist in fixture");
    target["value"] = json!({ "type": "string", "value": new_value });
}

fn append_cdp_status(payload: &mut Value, node_id: &str, dom_id: i64, status_text: &str) {
    let nodes = payload
        .get_mut("nodes")
        .and_then(Value::as_array_mut)
        .expect("CDP payload must contain `nodes` array");
    nodes.push(json!({
        "nodeId": node_id,
        "ignored": false,
        "role": { "type": "role", "value": "status" },
        "name": { "type": "computedString", "value": status_text },
        "properties": [],
        "parentId": "1",
        "childIds": [],
        "backendDOMNodeId": dom_id
    }));
}

fn remove_cdp_node_by_dom_id(payload: &mut Value, target_dom_id: i64) {
    let nodes = payload
        .get_mut("nodes")
        .and_then(Value::as_array_mut)
        .expect("CDP payload must contain `nodes` array");
    nodes
        .retain(|node| node.get("backendDOMNodeId").and_then(Value::as_i64) != Some(target_dom_id));
}

// ---------------------------------------------------------------------------
// Fixture 1: E-commerce checkout page
// ---------------------------------------------------------------------------

fn add_checkout_shipping_and_payment(b: &mut CdpAxTreeBuilder) {
    let main = b.add_container("1", "main", "");
    let shipping = b.add_container(&main, "section", "");
    b.add_semantic(&shipping, "heading", "Shipping Information", true);
    for (idx, (label, val)) in [
        ("Email address", "buyer@example.com"),
        ("Full name", "Alex Rivera"),
        ("Street address", "410 Townsend St"),
        ("City", "San Francisco"),
        ("Postal code", "94107"),
    ]
    .iter()
    .enumerate()
    {
        let row = b.add_container(&shipping, "generic", "");
        let y = 120.0 + idx_f64(idx) * 52.0;
        b.add_static_text(&row, label);
        b.add_interactive(
            &row,
            "textbox",
            label,
            Some(val),
            rect(40.0, y, 360.0, 36.0),
            false,
        );
        b.add_ignored(&row, "generic", "", "uninteresting");
    }
    b.add_interactive(
        &shipping,
        "combobox",
        "Country / Region",
        Some("United States"),
        rect(40.0, 390.0, 360.0, 36.0),
        false,
    );
    b.add_interactive(
        &shipping,
        "checkbox",
        "Save shipping address for next time",
        None,
        rect(40.0, 442.0, 240.0, 22.0),
        true,
    );

    let payment = b.add_container(&main, "section", "");
    b.add_semantic(&payment, "heading", "Payment Method", true);
    for brand in ["visa-svg-icon", "mastercard-svg-icon", "amex-svg-icon"] {
        b.add_ignored(&payment, "img", brand, "ariaHidden");
    }
    b.add_interactive(
        &payment,
        "radio",
        "Credit Card",
        None,
        rect(40.0, 510.0, 140.0, 24.0),
        true,
    );
    b.add_interactive(
        &payment,
        "radio",
        "Apple Pay",
        None,
        rect(200.0, 510.0, 140.0, 24.0),
        true,
    );
    b.add_interactive(
        &payment,
        "textbox",
        "Card number",
        Some(""),
        rect(40.0, 550.0, 360.0, 36.0),
        false,
    );
    b.add_interactive(
        &payment,
        "textbox",
        "Expiry (MM/YY)",
        Some(""),
        rect(40.0, 600.0, 170.0, 36.0),
        false,
    );
    b.add_interactive(
        &payment,
        "textbox",
        "Security code",
        Some(""),
        rect(230.0, 600.0, 170.0, 36.0),
        false,
    );
    b.add_hidden(&payment, "button", "Hidden Apple Pay Sheet Confirm", true);
    b.add_hidden(&payment, "alert", "Hidden Card Validation Banner", false);
}

fn add_checkout_order_summary(b: &mut CdpAxTreeBuilder) -> i64 {
    let sidebar = b.add_container("1", "complementary", "");
    b.add_semantic(&sidebar, "heading", "Order Summary", true);
    let cart_list = b.add_container(&sidebar, "list", "");
    for (idx, (sku, price)) in [
        ("Mechanical Keyboard (Low-Profile)", "$169.00"),
        ("USB-C Coiled Cable (Matte Black)", "$34.00"),
        ("Desk Mat (900x400mm Charcoal)", "$29.00"),
    ]
    .iter()
    .enumerate()
    {
        let item = b.add_container(&cart_list, "listitem", "");
        let meta = b.add_container(&item, "generic", "");
        b.add_ignored(&item, "generic", "", "uninteresting");
        b.add_empty_semantic(&item, "img");
        b.add_static_text(&meta, sku);
        b.add_static_text(&meta, price);
        let y = 140.0 + idx_f64(idx) * 76.0;
        b.add_interactive(
            &item,
            "spinbutton",
            &format!("Quantity for {sku}"),
            Some("1"),
            rect(880.0, y, 64.0, 30.0),
            false,
        );
        b.add_interactive(
            &item,
            "button",
            &format!("Remove {sku}"),
            None,
            rect(960.0, y, 76.0, 30.0),
            true,
        );
    }

    let promo_box = b.add_container(&sidebar, "generic", "");
    let promo_dom_id = b.add_interactive(
        &promo_box,
        "textbox",
        "Promo code",
        Some(""),
        rect(860.0, 410.0, 220.0, 36.0),
        false,
    );
    b.add_interactive(
        &promo_box,
        "button",
        "Apply",
        None,
        rect(1090.0, 410.0, 88.0, 36.0),
        true,
    );
    b.add_empty_semantic(&promo_box, "status");

    let totals = b.add_container(&sidebar, "generic", "");
    b.add_static_text(&totals, "Subtotal: $232.00");
    b.add_static_text(&totals, "Shipping: Free");
    b.add_static_text(&totals, "Estimated tax: $19.72");
    b.add_interactive(
        &sidebar,
        "checkbox",
        "Send SMS delivery updates",
        None,
        rect(860.0, 520.0, 260.0, 22.0),
        true,
    );
    b.add_interactive(
        &sidebar,
        "button",
        "Place Order",
        None,
        rect(860.0, 560.0, 318.0, 44.0),
        true,
    );
    promo_dom_id
}

fn build_ecommerce_checkout_fixture() -> PageFixture {
    let url = "https://shop.example.com/checkout";
    let title = "Checkout — Sahasra Store";
    let mut b = CdpAxTreeBuilder::new(url, title);

    let header = b.add_container("1", "banner", "");
    let nav = b.add_container(&header, "navigation", "Checkout steps");
    b.add_ignored(&header, "generic", "decorative-logo-svg-path", "ariaHidden");
    b.add_ignored(
        &header,
        "generic",
        "decorative-gradient-layer",
        "uninteresting",
    );
    b.add_empty_semantic(&header, "img");
    b.add_interactive(
        &nav,
        "link",
        "Back to Cart",
        None,
        rect(24.0, 18.0, 96.0, 28.0),
        true,
    );
    b.add_interactive(
        &nav,
        "link",
        "Help & Support",
        None,
        rect(1140.0, 18.0, 110.0, 28.0),
        true,
    );
    b.add_interactive(
        &nav,
        "button",
        "Currency: USD",
        None,
        rect(1264.0, 18.0, 108.0, 28.0),
        true,
    );

    add_checkout_shipping_and_payment(&mut b);
    let promo_dom_id = add_checkout_order_summary(&mut b);

    let footer = b.add_container("1", "contentinfo", "");
    b.add_static_text(&footer, "© 2026 Sahasra Store. Encrypted TLS checkout.");
    b.add_interactive(
        &footer,
        "link",
        "Privacy Policy",
        None,
        rect(40.0, 760.0, 96.0, 20.0),
        true,
    );
    b.add_interactive(
        &footer,
        "link",
        "Terms of Service",
        None,
        rect(150.0, 760.0, 110.0, 20.0),
        true,
    );
    b.add_hidden(&footer, "dialog", "Hidden Cookie Consent Modal", false);
    b.add_hidden(&footer, "button", "Hidden Accept All Cookies", true);
    b.add_ignored(
        &footer,
        "button",
        "Ignored Tracking Pixel Button",
        "notRendered",
    );

    let base_payload = b.build_payload();
    let mut mutated_payload = base_payload.clone();
    let mutated_expected_value = "SAVE10";
    let added_status_name = "Discount -$10.00 applied";
    mutate_cdp_value(&mut mutated_payload, promo_dom_id, mutated_expected_value);
    append_cdp_status(&mut mutated_payload, "9901", 9901, added_status_name);

    PageFixture {
        id: "ecommerce_checkout",
        url,
        title,
        base_payload,
        mutated_payload,
        expected_interactive: b.expected_interactive,
        expected_semantic: b.expected_semantic,
        forbidden_names: b.forbidden_names,
        mutated_dom_id: promo_dom_id,
        mutated_expected_value,
        added_status_name,
    }
}

// ---------------------------------------------------------------------------
// Fixture 2: SaaS analytics & operations dashboard table
// ---------------------------------------------------------------------------

fn add_dashboard_toolbar_and_kpis(b: &mut CdpAxTreeBuilder, main: &str) -> i64 {
    let toolbar = b.add_container(main, "generic", "");
    b.add_semantic(&toolbar, "heading", "Deployments", true);
    let filter_dom_id = b.add_interactive(
        &toolbar,
        "searchbox",
        "Filter deployments",
        Some(""),
        rect(240.0, 72.0, 260.0, 34.0),
        false,
    );
    b.add_interactive(
        &toolbar,
        "combobox",
        "Environment",
        Some("Production"),
        rect(516.0, 72.0, 150.0, 34.0),
        false,
    );
    b.add_interactive(
        &toolbar,
        "combobox",
        "Time range",
        Some("Last 24h"),
        rect(680.0, 72.0, 140.0, 34.0),
        false,
    );
    b.add_interactive(
        &toolbar,
        "checkbox",
        "Only failed",
        None,
        rect(836.0, 78.0, 110.0, 22.0),
        true,
    );
    b.add_interactive(
        &toolbar,
        "button",
        "Refresh",
        None,
        rect(960.0, 72.0, 88.0, 34.0),
        true,
    );
    b.add_interactive(
        &toolbar,
        "button",
        "New Deployment",
        None,
        rect(1062.0, 72.0, 156.0, 34.0),
        true,
    );

    let kpi_strip = b.add_container(main, "generic", "");
    for (metric, value) in [
        ("Active Services", "24"),
        ("Deploy Success Rate", "99.94%"),
        ("Median Cold Start", "412 ms"),
        ("Cluster RAM Used", "1.82 GiB"),
    ] {
        let card = b.add_container(&kpi_strip, "generic", "");
        b.add_static_text(&card, metric);
        b.add_static_text(&card, value);
        b.add_ignored(&card, "generic", "", "uninteresting");
        b.add_empty_semantic(&card, "img");
    }
    b.add_semantic(&kpi_strip, "status", "Healthy: 99.94% uptime", true);
    filter_dom_id
}

fn add_dashboard_deployments_table(b: &mut CdpAxTreeBuilder, main: &str) {
    let table_wrap = b.add_container(main, "generic", "");
    b.add_semantic(&table_wrap, "table", "Recent deployments", false);
    let header_row = b.add_container(&table_wrap, "presentation", "");
    for col in ["Service", "Release", "Region", "Status", "Actions"] {
        b.add_semantic(&header_row, "columnheader", col, true);
    }

    for (idx, (service, release, region, status)) in [
        ("payments-api", "v2.14.3", "us-west-2", "Healthy"),
        ("auth-gateway", "v4.8.1", "us-west-2", "Healthy"),
        ("search-indexer", "v1.22.0", "eu-central-1", "Healthy"),
        ("billing-worker", "v3.5.9", "us-east-1", "Degraded"),
        ("telemetry-ingest", "v2.9.4", "us-west-2", "Healthy"),
        ("webhook-relay", "v1.11.2", "ap-northeast-1", "Healthy"),
        ("session-vault", "v5.0.2", "eu-central-1", "Healthy"),
        ("edge-router", "v3.18.7", "us-east-1", "Healthy"),
    ]
    .iter()
    .enumerate()
    {
        let row_wrap = b.add_container(&table_wrap, "generic", "");
        b.add_ignored(&row_wrap, "generic", "", "uninteresting");
        let y = 260.0 + idx_f64(idx) * 44.0;
        b.add_interactive(
            &row_wrap,
            "checkbox",
            &format!("Select {service}"),
            None,
            rect(244.0, y, 20.0, 20.0),
            false,
        );
        b.add_interactive(
            &row_wrap,
            "link",
            service,
            None,
            rect(280.0, y, 140.0, 24.0),
            true,
        );
        b.add_semantic(&row_wrap, "cell", release, true);
        b.add_semantic(&row_wrap, "cell", region, true);
        b.add_semantic(&row_wrap, "cell", status, true);
        b.add_interactive(
            &row_wrap,
            "button",
            &format!("Inspect {service}"),
            None,
            rect(980.0, y, 88.0, 28.0),
            true,
        );
        b.add_hidden(
            &row_wrap,
            "menuitem",
            &format!("Hidden Rollback {service}"),
            true,
        );
    }

    let pager = b.add_container(main, "navigation", "Table pagination");
    b.add_static_text(&pager, "Showing 1-8 of 64 deployments");
    b.add_interactive(
        &pager,
        "button",
        "Previous page",
        None,
        rect(860.0, 640.0, 108.0, 32.0),
        true,
    );
    b.add_interactive(
        &pager,
        "button",
        "Next page",
        None,
        rect(980.0, 640.0, 96.0, 32.0),
        true,
    );
    b.add_interactive(
        &pager,
        "combobox",
        "Rows per page",
        Some("8"),
        rect(1090.0, 640.0, 96.0, 32.0),
        false,
    );
}

fn build_saas_dashboard_fixture() -> PageFixture {
    let url = "https://app.example.com/workspace/deployments";
    let title = "Deployments — Sahasra Cloud Ops";
    let mut b = CdpAxTreeBuilder::new(url, title);

    let aside = b.add_container("1", "navigation", "Primary navigation");
    for (idx, item) in [
        "Overview",
        "Deployments",
        "Observability",
        "Enclaves",
        "Audit Logs",
        "Settings",
    ]
    .iter()
    .enumerate()
    {
        let row = b.add_container(&aside, "generic", "");
        b.add_ignored(&row, "generic", &format!("nav-icon-{idx}"), "ariaHidden");
        let y = 70.0 + idx_f64(idx) * 38.0;
        b.add_interactive(&row, "link", item, None, rect(16.0, y, 180.0, 32.0), true);
    }
    b.add_hidden(&aside, "link", "Hidden Billing Submenu", true);
    b.add_hidden(&aside, "button", "Hidden Mobile Collapse Menu", true);

    let main = b.add_container("1", "main", "");
    let filter_dom_id = add_dashboard_toolbar_and_kpis(&mut b, &main);
    add_dashboard_deployments_table(&mut b, &main);

    let base_payload = b.build_payload();
    let mut mutated_payload = base_payload.clone();
    let mutated_expected_value = "payments-api";
    let added_status_name = "Filter applied: 1 matching deployment";
    mutate_cdp_value(&mut mutated_payload, filter_dom_id, mutated_expected_value);
    append_cdp_status(&mut mutated_payload, "9902", 9902, added_status_name);

    PageFixture {
        id: "saas_dashboard",
        url,
        title,
        base_payload,
        mutated_payload,
        expected_interactive: b.expected_interactive,
        expected_semantic: b.expected_semantic,
        forbidden_names: b.forbidden_names,
        mutated_dom_id: filter_dom_id,
        mutated_expected_value,
        added_status_name,
    }
}

// ---------------------------------------------------------------------------
// Fixture 3: Long-form technical documentation page
// ---------------------------------------------------------------------------

fn add_docs_header_and_toc(b: &mut CdpAxTreeBuilder) {
    let header = b.add_container("1", "banner", "");
    b.add_interactive(
        &header,
        "link",
        "Docs Home",
        None,
        rect(24.0, 14.0, 92.0, 28.0),
        true,
    );
    b.add_interactive(
        &header,
        "link",
        "API Reference",
        None,
        rect(132.0, 14.0, 112.0, 28.0),
        true,
    );
    b.add_interactive(
        &header,
        "link",
        "Benchmarks",
        None,
        rect(260.0, 14.0, 96.0, 28.0),
        true,
    );
    b.add_interactive(
        &header,
        "searchbox",
        "Search docs",
        Some(""),
        rect(740.0, 14.0, 240.0, 30.0),
        false,
    );
    b.add_interactive(
        &header,
        "switch",
        "Dark mode",
        Some("off"),
        rect(1000.0, 16.0, 92.0, 26.0),
        true,
    );
    b.add_interactive(
        &header,
        "button",
        "GitHub Repository",
        None,
        rect(1108.0, 14.0, 132.0, 30.0),
        true,
    );
    b.add_hidden(&header, "dialog", "Hidden Command Palette", false);
    b.add_hidden(&header, "textbox", "Hidden Palette Query", true);

    let toc = b.add_container("1", "navigation", "Documentation sections");
    let toc_list = b.add_container(&toc, "list", "");
    for (idx, section) in [
        "1. Overview",
        "2. Pruning Rules",
        "3. Short Handle Registry",
        "4. Stale Element Protection",
        "5. Delta Diff Wire Format",
        "6. Max Nodes Truncation",
        "7. Benchmark Gate Criteria",
        "8. Troubleshooting",
    ]
    .iter()
    .enumerate()
    {
        let li = b.add_container(&toc_list, "listitem", "");
        b.add_ignored(&li, "generic", &format!("toc-chevron-{idx}"), "ariaHidden");
        let y = 84.0 + idx_f64(idx) * 32.0;
        b.add_interactive(&li, "link", section, None, rect(20.0, y, 210.0, 26.0), true);
    }
}

fn add_docs_article_body(b: &mut CdpAxTreeBuilder) -> i64 {
    let article = b.add_container("1", "article", "");
    b.add_semantic(
        &article,
        "heading",
        "Compact AXTree & Delta Diff Protocol",
        true,
    );
    b.add_semantic(
        &article,
        "img",
        "AXTree pruning pipeline architecture diagram",
        false,
    );
    b.add_empty_semantic(&article, "img");

    let sections = [
        (
            "Pruning Rules",
            "Sahasra filters ignored, hidden, and pure layout wrapper nodes before assigning deterministic short handles so LLM prompts stay focused on actionable elements.",
            "sahasra snapshot h1 --mode full --max-nodes 250",
        ),
        (
            "Short Handle Registry",
            "Each retained interactive or semantic node receives a stable handle scoped to its owning Hand and backed by Chromium backendDOMNodeId for stale-ref safety.",
            "sahasra act h1 click @h1:e14 --expected-rev 12",
        ),
        (
            "Delta Diff Wire Format",
            "Incremental diff mode compares the active snapshot against since_rev and emits only added, modified, or removed node lines, returning empty output when unchanged.",
            "sahasra snapshot h1 --mode diff --since-rev 12",
        ),
        (
            "Benchmark Gate Criteria",
            "Every compression claim must be verified against reproducible multi-section fixtures measuring raw CDP AXTree JSON bytes versus compact snapshots and diffs.",
            "cargo test -p sahasra-proto --test w2_token_compression_gate -- --nocapture",
        ),
    ];

    for (idx, (heading, prose, snippet)) in sections.iter().enumerate() {
        let sec = b.add_container(&article, "section", "");
        b.add_semantic(&sec, "heading", heading, true);
        let para = b.add_container(&sec, "paragraph", "");
        b.add_static_text(&para, prose);
        b.add_static_text(
            &para,
            "All protocol deserialization tolerates unknown fields so upstream browser revisions never panic the runtime supervisor.",
        );
        let code_block = b.add_container(&sec, "generic", "");
        for tok in snippet.split(' ') {
            let span = b.add_container(&code_block, "generic", "");
            b.add_ignored(&span, "none", "", "presentation");
            b.add_static_text(&span, tok);
        }
        let y = 210.0 + idx_f64(idx) * 160.0;
        b.add_interactive(
            &code_block,
            "button",
            &format!("Copy {heading} snippet"),
            None,
            rect(820.0, y, 128.0, 28.0),
            true,
        );
    }

    add_docs_tabs_and_feedback(b, &article)
}

fn add_docs_tabs_and_feedback(b: &mut CdpAxTreeBuilder, article: &str) -> i64 {
    let tab_bar = b.add_container(article, "generic", "");
    b.add_interactive(
        &tab_bar,
        "tab",
        "Rust API",
        None,
        rect(300.0, 860.0, 92.0, 30.0),
        true,
    );
    b.add_interactive(
        &tab_bar,
        "tab",
        "CLI",
        None,
        rect(398.0, 860.0, 72.0, 30.0),
        true,
    );
    b.add_interactive(
        &tab_bar,
        "tab",
        "MCP JSON",
        None,
        rect(476.0, 860.0, 96.0, 30.0),
        true,
    );

    let feedback = b.add_container(article, "section", "");
    b.add_semantic(&feedback, "heading", "Was this page helpful?", true);
    b.add_interactive(
        &feedback,
        "button",
        "Yes, helpful",
        None,
        rect(300.0, 930.0, 110.0, 32.0),
        true,
    );
    b.add_interactive(
        &feedback,
        "button",
        "Needs improvement",
        None,
        rect(420.0, 930.0, 150.0, 32.0),
        true,
    );
    let feedback_dom_id = b.add_interactive(
        &feedback,
        "textbox",
        "Optional feedback",
        Some(""),
        rect(300.0, 974.0, 420.0, 64.0),
        false,
    );
    b.add_interactive(
        &feedback,
        "button",
        "Submit feedback",
        None,
        rect(300.0, 1050.0, 140.0, 34.0),
        true,
    );
    b.add_hidden(&feedback, "button", "Hidden Admin Edit Page", true);
    b.add_ignored(
        &feedback,
        "textbox",
        "Ignored Honeypot Input",
        "notRendered",
    );
    feedback_dom_id
}

fn build_documentation_page_fixture() -> PageFixture {
    let url = "https://docs.example.com/runtime/axtree-protocol";
    let title = "Compact AXTree & Delta Diff Protocol — Sahasra Docs";
    let mut b = CdpAxTreeBuilder::new(url, title);

    add_docs_header_and_toc(&mut b);
    let feedback_dom_id = add_docs_article_body(&mut b);

    let base_payload = b.build_payload();
    let mut mutated_payload = base_payload.clone();
    let mutated_expected_value = "Clear W2 benchmark gate metrics";
    let added_status_name = "Thanks for your feedback!";
    mutate_cdp_value(
        &mut mutated_payload,
        feedback_dom_id,
        mutated_expected_value,
    );
    append_cdp_status(&mut mutated_payload, "9903", 9903, added_status_name);

    PageFixture {
        id: "documentation_page",
        url,
        title,
        base_payload,
        mutated_payload,
        expected_interactive: b.expected_interactive,
        expected_semantic: b.expected_semantic,
        forbidden_names: b.forbidden_names,
        mutated_dom_id: feedback_dom_id,
        mutated_expected_value,
        added_status_name,
    }
}

// ---------------------------------------------------------------------------
// Gate verification & structured reporting helpers
// ---------------------------------------------------------------------------

fn assert_pruning_and_recall(
    fixture: &PageFixture,
    engine: &SnapshotEngine,
    full: &SnapshotResponse,
) -> (usize, String) {
    let retained_pairs: HashSet<(String, String)> = full
        .nodes
        .iter()
        .map(|node| (node.role.clone(), node.name.clone()))
        .collect();

    let mut interactive_retained = 0usize;
    for (role, name) in &fixture.expected_interactive {
        assert!(
            retained_pairs.contains(&(role.clone(), name.clone())),
            "fixture `{}` dropped interactive control ({role:?}, {name:?})",
            fixture.id
        );
        interactive_retained += 1;
    }
    for (role, name) in &fixture.expected_semantic {
        assert!(
            retained_pairs.contains(&(role.clone(), name.clone())),
            "fixture `{}` dropped semantic node ({role:?}, {name:?})",
            fixture.id
        );
    }

    for node in &full.nodes {
        assert!(
            !DECORATIVE_ROLES.contains(&node.role.as_str()),
            "fixture `{}` leaked decorative role `{}` (`{}`)",
            fixture.id,
            node.role,
            node.name
        );
        let resolved = engine
            .resolve_handle(&node.handle, Some(full.rev))
            .unwrap_or_else(|err| {
                panic!(
                    "fixture `{}` handle `{}` failed to resolve at rev {}: {err}",
                    fixture.id, node.handle, full.rev
                )
            });
        assert_eq!(resolved.node, *node);
    }
    for forbidden in &fixture.forbidden_names {
        assert!(
            !full.text.contains(forbidden),
            "fixture `{}` leaked hidden/ignored node `{forbidden}` into compact snapshot",
            fixture.id
        );
    }

    let mutated_handle = full
        .nodes
        .iter()
        .find_map(|node| {
            let resolved = engine.resolve_handle(&node.handle, Some(full.rev)).ok()?;
            (resolved.backend_dom_node_id == Some(fixture.mutated_dom_id))
                .then(|| node.handle.clone())
        })
        .expect("mutated target node must exist in full snapshot");

    (interactive_retained, mutated_handle)
}

fn assert_delta_diff_minimality(
    fixture: &PageFixture,
    engine: &mut SnapshotEngine,
    hand: &HandId,
    full_rev: u64,
    mutated_handle: &str,
) -> SnapshotResponse {
    let mutated_raw_nodes = parse_cdp_ax_tree(&fixture.mutated_payload);
    let diff = engine.capture(
        hand,
        fixture.url,
        fixture.title,
        &mutated_raw_nodes,
        &SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: Some(full_rev),
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: false,
        },
    );
    assert!(diff.changed);
    assert_eq!(diff.rev, full_rev + 1);
    assert_eq!(diff.mode, SnapshotMode::Diff);
    assert!(diff.removed_handles.is_empty());
    assert_eq!(
        diff.nodes.len(),
        2,
        "fixture `{}` single-field + status mutation must emit exactly 2 diff nodes, got {:?}",
        fixture.id,
        diff.nodes
    );

    let diff_lines: Vec<&str> = diff.text.lines().collect();
    assert_eq!(
        diff_lines.len(),
        3,
        "fixture `{}` diff text must contain header + 1 modified (`~`) + 1 added (`+`) line:\n{}",
        fixture.id,
        diff.text
    );
    assert!(diff_lines[0].starts_with(&format!("[hand={} diff=1->2", hand.as_str())));
    assert!(
        diff_lines[1].starts_with(&format!("~ {mutated_handle} "))
            && diff_lines[1].contains(&format!("value=\"{}\"", fixture.mutated_expected_value)),
        "expected modified line for `{mutated_handle}`, got: {}",
        diff_lines[1]
    );
    assert!(
        diff_lines[2].starts_with("+ @")
            && diff_lines[2].contains("status")
            && diff_lines[2].contains(fixture.added_status_name),
        "expected added status line, got: {}",
        diff_lines[2]
    );

    let resolved_after = engine
        .resolve_handle(mutated_handle, Some(diff.rev))
        .expect("mutated handle must remain resolvable at new rev");
    assert_eq!(
        resolved_after.node.value.as_deref(),
        Some(fixture.mutated_expected_value)
    );
    diff
}

fn verify_fixture_gate(fixture: &PageFixture, hand_name: &str) -> FixtureMetrics {
    let raw_cdp_json = serde_json::to_string(&fixture.base_payload)
        .expect("CDP AXTree fixture must serialize to compact JSON");
    let raw_cdp_json_bytes = raw_cdp_json.len();
    let raw_nodes = parse_cdp_ax_tree(&fixture.base_payload);
    assert!(
        !raw_nodes.is_empty(),
        "fixture `{}` must contain raw CDP AXTree nodes",
        fixture.id
    );

    let mut engine = SnapshotEngine::new();
    let hand = HandId::new(hand_name);

    let full = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &raw_nodes,
        &SnapshotRequest::default(),
    );
    assert_eq!(full.rev, 1);
    assert!(full.changed);
    assert_eq!(full.mode, SnapshotMode::Full);

    let (interactive_retained, mutated_handle) = assert_pruning_and_recall(fixture, &engine, &full);

    let unchanged = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &raw_nodes,
        &SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: Some(full.rev),
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: false,
        },
    );
    assert!(
        !unchanged.changed,
        "fixture `{}` unchanged Diff capture must report changed == false",
        fixture.id
    );
    assert_eq!(unchanged.rev, full.rev);
    assert!(unchanged.nodes.is_empty());
    assert!(unchanged.removed_handles.is_empty());
    assert!(unchanged.text.is_empty());

    let diff = assert_delta_diff_minimality(fixture, &mut engine, &hand, full.rev, &mutated_handle);

    let compact_full_bytes = full.text.len();
    let delta_diff_bytes = diff.text.len();
    let unchanged_diff_bytes = unchanged.text.len();
    let full_reduction_pct = reduction_pct(compact_full_bytes, raw_cdp_json_bytes);
    let diff_vs_full_reduction_pct = reduction_pct(delta_diff_bytes, compact_full_bytes);
    let diff_vs_raw_reduction_pct = reduction_pct(delta_diff_bytes, raw_cdp_json_bytes);

    assert!(compact_full_bytes < raw_cdp_json_bytes);
    assert!(delta_diff_bytes < compact_full_bytes);
    assert!(
        full_reduction_pct >= MIN_FULL_REDUCTION_PCT,
        "fixture `{}` compact reduction {full_reduction_pct:.2}% fell below W2 gate ({MIN_FULL_REDUCTION_PCT:.1}%)",
        fixture.id
    );
    assert!(
        diff_vs_full_reduction_pct >= MIN_DIFF_VS_FULL_REDUCTION_PCT,
        "fixture `{}` delta diff vs full reduction {diff_vs_full_reduction_pct:.2}% fell below W2 gate ({MIN_DIFF_VS_FULL_REDUCTION_PCT:.1}%)",
        fixture.id
    );

    FixtureMetrics {
        fixture_id: fixture.id,
        raw_nodes: raw_nodes.len(),
        kept_nodes: full.nodes.len(),
        raw_cdp_json_bytes,
        compact_full_bytes,
        delta_diff_bytes,
        unchanged_diff_bytes,
        interactive_expected: fixture.expected_interactive.len(),
        interactive_retained,
        full_reduction_pct,
        diff_vs_full_reduction_pct,
        diff_vs_raw_reduction_pct,
    }
}

fn print_w2_gate_summary(metrics: &[FixtureMetrics]) {
    let total_raw_nodes: usize = metrics.iter().map(|m| m.raw_nodes).sum();
    let total_kept_nodes: usize = metrics.iter().map(|m| m.kept_nodes).sum();
    let total_raw_bytes: usize = metrics.iter().map(|m| m.raw_cdp_json_bytes).sum();
    let total_full_bytes: usize = metrics.iter().map(|m| m.compact_full_bytes).sum();
    let total_diff_bytes: usize = metrics.iter().map(|m| m.delta_diff_bytes).sum();
    let total_interactive_expected: usize = metrics.iter().map(|m| m.interactive_expected).sum();
    let total_interactive_retained: usize = metrics.iter().map(|m| m.interactive_retained).sum();

    let agg_full_reduction = reduction_pct(total_full_bytes, total_raw_bytes);
    let agg_diff_vs_full = reduction_pct(total_diff_bytes, total_full_bytes);
    let agg_diff_vs_raw = reduction_pct(total_diff_bytes, total_raw_bytes);

    println!("\n=== Sahasra W2 Benchmark Gate: AXTree Compression & Delta Diff (Measured) ===");
    println!(
        "{:<20} | {:>9} | {:>10} | {:>10} | {:>9} | {:>9} | {:>11} | {:>11} | {:>9}",
        "Fixture",
        "Nodes",
        "Raw JSON B",
        "Compact B",
        "Full Red%",
        "Diff B",
        "Diff/Full%",
        "Diff/Raw%",
        "Recall"
    );
    println!("{}", "-".repeat(120));
    for m in metrics {
        println!(
            "{:<20} | {:>4}/{:<4} | {:>10} | {:>10} | {:>8.2}% | {:>9} | {:>10.2}% | {:>10.2}% | {:>4}/{:<4}",
            m.fixture_id,
            m.kept_nodes,
            m.raw_nodes,
            m.raw_cdp_json_bytes,
            m.compact_full_bytes,
            m.full_reduction_pct,
            m.delta_diff_bytes,
            m.diff_vs_full_reduction_pct,
            m.diff_vs_raw_reduction_pct,
            m.interactive_retained,
            m.interactive_expected,
        );
    }
    println!("{}", "-".repeat(120));
    println!(
        "{:<20} | {:>4}/{:<4} | {:>10} | {:>10} | {:>8.2}% | {:>9} | {:>10.2}% | {:>10.2}% | {:>4}/{:<4}",
        "TOTAL (weighted)",
        total_kept_nodes,
        total_raw_nodes,
        total_raw_bytes,
        total_full_bytes,
        agg_full_reduction,
        total_diff_bytes,
        agg_diff_vs_full,
        agg_diff_vs_raw,
        total_interactive_retained,
        total_interactive_expected,
    );

    let json_report = json!({
        "gate": "W2-BG-04",
        "thresholds": {
            "min_full_reduction_pct": MIN_FULL_REDUCTION_PCT,
            "min_diff_vs_full_reduction_pct": MIN_DIFF_VS_FULL_REDUCTION_PCT,
            "required_interactive_recall_pct": 100.0
        },
        "aggregate": {
            "raw_nodes": total_raw_nodes,
            "kept_nodes": total_kept_nodes,
            "raw_cdp_json_bytes": total_raw_bytes,
            "compact_full_bytes": total_full_bytes,
            "delta_diff_bytes": total_diff_bytes,
            "unchanged_diff_bytes": metrics.iter().map(|m| m.unchanged_diff_bytes).sum::<usize>(),
            "full_reduction_pct": (agg_full_reduction * 100.0).round() / 100.0,
            "diff_vs_full_reduction_pct": (agg_diff_vs_full * 100.0).round() / 100.0,
            "diff_vs_raw_reduction_pct": (agg_diff_vs_raw * 100.0).round() / 100.0,
            "interactive_retained": total_interactive_retained,
            "interactive_expected": total_interactive_expected
        },
        "fixtures": metrics.iter().map(|m| json!({
            "id": m.fixture_id,
            "raw_nodes": m.raw_nodes,
            "kept_nodes": m.kept_nodes,
            "raw_cdp_json_bytes": m.raw_cdp_json_bytes,
            "compact_full_bytes": m.compact_full_bytes,
            "delta_diff_bytes": m.delta_diff_bytes,
            "unchanged_diff_bytes": m.unchanged_diff_bytes,
            "full_reduction_pct": (m.full_reduction_pct * 100.0).round() / 100.0,
            "diff_vs_full_reduction_pct": (m.diff_vs_full_reduction_pct * 100.0).round() / 100.0,
            "diff_vs_raw_reduction_pct": (m.diff_vs_raw_reduction_pct * 100.0).round() / 100.0,
            "interactive_retained": m.interactive_retained,
            "interactive_expected": m.interactive_expected
        })).collect::<Vec<_>>()
    });
    println!("W2_BENCH_JSON={json_report}\n");
}

// ---------------------------------------------------------------------------
// Integration tests
// ---------------------------------------------------------------------------

#[test]
fn w2_gate_compression_and_delta_diff_across_realistic_fixtures() {
    let fixtures = [
        build_ecommerce_checkout_fixture(),
        build_saas_dashboard_fixture(),
        build_documentation_page_fixture(),
    ];

    let metrics: Vec<FixtureMetrics> = fixtures
        .iter()
        .enumerate()
        .map(|(idx, fixture)| verify_fixture_gate(fixture, &format!("h{}", idx + 1)))
        .collect();

    print_w2_gate_summary(&metrics);

    let total_raw_bytes: usize = metrics.iter().map(|m| m.raw_cdp_json_bytes).sum();
    let total_full_bytes: usize = metrics.iter().map(|m| m.compact_full_bytes).sum();
    let total_diff_bytes: usize = metrics.iter().map(|m| m.delta_diff_bytes).sum();

    assert!(reduction_pct(total_full_bytes, total_raw_bytes) >= MIN_FULL_REDUCTION_PCT);
    assert!(reduction_pct(total_diff_bytes, total_full_bytes) >= MIN_DIFF_VS_FULL_REDUCTION_PCT);
    assert!(metrics.iter().all(|m| m.unchanged_diff_bytes == 0));
    assert!(
        metrics
            .iter()
            .all(|m| m.interactive_retained == m.interactive_expected)
    );
}

#[test]
fn w2_gate_checkout_promo_mutation_and_removal_diff_semantics() {
    let fixture = build_ecommerce_checkout_fixture();
    let mut engine = SnapshotEngine::new();
    let hand = HandId::new("h3");

    let rev1 = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &parse_cdp_ax_tree(&fixture.base_payload),
        &SnapshotRequest::default(),
    );
    assert_eq!(rev1.rev, 1);

    let rev2 = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &parse_cdp_ax_tree(&fixture.mutated_payload),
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
    assert_eq!(rev2.nodes.len(), 2);
    let status_handle = rev2
        .nodes
        .iter()
        .find(|n| n.role == "status")
        .expect("added status node must appear in rev2 diff")
        .handle
        .clone();
    assert!(engine.resolve_handle(&status_handle, Some(2)).is_ok());

    let mut dismissed_payload = fixture.mutated_payload.clone();
    remove_cdp_node_by_dom_id(&mut dismissed_payload, 9901);
    let rev3 = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &parse_cdp_ax_tree(&dismissed_payload),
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
    assert!(rev3.nodes.is_empty());
    assert_eq!(rev3.removed_handles, vec![status_handle.clone()]);
    assert!(rev3.text.contains(&format!("- {status_handle} status")));

    let stale_err = engine
        .resolve_handle(&status_handle, Some(3))
        .expect_err("removed status handle must fail with STALE_ELEMENT_REF");
    assert!(stale_err.to_string().contains(STALE_ELEMENT_REF_CODE));

    let hist_diff = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &parse_cdp_ax_tree(&dismissed_payload),
        &SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: Some(1),
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: false,
        },
    );
    assert!(hist_diff.changed);
    assert_eq!(hist_diff.rev, 3);
    assert_eq!(hist_diff.nodes.len(), 1);
    assert!(hist_diff.removed_handles.is_empty());
    assert!(hist_diff.text.contains("value=\"SAVE10\""));
}

fn assert_all_handles_resolve(
    engine: &SnapshotEngine,
    snap: &SnapshotResponse,
    expected_dom_ids: &[Option<i64>],
) {
    assert_eq!(snap.nodes.len(), expected_dom_ids.len());
    let mut seen_handles = HashSet::with_capacity(snap.nodes.len());
    for (node, &expected_dom_id) in snap.nodes.iter().zip(expected_dom_ids.iter()) {
        assert!(
            seen_handles.insert(node.handle.clone()),
            "duplicate handle `{}` detected in snapshot rev {}",
            node.handle,
            snap.rev
        );
        let resolved = engine
            .resolve_handle(&node.handle, Some(snap.rev))
            .unwrap_or_else(|err| {
                panic!(
                    "handle `{}` failed to resolve at rev {}: {err}",
                    node.handle, snap.rev
                )
            });
        assert_eq!(resolved.node, *node);
        assert_eq!(resolved.backend_dom_node_id, expected_dom_id);
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn w2_gate_max_nodes_truncation_is_deterministic_and_preserves_handle_lookup() {
    let fixture = build_saas_dashboard_fixture();
    let raw_nodes = parse_cdp_ax_tree(&fixture.base_payload);
    let hand = HandId::new("h7");

    let mut engine = SnapshotEngine::new();
    let full = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &raw_nodes,
        &SnapshotRequest::default(),
    );
    assert!(
        full.nodes.len() > 25,
        "dashboard fixture should have >25 kept nodes to exercise truncation meaningfully, got {}",
        full.nodes.len()
    );

    let full_dom_ids: Vec<Option<i64>> = full
        .nodes
        .iter()
        .map(|node| {
            engine
                .resolve_handle(&node.handle, Some(full.rev))
                .unwrap()
                .backend_dom_node_id
        })
        .collect();

    let trunc_15 = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &raw_nodes,
        &SnapshotRequest {
            mode: SnapshotMode::Full,
            since_rev: None,
            max_nodes: Some(15),
            include_text: false,
            selector: None,
            include_iframes: false,
        },
    );
    assert_eq!(trunc_15.nodes.len(), 15);
    assert_eq!(trunc_15.nodes, full.nodes[..15]);
    assert_all_handles_resolve(&engine, &trunc_15, &full_dom_ids[..15]);

    // Truncated snapshots preserve all previously registered handles and the full-page baseline.
    for remaining in &full.nodes[15..] {
        let resolved = engine
            .resolve_handle(&remaining.handle, Some(trunc_15.rev))
            .expect("truncated snapshot must preserve existing page handles");
        assert_eq!(resolved.handle, remaining.handle);
    }

    let same_trunc = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &raw_nodes,
        &SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: Some(trunc_15.rev),
            max_nodes: Some(15),
            include_text: false,
            selector: None,
            include_iframes: false,
        },
    );
    assert!(!same_trunc.changed);
    assert_eq!(same_trunc.rev, trunc_15.rev);
    assert!(same_trunc.text.is_empty());

    let trunc_zero = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &raw_nodes,
        &SnapshotRequest {
            mode: SnapshotMode::Full,
            since_rev: None,
            max_nodes: Some(0),
            include_text: false,
            selector: None,
            include_iframes: false,
        },
    );
    assert!(trunc_zero.nodes.is_empty());
    let preserved = engine
        .resolve_handle(&trunc_15.nodes[0].handle, Some(trunc_zero.rev))
        .expect("zero-node truncated snapshot must preserve active page handles");
    assert_eq!(preserved.handle, trunc_15.nodes[0].handle);

    let full_diff_after_partial = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &raw_nodes,
        &SnapshotRequest {
            mode: SnapshotMode::Diff,
            since_rev: None,
            max_nodes: None,
            include_text: false,
            selector: None,
            include_iframes: false,
        },
    );
    assert!(
        !full_diff_after_partial.changed,
        "truncated snapshots must not corrupt the full-page diff baseline"
    );
    assert_eq!(full_diff_after_partial.rev, full.rev);
    assert!(full_diff_after_partial.text.is_empty());

    let restored = engine.capture(
        &hand,
        fixture.url,
        fixture.title,
        &raw_nodes,
        &SnapshotRequest::default(),
    );
    assert_eq!(restored.nodes.len(), full.nodes.len());
    assert_all_handles_resolve(&engine, &restored, &full_dom_ids);
}

#[test]
fn w2_gate_pruning_eliminates_adversarial_noise_while_keeping_focusable_widgets() {
    let payload = json!({
        "nodes": [
            {
                "nodeId": "1",
                "ignored": false,
                "role": { "type": "role", "value": "RootWebArea" },
                "name": { "type": "computedString", "value": "Adversarial Noise Page" },
                "properties": [
                    { "name": "focusable", "value": { "type": "boolean", "value": true } }
                ],
                "backendDOMNodeId": 1
            },
            {
                "nodeId": "2",
                "ignored": false,
                "role": { "type": "role", "value": "document" },
                "name": { "type": "computedString", "value": "Inner Document" },
                "properties": [
                    { "name": "focusable", "value": { "type": "boolean", "value": true } }
                ],
                "backendDOMNodeId": 2
            },
            {
                "nodeId": "3",
                "ignored": false,
                "role": { "type": "role", "value": "presentation" },
                "name": { "type": "computedString", "value": "Spacer" },
                "properties": [
                    { "name": "focusable", "value": { "type": "boolean", "value": true } }
                ],
                "backendDOMNodeId": 3
            },
            {
                "nodeId": "4",
                "ignored": true,
                "role": { "type": "role", "value": "button" },
                "name": { "type": "computedString", "value": "Ignored Submit" },
                "backendDOMNodeId": 4
            },
            {
                "nodeId": "5",
                "ignored": false,
                "role": { "type": "role", "value": "textbox" },
                "name": { "type": "computedString", "value": "Hidden Secret Field" },
                "properties": [
                    { "name": "hidden", "value": { "type": "boolean", "value": true } },
                    { "name": "focusable", "value": { "type": "boolean", "value": true } }
                ],
                "backendDOMNodeId": 5
            },
            {
                "nodeId": "6",
                "ignored": false,
                "role": { "type": "role", "value": "heading" },
                "name": { "type": "computedString", "value": "   " },
                "backendDOMNodeId": 6
            },
            {
                "nodeId": "7",
                "ignored": false,
                "role": { "type": "role", "value": "generic" },
                "name": { "type": "computedString", "value": "Custom Focusable Combobox Trigger" },
                "properties": [
                    { "name": "focusable", "value": { "type": "boolean", "value": true } }
                ],
                "backendDOMNodeId": 7
            },
            {
                "nodeId": "8",
                "ignored": false,
                "role": { "type": "role", "value": "button" },
                "name": { "type": "computedString", "value": "Continue" },
                "properties": [
                    { "name": "focusable", "value": { "type": "boolean", "value": true } }
                ],
                "backendDOMNodeId": 8
            }
        ]
    });

    let raw_nodes = parse_cdp_ax_tree(&payload);
    let mut engine = SnapshotEngine::new();
    let hand = HandId::new("h9");
    let snap = engine.capture(
        &hand,
        "https://example.com/noise",
        "Noise",
        &raw_nodes,
        &SnapshotRequest::default(),
    );

    assert_eq!(snap.nodes.len(), 2);
    assert_eq!(snap.nodes[0].role, "generic");
    assert_eq!(snap.nodes[0].name, "Custom Focusable Combobox Trigger");
    assert!(snap.nodes[0].focusable);
    assert_eq!(snap.nodes[1].role, "button");
    assert_eq!(snap.nodes[1].name, "Continue");
    assert!(!snap.text.contains("Ignored Submit"));
    assert!(!snap.text.contains("Hidden Secret Field"));
    assert!(!snap.text.contains("RootWebArea"));
    assert!(!snap.text.contains("Inner Document"));
}
