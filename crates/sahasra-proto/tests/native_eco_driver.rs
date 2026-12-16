//! CI-safe integration tests for the built-in pure-Rust [`NativeHttpEcoDriver`].
//!
//! Spins up real local `tokio::net::TcpListener` HTTP/1.1 fixture servers serving
//! realistic HTML fixtures (`/docs`, `/spa?state=filtered`, `/checkout?step=mfa`,
//! `/checkout/confirm`, `/redirect-login`, and `/stress`) and verifies cold-start
//! latency, RFC 6265 cookie jar + redirect persistence, form & link actuation with
//! Delta Diffs, per-origin `localStorage` isolation, history navigation + stale
//! handle invalidation, `>= 90%` raw-HTML token reduction with 100% interactive
//! recall, special URL schemes, close semantics, and Eco routing helper APIs.

use std::collections::{BTreeMap, HashSet};
use std::error::Error;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sahasra_core::{
    ActKind, ActRequest, BrowserEngine, EnclaveConfig, ErrorCode, HandId, InteractionMode,
    MigrationPolicy, NetworkQuery, SahasraError, SnapshotMode, SnapshotNode, SnapshotRequest,
};
use sahasra_proto::{
    AvailableEngines, BrowserDriver, EcoPageSignals, EcoRoutingPolicy, KeyInputEvent, MouseButton,
    NativeEcoSupportSummary, NativeHttpEcoConfig, NativeHttpEcoDriver, PointerInputEvent,
    STALE_ELEMENT_REF_CODE, ScreencastConfig,
};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

type TestResult = Result<(), Box<dyn Error>>;

const MIN_RAW_HTML_TOKEN_REDUCTION_PCT: f64 = 90.0;
const MIN_PER_PAGE_TOKEN_REDUCTION_PCT: f64 = 88.0;
const COLD_START_BUDGET_MS: u128 = if cfg!(debug_assertions) { 250 } else { 50 };

// ============================================================================
// Deterministic BPE-like Token Estimator (matches benchmarks/stats.ts)
// ============================================================================

fn is_cjk(ch: char) -> bool {
    let cp = u32::from(ch);
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3040..=0x30FF).contains(&cp)
        || (0xAC00..=0xD7AF).contains(&cp)
}

fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }

    let chars: Vec<char> = text.chars().collect();
    let mut idx = 0usize;
    let mut total = 0usize;

    while idx < chars.len() {
        let ch = chars[idx];
        if ch == '\n' {
            while idx < chars.len() && chars[idx] == '\n' {
                total += 1;
                idx += 1;
            }
        } else if ch.is_whitespace() {
            idx += 1;
        } else if ch.is_ascii_alphanumeric() {
            let start = idx;
            while idx < chars.len() && chars[idx].is_ascii_alphanumeric() {
                idx += 1;
            }
            let len = idx - start;
            total += if len <= 5 { 1 } else { len.div_ceil(4) };
        } else if is_cjk(ch) {
            total += 1;
            idx += 1;
        } else {
            let start = idx;
            while idx < chars.len()
                && !chars[idx].is_whitespace()
                && !chars[idx].is_ascii_alphanumeric()
                && !is_cjk(chars[idx])
            {
                idx += 1;
            }
            total += (idx - start).div_ceil(2);
        }
    }

    total
}

fn count_to_f64(value: usize) -> Result<f64, Box<dyn Error>> {
    Ok(f64::from(u32::try_from(value)?))
}

fn reduction_pct(reduced: usize, baseline: usize) -> Result<f64, Box<dyn Error>> {
    if baseline == 0 {
        return Err("baseline count must be positive".into());
    }
    let ratio = count_to_f64(reduced)? / count_to_f64(baseline)?;
    Ok((1.0 - ratio) * 100.0)
}

// ============================================================================
// Realistic Fixture HTML Builders (modeled after benchmarks/fixtures/pages.ts)
// ============================================================================

const DOCS_HEAD_STYLES: &str = r"  <style>
    :root { --bg: #0f172a; --panel: #111827; --surface: #1e293b; --border: #334155; --text: #f8fafc; --muted: #94a3b8; --accent: #38bdf8; --code-bg: #020617; }
    * { box-sizing: border-box; }
    body { margin: 0; font-family: ui-sans-serif, system-ui, -apple-system, sans-serif; background: var(--bg); color: var(--text); line-height: 1.65; }
    header.topbar { position: sticky; top: 0; z-index: 10; display: flex; align-items: center; justify-content: space-between; gap: 1rem; padding: 0.85rem 1.5rem; background: var(--panel); border-bottom: 1px solid var(--border); }
    .brand { display: flex; align-items: center; gap: 0.75rem; font-weight: 700; letter-spacing: 0.02em; }
    .badge { padding: 0.15rem 0.5rem; border-radius: 999px; background: rgba(56, 189, 248, 0.15); color: var(--accent); font-size: 0.75rem; border: 1px solid rgba(56, 189, 248, 0.35); }
    .search-wrap { display: flex; align-items: center; gap: 0.5rem; flex: 1; max-width: 28rem; }
    .search-wrap input { width: 100%; padding: 0.5rem 0.75rem; border-radius: 0.5rem; border: 1px solid var(--border); background: var(--surface); color: var(--text); }
    .layout { display: grid; grid-template-columns: 280px minmax(0, 1fr); max-width: 1320px; margin: 0 auto; min-height: calc(100vh - 60px); }
    aside.sidebar { padding: 1.5rem 1.25rem; border-right: 1px solid var(--border); background: rgba(17, 24, 39, 0.7); }
    aside.sidebar h2 { margin: 0 0 0.75rem; font-size: 0.8rem; text-transform: uppercase; letter-spacing: 0.08em; color: var(--muted); }
    aside.sidebar ul { list-style: none; margin: 0; padding: 0; display: grid; gap: 0.35rem; }
    aside.sidebar a { display: block; padding: 0.45rem 0.65rem; border-radius: 0.45rem; color: var(--text); text-decoration: none; font-size: 0.92rem; }
    aside.sidebar a:hover { background: var(--surface); color: var(--accent); }
    main.article-shell { padding: 2rem 2.75rem 4rem; }
    article h1 { margin-top: 0; font-size: 2rem; line-height: 1.2; }
    article h2 { margin-top: 2.25rem; padding-bottom: 0.4rem; border-bottom: 1px solid var(--border); font-size: 1.35rem; }
    article p { color: #cbd5e1; max-width: 78ch; }
    .callout { margin: 1.25rem 0; padding: 1rem 1.25rem; border-left: 4px solid var(--accent); background: rgba(30, 41, 59, 0.8); border-radius: 0 0.5rem 0.5rem 0; }
    .code-card { margin: 1.25rem 0; border: 1px solid var(--border); border-radius: 0.65rem; overflow: hidden; background: var(--code-bg); }
    .code-header { display: flex; justify-content: space-between; align-items: center; padding: 0.5rem 0.9rem; background: var(--surface); border-bottom: 1px solid var(--border); font-size: 0.8rem; color: var(--muted); }
    pre { margin: 0; padding: 1rem; overflow-x: auto; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.86rem; color: #e2e8f0; }
    table.spec-table { width: 100%; border-collapse: collapse; margin: 1.5rem 0; font-size: 0.9rem; }
    table.spec-table th, table.spec-table td { padding: 0.65rem 0.85rem; border: 1px solid var(--border); text-align: left; }
    table.spec-table th { background: var(--surface); color: var(--text); }
    button { padding: 0.42rem 0.8rem; border-radius: 0.45rem; border: 1px solid var(--border); background: var(--surface); color: var(--text); cursor: pointer; font-size: 0.85rem; }
    nav.pager { display: flex; justify-content: space-between; gap: 1rem; margin-top: 3rem; padding-top: 1.5rem; border-top: 1px solid var(--border); }
  </style>";

const DOCS_LAYOUT_AND_SCRIPT: &str = r##"  <div class="layout">
    <aside class="sidebar" aria-label="Documentation table of contents">
      <h2>Table of Contents</h2>
      <nav aria-label="Sidebar TOC">
        <ul id="toc-list">
          <li><a href="#overview">Overview</a></li>
          <li><a href="#browser-driver">BrowserDriver Trait</a></li>
          <li><a href="#compact-axtree">Compact AXTree &amp; Handles</a></li>
          <li><a href="#ram-governor">RAM Budget Governor</a></li>
          <li><a href="#proxy-enclave">Proxy Enclave Layers</a></li>
          <li><a href="#verification-gates">Verification Gates</a></li>
        </ul>
      </nav>
      <div class="callout">
        <strong>Related Offline Fixtures</strong>
        <p>Use deterministic local fixtures for reproducible BG-01 through BG-07 runs.</p>
        <div>
          <a href="/spa?state=filtered">Open Interactive SPA Fixture</a>
          <a href="/checkout?step=mfa">Open Checkout Flow Fixture</a>
        </div>
      </div>
    </aside>

    <main class="article-shell" role="main">
      <article>
        <h1>Sahasra Runtime Architecture &amp; Protocol Reference</h1>
        <p>Sahasra is a local-first Agent Browser Runtime and Control Plane powered by the <code>sahasrad</code> supervisor daemon. Rather than coupling agent frameworks to fragile raw DOM dumps or single-engine browser binaries, Sahasra separates browser lifecycle management, compact accessibility snapshots, concurrent Swarm scheduling, human takeover, and layered proxy enclaves behind a unified protocol.</p>

        <section id="overview">
          <h2>1. Architecture Overview</h2>
          <p>Every browser or CLI execution unit inside Sahasra is modeled as a Hand bound to a named Enclave. Two orthogonal runtime axes govern execution: <strong>Engine Mode</strong> (<code>eco</code> vs <code>full</code>) controls rendering fidelity versus memory footprint, while <strong>Interaction Mode</strong> (<code>headless</code>, <code>observe</code>, <code>takeover</code>) controls visual streaming and human input injection without restarting the active browser session.</p>
          <div class="callout">
            <strong>Design Invariant:</strong> Policy tiers (<code>autonomous</code>, <code>supervised</code>, <code>human_only</code>) are enforced inside <code>sahasrad</code>, never delegated to untrusted agent prompts. High-sensitivity enclaves remain invisible to MCP clients by default.
          </div>
          <table class="spec-table">
            <thead>
              <tr><th>Axis</th><th>Mode</th><th>Primary Workload</th><th>Takeover Support</th><th>Expected Cost Profile</th></tr>
            </thead>
            <tbody>
              <tr><td>Engine</td><td><code>full</code> (Chromium CDP)</td><td>Complex SPAs, OAuth, Checkout, Canvas</td><td>Zero-restart native</td><td>Higher baseline RSS, 100% web compatibility</td></tr>
              <tr><td>Engine</td><td><code>eco</code> (Rust / BYOB)</td><td>Docs, SERP, static crawl, high fan-out</td><td>Upgrade via Migration</td><td>Lower RSS target (&lt;= 35% of Full)</td></tr>
              <tr><td>Interaction</td><td><code>headless</code></td><td>Batch scraping, background Swarm steps</td><td>Instant transition</td><td>Zero screencast overhead</td></tr>
              <tr><td>Interaction</td><td><code>observe</code> / <code>takeover</code></td><td>Swarm Grid multi-cursor &amp; human handoff</td><td>Active input lock</td><td>Adaptive 2-5 FPS grid / 20-30 FPS focus</td></tr>
            </tbody>
          </table>
        </section>

        <section id="browser-driver">
          <h2>2. BrowserDriver Trait</h2>
          <p>The <code>sahasra-proto</code> crate isolates engine-specific wire details behind an asynchronous <code>BrowserDriver</code> trait. Both Chromium CDP drivers and lightweight Eco drivers expose deterministic navigation, compact snapshot extraction, short-handle actuation, batch macro execution, and storage export for session checkpoints and cross-engine migration.</p>
          <div class="code-card">
            <div class="code-header">
              <span>crates/sahasra-proto/src/driver.rs</span>
              <button type="button" class="copy-btn" aria-label="Copy BrowserDriver snippet">Copy BrowserDriver snippet</button>
            </div>
            <pre><code>#[async_trait]
pub trait BrowserDriver: Send + Sync {
    async fn navigate(&amp;self, url: &amp;str) -&gt; Result&lt;NavigationOutcome&gt;;
    async fn snapshot(&amp;self, mode: SnapshotMode) -&gt; Result&lt;SnapshotResponse&gt;;
    async fn act(&amp;self, action: ActRequest) -&gt; Result&lt;ActResponse&gt;;
    async fn export_checkpoint(&amp;self) -&gt; Result&lt;SessionCheckpoint&gt;;
    async fn capabilities(&amp;self) -&gt; DriverCapabilities;
}</code></pre>
          </div>
        </section>

        <section id="compact-axtree">
          <h2>3. Compact AXTree &amp; Short Handles</h2>
          <p>Unpruned browser accessibility trees contain hundreds of decorative layout wrappers, empty generic containers, redundant <code>StaticText</code> and <code>InlineTextBox</code> leaves, and verbose metadata arrays. Sahasra prunes non-semantic scaffolding, preserves interactive controls and key landmarks, assigns stable handles in <code>@h&lt;hand_seq&gt;:e&lt;elem_seq&gt;</code> notation, and computes revision-pinned incremental Delta Diffs (<code>--diff</code>) so follow-up turns transmit only changed lines.</p>
          <div class="code-card">
            <div class="code-header">
              <span>Protocol Snapshot &amp; Delta Diff Format</span>
              <button type="button" class="copy-btn" aria-label="Copy Snapshot protocol snippet">Copy Snapshot protocol snippet</button>
            </div>
            <pre><code># snapshot rev=1 url=/checkout title="Supervised Checkout"
@h3:e4 textbox "Promo code" value=""
@h3:e5 button "Apply"
@h3:e14 button "Place Order" [supervised-guard]</code></pre>
          </div>
        </section>

        <section id="ram-governor">
          <h2>4. RAM Budget Governor</h2>
          <p>When multiple agents share one workstation, unmanaged Chromium subprocess trees quickly trigger OS memory pressure or OOM kills. The RAM Budget Governor periodically aggregates full process-tree RSS across all active browser main, renderer, GPU, and network child processes, queues excess Hand launches when memory nears <code>max_memory_mb</code>, and hibernates idle Hands to encrypted Vault checkpoints with zero residual child processes.</p>
          <div class="code-card">
            <div class="code-header">
              <span>~/.sahasra/config.toml</span>
              <button type="button" class="copy-btn" aria-label="Copy Governor config snippet">Copy Governor config snippet</button>
            </div>
            <pre><code>[governor]
max_memory_mb = 4096
overshoot_tolerance_pct = 15
idle_hibernate_secs = 300
response_budget_ms = 5000</code></pre>
          </div>
        </section>

        <section id="proxy-enclave">
          <h2>5. Proxy Enclave Layers (L1 / L2 / L3)</h2>
          <p>Sahasra documents network isolation honestly across three explicit tiers: L1 delivers zero-privilege loopback proxy multiplexing with fail-closed upstream cutover for both browser and CLI Hands; L2 layers remote DNS resolution, WebRTC non-proxied UDP suppression, pre-flight GeoIP checks, domain audit logging, and strict-isolation cache bypass; L3 adds Linux Network Namespace plus <code>nftables</code> enforcement or container network isolation for zero-byte egress guarantees even against proxy-ignoring binaries.</p>
        </section>

        <section id="verification-gates">
          <h2>6. Verification Gates (BG-01 to BG-07)</h2>
          <p>Per Section 4.1 Iron Rule, no benchmark claim is published until verified on reference hardware with warmup and multi-round percentiles (P50, P95, P99, stddev). Synthetic harness runs validate protocol plumbing and fixture compression offline while explicitly marking themselves distinct from live browser daemon measurements.</p>
          <div>
            <button id="helpful-btn" type="button" aria-label="Mark page helpful">Mark page helpful</button>
          </div>
        </section>

        <nav class="pager" aria-label="Documentation pagination">
          <a href="/docs#quickstart">Previous: Quickstart Guide</a>
          <a href="/docs#swarm">Next: Swarm Scheduling &amp; MCP</a>
        </nav>
      </article>
    </main>
  </div>

  <script>
    const SCRIPT_LEAK_SENTINEL = "script-should-never-appear-in-axtree";
    (() => {
      const input = document.getElementById('doc-search');
      const links = Array.from(document.querySelectorAll('#toc-list a'));
      if (input) {
        input.addEventListener('input', () => {
          const q = input.value.trim().toLowerCase();
          for (const link of links) {
            const match = !q || (link.textContent || '').toLowerCase().includes(q);
            link.parentElement.style.display = match ? '' : 'none';
          }
        });
      }
      for (const btn of document.querySelectorAll('.copy-btn')) {
        btn.addEventListener('click', () => btn.setAttribute('data-copied', 'true'));
      }
    })();
  </script>"##;

const SPA_FILTERED_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="description" content="Offline interactive SPA fleet console with search filtering, status select, sortable columns, checkboxes, row actions, modal dialog, and live counter." />
  <title>Sahasra Swarm Fleet Console (Filtered)</title>
  <style>
    :root { --bg: #0b1120; --panel: #111827; --surface: #1e293b; --border: #334155; --text: #f8fafc; --muted: #94a3b8; --accent: #38bdf8; --warn: #f59e0b; --ok: #22c55e; }
    * { box-sizing: border-box; }
    body { margin: 0; font-family: ui-sans-serif, system-ui, -apple-system, sans-serif; background: var(--bg); color: var(--text); }
    .shell { max-width: 1280px; margin: 0 auto; padding: 1.5rem 2rem 3rem; }
    .header { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 1rem; margin-bottom: 1.25rem; }
    .header h1 { margin: 0; font-size: 1.6rem; }
    .subtitle { margin: 0.25rem 0 0; color: var(--muted); font-size: 0.9rem; }
    .kpis { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 0.9rem; margin-bottom: 1.25rem; }
    .kpi-card { padding: 0.95rem 1.1rem; border-radius: 0.65rem; background: var(--panel); border: 1px solid var(--border); }
    .kpi-label { font-size: 0.78rem; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); }
    .kpi-value { margin-top: 0.35rem; font-size: 1.35rem; font-weight: 700; }
    .toolbar { display: flex; flex-wrap: wrap; align-items: center; gap: 0.75rem; padding: 1rem; border-radius: 0.65rem; background: var(--panel); border: 1px solid var(--border); margin-bottom: 1rem; }
    .toolbar input, .toolbar select { padding: 0.5rem 0.75rem; border-radius: 0.45rem; border: 1px solid var(--border); background: var(--surface); color: var(--text); }
    .toolbar input { min-width: 15rem; flex: 1; }
    button { padding: 0.48rem 0.85rem; border-radius: 0.45rem; border: 1px solid var(--border); background: var(--surface); color: var(--text); cursor: pointer; font-size: 0.85rem; }
    button.primary { background: #0284c7; border-color: #38bdf8; color: #ffffff; font-weight: 600; }
    .filter-banner { margin-bottom: 1rem; padding: 0.75rem 1rem; border-radius: 0.55rem; background: rgba(245, 158, 11, 0.12); border: 1px solid rgba(245, 158, 11, 0.45); display: flex; justify-content: space-between; align-items: center; }
    .table-wrap { border: 1px solid var(--border); border-radius: 0.7rem; overflow: hidden; background: var(--panel); }
    table { width: 100%; border-collapse: collapse; font-size: 0.9rem; }
    th, td { padding: 0.72rem 0.9rem; border-bottom: 1px solid var(--border); text-align: left; }
    th { background: var(--surface); }
    th button { background: transparent; border: none; padding: 0; font-weight: 700; color: var(--text); }
    .num { font-variant-numeric: tabular-nums; }
    .chip, .engine-pill, .status-pill { display: inline-block; padding: 0.16rem 0.55rem; border-radius: 999px; font-size: 0.76rem; }
    .chip { background: rgba(148, 163, 184, 0.15); }
    .engine-full { background: rgba(56, 189, 248, 0.15); color: #7dd3fc; }
    .engine-eco { background: rgba(34, 197, 94, 0.16); color: #86efac; }
    .status-running { background: rgba(34, 197, 94, 0.18); color: #4ade80; }
    .status-paused { background: rgba(245, 158, 11, 0.2); color: #fbbf24; }
    .status-hibernated { background: rgba(148, 163, 184, 0.2); color: #cbd5e1; }
    .row-actions { display: flex; gap: 0.45rem; }
    dialog.modal { border: 1px solid var(--border); border-radius: 0.8rem; background: var(--panel); color: var(--text); padding: 1.4rem; max-width: 440px; width: 92%; }
    dialog::backdrop { background: rgba(2, 6, 23, 0.72); }
    .modal-actions { display: flex; justify-content: flex-end; gap: 0.6rem; margin-top: 1.25rem; }
  </style>
</head>
<body data-fixture-id="interactive-spa" data-spa-state="filtered">
  <div class="shell">
    <header class="header">
      <div>
        <h1>Sahasra Swarm Fleet Console</h1>
        <p class="subtitle">Deterministic multi-hand control deck fixture for SPA routing, table sorting, live counters, and Delta Diff benchmarks.</p>
      </div>
      <div style="display: flex; align-items: center; gap: 0.65rem;">
        <span id="live-counter" role="status" aria-live="polite" data-count="0">Live events: 0</span>
        <button id="increment-counter" type="button" aria-label="Increment Counter">Increment Counter</button>
        <button id="open-launch-modal" class="primary" type="button" aria-label="Launch New Hand">Launch New Hand</button>
      </div>
    </header>

    <section class="kpis" aria-label="Fleet summary metrics">
      <div class="kpi-card"><div class="kpi-label">Visible Hands</div><div class="kpi-value" id="kpi-visible">2</div></div>
      <div class="kpi-card"><div class="kpi-label">Paused / Supervised</div><div class="kpi-value">2</div></div>
      <div class="kpi-card"><div class="kpi-label">Hibernated Residual</div><div class="kpi-value">0 MiB</div></div>
      <div class="kpi-card"><div class="kpi-label">RAM Budget Ceiling</div><div class="kpi-value">4096 MiB</div></div>
    </section>

    <section class="toolbar" aria-label="Fleet table filters">
      <input id="hand-search" type="search" aria-label="Filter hands" placeholder="Filter by hand id, enclave, or route..." value="checkout" />
      <select id="status-filter" aria-label="Status filter">
        <option value="all">All statuses</option>
        <option value="running">Running</option>
        <option value="paused" selected>Paused</option>
        <option value="hibernated">Hibernated</option>
      </select>
      <label><input id="only-supervised" type="checkbox" checked aria-label="Only supervised hands" /> Only supervised hands</label>
      <button id="refresh-fleet" type="button" aria-label="Refresh Fleet">Refresh Fleet</button>
      <span id="table-status" role="status" aria-live="polite">Showing 2 of 8 hands (filtered)</span>
    </section>

    <div class="filter-banner" role="status" data-filter-active="true">
      <span>Filtered view active: <strong>status=paused</strong>, <strong>query=checkout</strong></span>
      <a href="/spa">Clear filters</a>
    </div>

    <main class="table-wrap">
      <table id="fleet-table" aria-label="Active Swarm Hands">
        <thead>
          <tr>
            <th>Select</th>
            <th><button type="button" data-sort="hand" aria-label="Sort by Hand">Sort by Hand</button></th>
            <th>Enclave</th>
            <th><button type="button" data-sort="engine" aria-label="Sort by Engine">Sort by Engine</button></th>
            <th>Status</th>
            <th><button type="button" data-sort="rss" aria-label="Sort by RSS">Sort by RSS</button></th>
            <th>Active Route</th>
            <th>Actions</th>
          </tr>
        </thead>
        <tbody id="fleet-tbody">
          <tr data-hand-id="hand-03" data-status="paused" data-engine="full" data-rss="214">
            <td><input type="checkbox" aria-label="Select hand-03" /></td>
            <td><code>hand-03</code></td>
            <td><span class="chip">billing</span></td>
            <td><span class="engine-pill engine-full">full</span></td>
            <td><span class="status-pill status-paused">paused</span></td>
            <td class="num">214 MiB</td>
            <td><code>/checkout?step=confirm</code></td>
            <td class="row-actions">
              <button type="button" data-action="observe" data-hand="hand-03" aria-label="Observe hand-03">Observe</button>
              <button type="button" data-action="primary" data-hand="hand-03" aria-label="Resume hand-03">Resume hand-03</button>
            </td>
          </tr>
          <tr data-hand-id="hand-07" data-status="paused" data-engine="full" data-rss="205">
            <td><input type="checkbox" aria-label="Select hand-07" /></td>
            <td><code>hand-07</code></td>
            <td><span class="chip">billing</span></td>
            <td><span class="engine-pill engine-full">full</span></td>
            <td><span class="status-pill status-paused">paused</span></td>
            <td class="num">205 MiB</td>
            <td><code>/checkout?step=mfa</code></td>
            <td class="row-actions">
              <button type="button" data-action="observe" data-hand="hand-07" aria-label="Observe hand-07">Observe</button>
              <button type="button" data-action="primary" data-hand="hand-07" aria-label="Resume hand-07">Resume hand-07</button>
            </td>
          </tr>
        </tbody>
      </table>
    </main>
  </div>

  <dialog id="launch-modal" class="modal" aria-label="Launch New Hand Dialog">
    <h2 style="margin-top: 0;">Launch New Browser Hand</h2>
    <p style="color: #94a3b8; font-size: 0.9rem;">Select engine mode and enclave policy to spawn a deterministic local Hand.</p>
    <form method="dialog" style="display: grid; gap: 0.75rem;">
      <label>Enclave Name <input id="modal-enclave" type="text" value="research" style="width: 100%; margin-top: 0.25rem; padding: 0.45rem;" /></label>
      <label>Engine Mode
        <select id="modal-engine" style="width: 100%; margin-top: 0.25rem; padding: 0.45rem;">
          <option value="eco">Eco (Lightweight)</option>
          <option value="full">Full (Chromium CDP)</option>
        </select>
      </label>
      <div class="modal-actions">
        <button type="submit" value="cancel">Cancel</button>
        <button type="submit" value="confirm" class="primary">Confirm Launch</button>
      </div>
    </form>
  </dialog>

  <script>
    (() => {
      const search = document.getElementById('hand-search');
      const select = document.getElementById('status-filter');
      const tbody = document.getElementById('fleet-tbody');
      const statusEl = document.getElementById('table-status');
      const kpiVisible = document.getElementById('kpi-visible');
      const counterEl = document.getElementById('live-counter');
      const incBtn = document.getElementById('increment-counter');
      const modalBtn = document.getElementById('open-launch-modal');
      const modal = document.getElementById('launch-modal');
      let counter = 0;
      let sortAsc = true;
      const applyFilters = () => {
        if (!tbody) return;
        const q = (search?.value || '').trim().toLowerCase();
        const st = select?.value || 'all';
        const rows = Array.from(tbody.querySelectorAll('tr'));
        let visible = 0;
        for (const row of rows) {
          const text = (row.textContent || '').toLowerCase();
          const rowStatus = row.getAttribute('data-status') || '';
          const match = (!q || text.includes(q)) && (st === 'all' || rowStatus === st);
          row.style.display = match ? '' : 'none';
          if (match) visible += 1;
        }
        if (kpiVisible) kpiVisible.textContent = String(visible);
        if (statusEl) statusEl.textContent = 'Showing ' + visible + ' of ' + rows.length + ' hands';
      };
      search?.addEventListener('input', applyFilters);
      select?.addEventListener('change', applyFilters);
      incBtn?.addEventListener('click', () => {
        counter += 1;
        if (counterEl) {
          counterEl.setAttribute('data-count', String(counter));
          counterEl.textContent = 'Live events: ' + counter;
        }
      });
      modalBtn?.addEventListener('click', () => {
        if (modal && typeof modal.showModal === 'function') modal.showModal();
      });
      for (const btn of document.querySelectorAll('th button[data-sort]')) {
        btn.addEventListener('click', () => {
          if (!tbody) return;
          const key = btn.getAttribute('data-sort');
          const rows = Array.from(tbody.querySelectorAll('tr'));
          rows.sort((a, b) => {
            if (key === 'rss') {
              const diff = Number(a.getAttribute('data-rss') || '0') - Number(b.getAttribute('data-rss') || '0');
              return sortAsc ? diff : -diff;
            }
            const av = a.getAttribute(key === 'engine' ? 'data-engine' : 'data-hand-id') || '';
            const bv = b.getAttribute(key === 'engine' ? 'data-engine' : 'data-hand-id') || '';
            return sortAsc ? av.localeCompare(bv) : bv.localeCompare(av);
          });
          sortAsc = !sortAsc;
          for (const row of rows) tbody.appendChild(row);
        });
      }
    })();
  </script>
</body>
</html>"#;

const CHECKOUT_MFA_STYLES: &str = r#"  <style>
    :root { --bg: #0c0f1a; --panel: #13192b; --surface: #1d263f; --border: #313d5c; --text: #f8fafc; --muted: #94a3b8; --accent: #38bdf8; --guard: #f59e0b; --ok: #22c55e; }
    * { box-sizing: border-box; }
    body { margin: 0; font-family: ui-sans-serif, system-ui, -apple-system, sans-serif; background: var(--bg); color: var(--text); line-height: 1.55; }
    .container { max-width: 1120px; margin: 0 auto; padding: 1.5rem 2rem 3rem; }
    header.flow-header { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 1rem; margin-bottom: 1.25rem; }
    header.flow-header h1 { margin: 0; font-size: 1.55rem; }
    nav.stepper { display: flex; flex-wrap: wrap; gap: 0.6rem; margin-bottom: 1.5rem; }
    nav.stepper a { padding: 0.5rem 0.9rem; border-radius: 0.55rem; border: 1px solid var(--border); background: var(--panel); color: var(--muted); text-decoration: none; font-size: 0.88rem; }
    nav.stepper a[aria-current="step"] { border-color: var(--accent); color: var(--text); background: rgba(56, 189, 248, 0.14); font-weight: 600; }
    .grid { display: grid; grid-template-columns: minmax(0, 1.5fr) minmax(300px, 1fr); gap: 1.4rem; align-items: start; }
    .panel { padding: 1.35rem; border-radius: 0.75rem; background: var(--panel); border: 1px solid var(--border); }
    .panel h2 { margin: 0 0 0.5rem; font-size: 1.2rem; }
    .muted { color: var(--muted); font-size: 0.9rem; margin-top: 0; }
    .status-strip { display: flex; flex-wrap: wrap; gap: 1rem; padding: 0.65rem 0.9rem; border-radius: 0.5rem; background: rgba(34, 197, 94, 0.12); border: 1px solid rgba(34, 197, 94, 0.35); margin-bottom: 1rem; font-size: 0.86rem; }
    .form-grid { display: grid; gap: 0.9rem; }
    .field { display: grid; gap: 0.35rem; font-size: 0.88rem; }
    .field input, .field select { padding: 0.55rem 0.75rem; border-radius: 0.48rem; border: 1px solid var(--border); background: var(--surface); color: var(--text); }
    .checkbox-row { display: flex; align-items: center; gap: 0.55rem; font-size: 0.88rem; }
    .actions-row { display: flex; flex-wrap: wrap; gap: 0.65rem; align-items: center; margin-top: 0.4rem; }
    button, .btn-link { padding: 0.55rem 0.95rem; border-radius: 0.5rem; border: 1px solid var(--border); background: var(--surface); color: var(--text); cursor: pointer; font-size: 0.88rem; text-decoration: none; }
    button.primary { background: #0284c7; border-color: #38bdf8; color: #ffffff; font-weight: 600; }
    button.danger-guard { background: rgba(245, 158, 11, 0.18); border-color: var(--guard); color: #fde68a; font-weight: 700; }
    .guard-badge { margin-left: 0.35rem; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.78rem; color: #fbbf24; }
    .summary-line { display: flex; justify-content: space-between; padding: 0.45rem 0; border-bottom: 1px solid rgba(49, 61, 92, 0.6); font-size: 0.9rem; }
    .summary-total { display: flex; justify-content: space-between; padding-top: 0.75rem; font-size: 1.05rem; font-weight: 700; }
    .promo-row { display: flex; gap: 0.55rem; margin-top: 1rem; }
    .promo-row input { flex: 1; padding: 0.5rem 0.7rem; border-radius: 0.48rem; border: 1px solid var(--border); background: var(--surface); color: var(--text); }
    #promo-status { margin-top: 0.6rem; min-height: 1.3rem; font-size: 0.85rem; color: #86efac; }
  </style>"#;

const CHECKOUT_MFA_BODY_TAIL: &str = r#"    <nav class="stepper" aria-label="Checkout Steps">
      <a href="/checkout?step=auth">Step 1: Sign In</a>
      <a href="/checkout?step=mfa" aria-current="step">Step 2: MFA Verification</a>
      <a href="/checkout?step=confirm">Step 3: Review &amp; Pay</a>
    </nav>

    <div class="grid">
      <section class="panel" aria-label="MFA Verification Form">
        <h2>Step 2: Multi-Factor Verification (TOTP)</h2>
        <p class="muted">Enter your promo code and the 6-digit TOTP verification code from the enclave Vault authenticator. Supervised policies pause autonomous agents here until human approval or Vault template injection completes.</p>
        <form id="mfa-checkout-form" action="/checkout/confirm" method="post" class="form-grid">
          <input type="hidden" name="flow" value="mfa_checkout" />
          <label class="field">
            <span>Promo code</span>
            <input id="promo-code" type="text" name="promo" aria-label="Promo code" placeholder="Promo code (e.g. SAVE10)" value="" />
          </label>
          <label class="field">
            <span>One-time MFA code</span>
            <input id="mfa-code" type="text" inputmode="numeric" maxlength="6" name="totp" aria-label="One-time MFA code" value="482910" />
          </label>
          <label class="checkbox-row">
            <input id="trust-enclave" type="checkbox" name="trust" value="yes" aria-label="Trust this enclave for 30 days" />
            <span>Trust this enclave session for 30 days</span>
          </label>
          <div class="actions-row">
            <a class="btn-link" href="/docs">Back to Docs</a>
            <button type="button" id="cancel-order" aria-label="Cancel Order">Cancel Order</button>
            <button type="submit" class="primary" aria-label="Confirm MFA Checkout">Confirm MFA Checkout</button>
          </div>
        </form>
      </section>

      <aside class="panel" aria-label="Order Summary">
        <h2>Order Summary</h2>
        <div class="summary-line"><span>Sahasra Pro Local License</span><span>$79.00</span></div>
        <div class="summary-line"><span>Offline Signature Key Bundle</span><span>$0.00</span></div>
        <div class="summary-line"><span>Promo Discount</span><span id="discount-amount">$0.00</span></div>
        <div class="summary-total"><span>Total Due</span><span id="total-amount">$79.00</span></div>
        <div style="margin-top: 1.25rem; padding-top: 1rem; border-top: 1px solid var(--border); font-size: 0.82rem; color: var(--muted);">
          <strong>Supervised Guardrail Note:</strong> Actions annotated with <code>[supervised-guard]</code> halt autonomous agents, verify enclave session cookies, and trigger Zero-restart Takeover in <code>sahasra-desk</code>.
        </div>
      </aside>
    </div>
  </div>

  <script>
    (() => {
      const promoInput = document.getElementById('promo-code');
      const discountEl = document.getElementById('discount-amount');
      const totalEl = document.getElementById('total-amount');
      const applyDiscount = () => {
        const code = (promoInput?.value || '').trim().toUpperCase();
        if (code === 'SAVE10') {
          if (discountEl) discountEl.textContent = '-$10.00';
          if (totalEl) totalEl.textContent = '$69.00';
        }
      };
      promoInput?.addEventListener('change', applyDiscount);
      promoInput?.addEventListener('input', applyDiscount);
    })();
  </script>
</body>
</html>"#;

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn render_docs_html(cookie_header: Option<&str>) -> String {
    let cookie_status = cookie_header
        .filter(|val| !val.trim().is_empty())
        .map_or_else(String::new, |val| {
            format!(
                r#"<span id="docs-cookie-echo" role="status">Docs Cookie: {}</span>"#,
                html_escape(val)
            )
        });

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="description" content="Offline Sahasra technical documentation fixture for token compression, navigation, and static migration benchmarks." />
  <title>Sahasra Runtime Architecture &amp; Protocol Reference</title>
{DOCS_HEAD_STYLES}
</head>
<body data-fixture-id="static-docs">
  <!-- Decorative inline SVG and hidden debug banner should never leak into snapshots -->
  <svg aria-hidden="true" width="16" height="16"><title>decorative-svg-sentinel</title><path d="M0 0h16v16H0z"/></svg>
  <header class="topbar" role="banner">
    <div class="brand">
      <span>SAHASRA DOCS</span>
      <span class="badge">v0.4 Reference</span>
    </div>
    <div class="search-wrap">
      <input id="doc-search" type="search" aria-label="Search documentation" placeholder="Filter sections, traits, gates..." value="" />
      {cookie_status}
    </div>
    <div class="topbar-actions">
      <button id="theme-toggle" type="button" aria-label="Toggle contrast theme">Toggle contrast theme</button>
      <button id="hidden-debug-btn" type="button" style="display: none;">Hidden Docs Sentinel</button>
    </div>
  </header>
{DOCS_LAYOUT_AND_SCRIPT}
</body>
</html>"#
    )
}

fn render_spa_filtered_html() -> String {
    SPA_FILTERED_HTML.to_owned()
}

fn render_checkout_mfa_html(cookie_header: Option<&str>) -> String {
    let echoed_cookie = cookie_header
        .filter(|val| !val.trim().is_empty())
        .unwrap_or("none");

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="description" content="Offline multi-step authentication, MFA, and supervised checkout flow fixture with Set-Cookie echo and form submission." />
  <title>Sahasra Enclave Supervised Checkout — mfa</title>
{CHECKOUT_MFA_STYLES}
</head>
<body data-fixture-id="auth-checkout" data-checkout-step="mfa">
  <div class="container">
    <header class="flow-header">
      <h1>Sahasra Enclave Supervised Checkout &amp; Auth Flow</h1>
      <span id="cookie-status" role="status">Cookie: {}</span>
    </header>
{CHECKOUT_MFA_BODY_TAIL}"#,
        html_escape(echoed_cookie)
    )
}

fn render_checkout_confirm_html(
    fields: &BTreeMap<String, String>,
    cookie_header: Option<&str>,
) -> String {
    let promo = fields.get("promo").map_or("", String::as_str);
    let totp = fields.get("totp").map_or("", String::as_str);
    let trust = fields.get("trust").map_or("off", String::as_str);
    let flow = fields.get("flow").map_or("", String::as_str);
    let cookie = cookie_header
        .filter(|val| !val.trim().is_empty())
        .unwrap_or("none");

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Checkout Confirmed — Sahasra</title>
</head>
<body>
  <main>
    <h1>Order Confirmed</h1>
    <span id="confirm-status" role="status">Confirmed promo={} totp={} trust={} flow={} cookie={}</span>
    <nav>
      <a href="/docs">Return to Docs</a>
      <a href="/spa?state=filtered">Open Fleet Console</a>
    </nav>
  </main>
</body>
</html>"#,
        html_escape(promo),
        html_escape(totp),
        html_escape(trust),
        html_escape(flow),
        html_escape(cookie),
    )
}

fn wrap_decorative(inner: &str, cluster: usize, slot: &str, depth: usize) -> String {
    let mut acc = inner.to_owned();
    for level in (1..=depth).rev() {
        let tag = if level % 2 == 0 { "span" } else { "div" };
        acc = format!(
            r#"<{tag} class="dec-layer dec-l{level}" data-cluster="{cluster}" data-slot="{slot}" data-depth="{level}">{acc}</{tag}>"#
        );
    }
    acc
}

fn render_stress_html() -> String {
    let mut cluster_blocks = String::new();
    for cluster in 1..=12usize {
        let default_limit = 2 + (cluster % 5);
        let checkbox = wrap_decorative(
            &format!(
                r#"<label class="ctrl-label"><input type="checkbox" checked aria-label="Enable cluster {cluster} worker" /> Enable cluster {cluster} worker</label>"#
            ),
            cluster,
            "enable",
            6,
        );
        let limit = wrap_decorative(
            &format!(
                r#"<label class="ctrl-label">Limit <input type="text" value="{default_limit}" aria-label="Cluster {cluster} concurrency limit" /></label>"#
            ),
            cluster,
            "limit",
            6,
        );
        let dispatch = wrap_decorative(
            &format!(
                r#"<button type="button" aria-label="Dispatch cluster {cluster} batch">Dispatch cluster {cluster} batch</button>"#
            ),
            cluster,
            "dispatch",
            6,
        );
        let chrome = format!(
            r#"<div class="chrome-strip" aria-hidden="true"><span class="halo"></span><span class="pulse"></span><span class="divider"></span><div class="metric-shell"><span class="dot"></span><span class="tag">cluster-{cluster:02}</span></div></div>"#
        );
        let inner = format!(
            r#"{chrome}<h2 class="cluster-title">Worker Cluster {cluster}</h2><div class="controls-stack">{checkbox}{limit}{dispatch}</div>"#
        );
        let wrapped_card = wrap_decorative(&inner, cluster, "card", 6);
        let _ = writeln!(cluster_blocks, "{wrapped_card}");
    }

    let wrapped_header = wrap_decorative(
        r#"<header class="stress-header"><h1>High-DOM-Node Stress Arena</h1><p>Contains 300+ nested decorative layout wrappers around real interactive controls so AXTree pruning and compression ratios are genuine and measurable.</p><nav><a href="/docs">Back to Docs</a><a href="/spa?state=filtered">Open SPA Console</a></nav></header>"#,
        0,
        "header",
        10,
    );
    let wrapped_grid = wrap_decorative(
        &format!(
            r#"<main class="stress-grid" aria-label="Worker Clusters">{cluster_blocks}</main>"#
        ),
        0,
        "grid",
        10,
    );

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="description" content="High-DOM-node stress benchmark page with 300+ nested decorative layout wrappers around interactive controls." />
  <title>High-DOM-Node Stress Arena</title>
  <style>
    :root {{ --bg: #090d16; --panel: #111827; --surface: #1e293b; --border: #2c3852; --text: #f8fafc; --muted: #94a3b8; --accent: #38bdf8; }}
    * {{ box-sizing: border-box; }}
    body {{ margin: 0; font-family: ui-sans-serif, system-ui, -apple-system, sans-serif; background: var(--bg); color: var(--text); padding: 1.25rem; }}
    .dec-layer {{ display: block; }}
    .stress-header {{ max-width: 1320px; margin: 0 auto 1.25rem; padding: 1rem 1.25rem; border-radius: 0.7rem; background: var(--panel); border: 1px solid var(--border); }}
    .stress-grid {{ max-width: 1320px; margin: 0 auto; display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 1rem; }}
    .chrome-strip {{ display: flex; align-items: center; gap: 0.45rem; margin-bottom: 0.5rem; font-size: 0.74rem; color: var(--muted); }}
    .controls-stack {{ display: grid; gap: 0.55rem; }}
    input[type="text"] {{ width: 4.5rem; padding: 0.3rem 0.45rem; border-radius: 0.4rem; border: 1px solid var(--border); background: var(--surface); color: var(--text); }}
    button {{ padding: 0.45rem 0.75rem; border-radius: 0.45rem; border: 1px solid var(--border); background: var(--surface); color: var(--text); cursor: pointer; font-size: 0.82rem; }}
  </style>
</head>
<body data-fixture-id="high-dom-stress">
  {wrapped_header}
  {wrapped_grid}
  <script>
    (() => {{
      const buttons = document.querySelectorAll('button');
      for (const btn of buttons) {{
        btn.addEventListener('click', () => btn.setAttribute('data-dispatched', 'true'));
      }}
    }})();
  </script>
</body>
</html>"#
    )
}

// ============================================================================
// Real Local HTTP/1.1 Fixture Server
// ============================================================================

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    target: String,
    cookie_header: Option<String>,
    content_type: Option<String>,
    body: String,
}

#[derive(Debug, Default)]
struct FixtureServerState {
    requests: Vec<RecordedRequest>,
}

#[derive(Debug)]
struct FixtureServer {
    base_url: String,
    state: Arc<Mutex<FixtureServerState>>,
    handle: JoinHandle<()>,
}

impl FixtureServer {
    async fn start() -> Result<Self, Box<dyn Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let state = Arc::new(Mutex::new(FixtureServerState::default()));
        let state_clone = Arc::clone(&state);

        let handle = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let st = Arc::clone(&state_clone);
                tokio::spawn(async move {
                    let _ = handle_http_connection(socket, st).await;
                });
            }
        });

        Ok(Self {
            base_url: format!("http://{addr}"),
            state,
            handle,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    async fn recorded_requests(&self) -> Vec<RecordedRequest> {
        self.state.lock().await.requests.clone()
    }

    fn shutdown(self) {
        self.handle.abort();
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

async fn read_http_request(socket: &mut TcpStream) -> Option<RecordedRequest> {
    let mut raw = Vec::with_capacity(2048);
    let mut chunk = [0_u8; 2048];
    let header_end = loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        raw.extend_from_slice(&chunk[..read]);
        if let Some(pos) = find_header_end(&raw) {
            break pos;
        }
        if raw.len() > 64 * 1024 {
            return None;
        }
    };

    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();

    let mut cookie_header = None;
    let mut content_type = None;
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            let trimmed_name = name.trim();
            let trimmed_val = val.trim();
            if trimmed_name.eq_ignore_ascii_case("cookie") {
                cookie_header = Some(trimmed_val.to_owned());
            } else if trimmed_name.eq_ignore_ascii_case("content-type") {
                content_type = Some(trimmed_val.to_owned());
            } else if trimmed_name.eq_ignore_ascii_case("content-length") {
                content_length = trimmed_val.parse::<usize>().unwrap_or(0);
            }
        }
    }

    let body_start = header_end + 4;
    while raw.len().saturating_sub(body_start) < content_length {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..read]);
    }

    let body_end = body_start.saturating_add(content_length).min(raw.len());
    let body = String::from_utf8_lossy(&raw[body_start..body_end]).into_owned();

    Some(RecordedRequest {
        method,
        target,
        cookie_header,
        content_type,
        body,
    })
}

fn decode_form_component(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'+' {
            out.push(b' ');
            idx += 1;
        } else if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[idx + 1..idx + 3])
            && let Ok(byte) = u8::from_str_radix(hex_str, 16)
        {
            out.push(byte);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_form_urlencoded(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(decode_form_component(k), decode_form_component(v));
    }
    map
}

fn build_http_response(status: &str, extra_headers: &[(&str, &str)], body: &str) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        let _ = write!(out, "{name}: {value}\r\n");
    }
    out.push_str("\r\n");
    out.push_str(body);
    out.into_bytes()
}

async fn handle_http_connection(
    mut socket: TcpStream,
    state: Arc<Mutex<FixtureServerState>>,
) -> Result<(), Box<dyn Error>> {
    let Some(req) = read_http_request(&mut socket).await else {
        return Ok(());
    };

    state.lock().await.requests.push(req.clone());

    let (path, query) = req
        .target
        .split_once('?')
        .map_or((req.target.as_str(), ""), |(p, q)| (p, q));

    let response = match (req.method.as_str(), path) {
        ("GET", "/parity/forms") => build_http_response("200 OK", &[], FORM_PARITY_HTML),
        ("GET", "/parity/controls") => build_http_response("200 OK", &[], FORM_CONTROLS_HTML),
        ("GET", "/parity/assets/link%20space//%C3%A9") => build_http_response(
            "404 Not Found",
            &[],
            "<title>Missing Link</title><h1>Display the HTTP error document</h1>",
        ),
        ("GET", "/parity/assets/empty") => build_http_response("204 No Content", &[], ""),
        ("GET", "/parity/assets/reset") => build_http_response("205 Reset Content", &[], ""),
        ("POST", "/parity/assets/plain") => {
            build_http_response("303 See Other", &[("Location", "result?done=1")], "")
        }
        ("GET", "/parity/assets/result") | ("POST", "/parity/assets/alternate") => {
            build_http_response("200 OK", &[], "<title>Received</title>")
        }
        ("GET", "/docs") => {
            let html = render_docs_html(req.cookie_header.as_deref());
            build_http_response("200 OK", &[], &html)
        }
        ("GET", "/spa") => {
            let html = render_spa_filtered_html();
            build_http_response("200 OK", &[], &html)
        }
        ("GET", "/checkout") => {
            let html = render_checkout_mfa_html(req.cookie_header.as_deref());
            build_http_response(
                "200 OK",
                &[("Set-Cookie", "sid=eco_mfa_token; Path=/; HttpOnly")],
                &html,
            )
        }
        ("POST" | "GET", "/checkout/confirm") => {
            let encoded = if req.method == "POST" {
                req.body.as_str()
            } else {
                query
            };
            let fields = parse_form_urlencoded(encoded);
            let html = render_checkout_confirm_html(&fields, req.cookie_header.as_deref());
            build_http_response("200 OK", &[], &html)
        }
        ("GET", "/redirect-login") => build_http_response(
            "302 Found",
            &[
                ("Set-Cookie", "hop=redirected; Path=/"),
                ("Location", "/docs"),
            ],
            "",
        ),
        ("GET", "/stress") => {
            let html = render_stress_html();
            build_http_response("200 OK", &[], &html)
        }
        _ => build_http_response(
            "404 Not Found",
            &[],
            "<!DOCTYPE html><html><head><title>404</title></head><body><h1>Not Found</h1></body></html>",
        ),
    };

    socket.write_all(&response).await?;
    socket.flush().await?;
    socket.shutdown().await?;
    Ok(())
}

const FORM_CONTROLS_HTML: &str = r"<!doctype html>
<meta charset='utf-8'>
<title>Static form controls</title>
<form action='/parity/assets/alternate' method='post'>
  <input aria-label='Query' name='q' value='old' minlength='4' maxlength='12'>
  <textarea aria-label='Notes' name='notes'>old notes</textarea>
  <input aria-label='Empty' name='empty' value='clear me'>
  <input type='number' aria-label='Number' name='number' value='1'>
  <input type='checkbox' aria-label='Add' name='add' value='yes'>
  <input type='checkbox' aria-label='Remove' name='remove' value='yes' checked>
  <input type='radio' aria-label='Original' name='size' value='S' checked>
  <input type='radio' aria-label='Replacement' name='size' value='L'>
  <input aria-label='Read only' name='readonly' readonly value='keep'>
  <fieldset disabled>
    <input type='checkbox' aria-label='Disabled' name='disabled' checked>
  </fieldset>
  <button name='mode' value='send'>Send</button>
</form>
<form>
  <input type='radio' aria-label='Other form' name='size' checked>
  <div role='checkbox' aria-label='Custom' aria-checked='false' tabindex='0'></div>
  <div role='textbox' aria-label='Editable' contenteditable></div>
  <div inert><input aria-label='Inert' value='keep'></div>
  <div aria-disabled='true'><input aria-label='Aria disabled' value='keep'></div>
  <input aria-label='Aria read only' aria-readonly='true' value='keep'>
  <select aria-label='Locked choice' disabled><option>A</option><option>B</option></select>
  <input type='email' aria-label='Email'>
</form>";

async fn act_form_controls(
    driver: &NativeHttpEcoDriver,
    hand: &HandId,
    actions: Vec<ActKind>,
) -> TestResult {
    let count = actions.len();
    assert_eq!(
        driver.act(hand, &ActRequest { actions }).await?.applied,
        count
    );
    Ok(())
}

async fn act_form_control(
    driver: &NativeHttpEcoDriver,
    hand: &HandId,
    action: ActKind,
) -> sahasra_core::SahasraResult<sahasra_core::ActResponse> {
    driver
        .act(
            hand,
            &ActRequest {
                actions: vec![action],
            },
        )
        .await
}

#[tokio::test]
async fn native_eco_static_form_actions_edit_payload_without_focus_or_submission() -> TestResult {
    let server = FixtureServer::start().await?;
    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco-static-form");
    let url = server.url("/parity/controls");
    driver.navigate(&url).await?;
    let before = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let handle = |role, name| find_handle(&before.nodes, role, name).map(ToOwned::to_owned);
    let fill = |role, name, text: &str| -> Result<_, Box<dyn Error>> {
        Ok(ActKind::Fill {
            handle: handle(role, name)?,
            text: text.to_owned(),
        })
    };
    let edits = vec![
        fill("textbox", "Query", "new + café")?,
        fill("textarea", "Notes", "one\r\ntwo\rthree")?,
        ActKind::Clear {
            handle: handle("textbox", "Empty")?,
        },
        fill("spinbutton", "Number", "12")?,
        ActKind::Check {
            handle: handle("checkbox", "Add")?,
        },
        ActKind::Uncheck {
            handle: handle("checkbox", "Remove")?,
        },
        ActKind::Check {
            handle: handle("radio", "Replacement")?,
        },
    ];
    act_form_controls(&driver, &hand, edits.clone()).await?;
    let diff = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(before.rev),
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(diff.changed);
    assert_eq!(diff.rev, before.rev + 1);
    for (name, value) in [
        ("Query", "new + café"),
        ("Notes", "one two three"),
        ("Empty", ""),
        ("Number", "12"),
        ("Add", "true"),
        ("Remove", "false"),
        ("Original", "false"),
        ("Replacement", "true"),
    ] {
        let node = diff
            .nodes
            .iter()
            .find(|node| node.name == name)
            .ok_or_else(|| format!("missing diff for {name}"))?;
        assert_eq!(node.value.as_deref().unwrap_or_default(), value);
    }
    assert!(!diff.nodes.iter().any(|node| node.name == "Other form"));

    let mut repeated = edits;
    repeated.extend([
        fill("textbox", "Empty", "")?,
        ActKind::Key {
            key: "Enter".to_owned(),
        },
    ]);
    act_form_controls(&driver, &hand, repeated).await?;
    let unchanged = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(!unchanged.changed);
    assert_eq!(unchanged.rev, diff.rev);
    assert_eq!(driver.current_url().await?, url);
    assert_eq!(server.recorded_requests().await.len(), 1);

    act_form_control(
        &driver,
        &hand,
        ActKind::Click {
            handle: handle("button", "Send")?,
        },
    )
    .await?;
    let requests = server.recorded_requests().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/parity/assets/alternate");
    assert_eq!(
        requests[1].body,
        "q=new+%2B+caf%C3%A9&notes=one%0D%0Atwo%0D%0Athree&empty=&number=12&add=yes&size=L&readonly=keep&mode=send"
    );
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn native_eco_disabled_and_inert_targets_never_report_success() -> TestResult {
    let server = FixtureServer::start().await?;
    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco-disabled");
    driver.navigate(&server.url("/parity/controls")).await?;
    let before = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let handle = |role, name| find_handle(&before.nodes, role, name).map(ToOwned::to_owned);
    for action in [
        ActKind::Fill {
            handle: handle("textbox", "Aria disabled")?,
            text: "wrong".to_owned(),
        },
        ActKind::Clear {
            handle: handle("textbox", "Inert")?,
        },
        ActKind::Check {
            handle: handle("checkbox", "Disabled")?,
        },
        ActKind::Uncheck {
            handle: handle("checkbox", "Disabled")?,
        },
        ActKind::Click {
            handle: handle("checkbox", "Disabled")?,
        },
        ActKind::Select {
            handle: handle("combobox", "Locked choice")?,
            value: "B".to_owned(),
        },
    ] {
        let result = act_form_control(&driver, &hand, action).await;
        assert!(
            matches!(result, Err(SahasraError::TargetNotActionable(_))),
            "{result:?}"
        );
    }
    let read_only = ActKind::Type {
        handle: handle("textbox", "Read only")?,
        text: "wrong".to_owned(),
        submit: true,
    };
    let result = act_form_control(&driver, &hand, read_only).await;
    assert!(
        matches!(result, Err(SahasraError::TargetNotActionable(ref message)) if message.contains("read-only"))
    );
    let after = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert_eq!(after.rev, before.rev);
    assert_eq!(after.nodes, before.nodes);
    assert_eq!(server.recorded_requests().await.len(), 1);
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn native_eco_static_form_actions_reject_invalid_targets_and_handles() -> TestResult {
    let server = FixtureServer::start().await?;
    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco-invalid-control");
    let url = server.url("/parity/controls");
    driver.navigate(&url).await?;
    let before = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let handle = |role, name| find_handle(&before.nodes, role, name).map(ToOwned::to_owned);
    let fill = |role, name, text: &str| -> Result<_, Box<dyn Error>> {
        Ok(ActKind::Fill {
            handle: handle(role, name)?,
            text: text.to_owned(),
        })
    };
    let clear = |name| -> Result<_, Box<dyn Error>> {
        Ok(ActKind::Clear {
            handle: handle("textbox", name)?,
        })
    };
    let check = |name| -> Result<_, Box<dyn Error>> {
        Ok(ActKind::Check {
            handle: handle("checkbox", name)?,
        })
    };
    let actions = [
        (fill("textbox", "Query", "multi\nline")?, "line breaks"),
        (fill("textbox", "Query", "🙂🙂🙂🙂🙂🙂🙂")?, "maxlength"),
        (fill("spinbutton", "Number", "no")?, "invalid number"),
        (
            fill("textbox", "Email", " a@example.com ")?,
            "cannot retain",
        ),
        (clear("Read only")?, "read-only"),
        (fill("textbox", "Aria read only", "wrong")?, "read-only"),
        (fill("textbox", "Editable", "wrong")?, "native form control"),
        (fill("radio", "Original", "wrong")?, "text input"),
        (check("Custom")?, "native form control"),
        (
            ActKind::Uncheck {
                handle: handle("radio", "Replacement")?,
            },
            "expected a native checkbox",
        ),
        (
            ActKind::Focus {
                handle: handle("textbox", "Query")?,
            },
            "unsupported",
        ),
        (
            ActKind::DoubleClick {
                handle: handle("button", "Send")?,
            },
            "unsupported",
        ),
    ];
    for (action, reason) in actions {
        let expected = if matches!(action, ActKind::Focus { .. } | ActKind::DoubleClick { .. }) {
            ErrorCode::InvalidConfig
        } else {
            ErrorCode::TargetNotActionable
        };
        let Err(error) = act_form_control(&driver, &hand, action).await else {
            panic!("expected failure mentioning {reason}");
        };
        assert_eq!(error.code(), expected);
        assert!(error.to_string().contains(reason), "{error:?}");
    }
    let fill = fill("textbox", "Query", "good text")?;
    assert!(matches!(
        act_form_control(
            &driver,
            &hand,
            ActKind::Clear {
                handle: " ".to_owned()
            }
        )
        .await,
        Err(SahasraError::InvalidConfig(_))
    ));
    let foreign = HandId::new("eco-foreign-control");
    let result = act_form_control(&driver, &foreign, fill.clone()).await;
    assert!(
        matches!(result, Err(SahasraError::ProtocolError(ref error)) if error.contains(STALE_ELEMENT_REF_CODE))
    );
    let after = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert_eq!(after.rev, before.rev);
    assert_eq!(after.nodes, before.nodes);
    assert_eq!(server.recorded_requests().await.len(), 1);

    driver.navigate(&url).await?;
    let result = act_form_control(&driver, &hand, fill).await;
    assert!(
        matches!(result, Err(SahasraError::ProtocolError(ref error)) if error.contains(STALE_ELEMENT_REF_CODE))
    );
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn native_eco_explicit_edits_preserve_form_validation_and_type_submit() -> TestResult {
    let server = FixtureServer::start().await?;
    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco-validate-control");
    driver.navigate(&server.url("/parity/controls")).await?;
    let page = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let query = find_handle(&page.nodes, "textbox", "Query")?.to_owned();
    act_form_controls(
        &driver,
        &hand,
        vec![ActKind::Fill {
            handle: query.clone(),
            text: "x".to_owned(),
        }],
    )
    .await?;
    let submit = ActKind::Click {
        handle: find_handle(&page.nodes, "button", "Send")?.to_owned(),
    };
    let result = act_form_control(&driver, &hand, submit).await;
    assert!(
        matches!(result, Err(SahasraError::ProtocolError(ref error)) if error.contains("shorter than minlength"))
    );
    assert_eq!(server.recorded_requests().await.len(), 1);

    act_form_controls(
        &driver,
        &hand,
        vec![ActKind::Type {
            handle: query,
            text: "legacy".to_owned(),
            submit: true,
        }],
    )
    .await?;
    let requests = server.recorded_requests().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].body,
        "q=legacy&notes=old+notes&empty=clear+me&number=1&remove=yes&size=S&readonly=keep&mode=send"
    );
    server.shutdown();
    Ok(())
}

const FORM_PARITY_HTML: &str = r##"<!doctype html>
<meta charset="utf-8">
<title>Form parity</title>
<base href="assets/"><base href="/ignored/">
<a href="./link space//é?x=1&amp;y=2#target">Link to missing page</a>
<a href="reset">Reset content</a>
<a href="#anchored">Base fragment</a>
<input form="report" name="before" value="before">
<form id="report" method="post" action="result?obsolete=1#saved">
  <input aria-label="Query" name="q" value="a +é&amp;~=*">
  <input type="hidden" name="token" value="first">
  <fieldset disabled>
    <legend><input name="legend" value="keep"></legend>
    <a href="empty">No content</a>
    <input type="hidden" name="token" value="drop">
    <input aria-label="Disabled field" name="disabled" value="drop">
    <legend><input name="second_legend" value="drop"></legend>
  </fieldset>
  <input type="hidden" name="_charset_" value="ignored">
  <input aria-label="Read only" name="read" readonly value="keep">
  <input form="missing" name="owner" value="drop">
  <input role="presentation" name="presentation" value="keep">
  <input value="unnamed">
  <textarea aria-label="Notes" name="notes">
hello &amp; world
line 2</textarea>
  <select aria-label="Choice" name="choice">
    <optgroup label="Unavailable" disabled><option value="drop">Disabled</option>
    <optgroup label="Available"><option value="v">Valid</option>
    <option>  second   choice  </option></optgroup>
  </select>
  <select aria-label="Tags" name="tag" multiple>
    <option value="a" selected>Alpha</option>
    <option value="b">Beta</option>
    <option value="a" selected>Another Alpha</option>
    <option value="drop" selected disabled>Disabled tag</option>
  </select>
  <select name="blank" multiple><option>Ignored</option></select>
  <select name="sized" size="3"><option>Ignored</option></select>
  <select name="blocked"><option value="drop" disabled selected>Disabled</option></select>
  <input aria-label="Red" type="checkbox" name="color" value="red" checked>
  <input aria-label="Empty color" type="checkbox" name="color" value="" checked>
  <input aria-label="Blue" type="checkbox" name="color">
  <input aria-label="Small" type="radio" name="size" value="S" checked>
  <input aria-label="Large" type="radio" name="size" value="L" checked>
  <button type="button" name="inert" value="drop">Inert</button>
  <button name="mode" value="get" formmethod="get">Get</button>
  <button name="mode" value="post"
          formaction="alternate?retained=1#posted">Post</button>
  <button name="mode" value="plain" formmethod="post" formenctype="text/plain"
          formaction="plain?retained=1#posted">Plain</button>
  <button type="reset">Reset</button>
</form>
<input form="report" name="after" value="after">
<form id="empty" action="result?obsolete=1#empty"><button>Empty</button></form>
<form id="self" action=""><button>Same page</button></form>
<form action="result" method="dialog"><button>Dialog only</button></form>
"##;

const FORM_DEFAULT_FIELDS: &str = concat!(
    "before=before&q=a+%2B%C3%A9%26%7E%3D*&token=first&legend=keep&_charset_=UTF-8",
    "&read=keep&presentation=keep&notes=hello+%26+world%0D%0Aline+2",
    "&choice=v&tag=a&tag=a&color=red&color=&size=L",
);

#[tokio::test]
async fn native_eco_submits_successful_defaults_in_document_order() -> TestResult {
    let server = FixtureServer::start().await?;
    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco-form-defaults");
    driver.navigate(&server.url("/parity/forms?old=1")).await?;
    let page = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let act = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::Click {
                    handle: find_handle(&page.nodes, "button", "Get")?.to_owned(),
                }],
            },
        )
        .await?;
    let target = format!("/parity/assets/result?{FORM_DEFAULT_FIELDS}&mode=get&after=after");
    let requests = server.recorded_requests().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].target, target);
    assert_eq!(act.url, server.url(&format!("{target}#saved")));
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn native_eco_submits_edited_controls_and_submitter_overrides() -> TestResult {
    let server = FixtureServer::start().await?;
    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco-form-edits");
    driver.navigate(&server.url("/parity/forms")).await?;
    let page = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let handle = |role, name| find_handle(&page.nodes, role, name).map(ToOwned::to_owned);
    let click = |role, name| -> Result<_, Box<dyn Error>> {
        Ok(ActKind::Click {
            handle: handle(role, name)?,
        })
    };
    let act = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: handle("textbox", "Query")?,
                        text: "updated + é\n".to_owned(),
                        submit: false,
                    },
                    ActKind::Type {
                        handle: handle("textarea", "Notes")?,
                        text: "a\rb\nc\r\nd".to_owned(),
                        submit: false,
                    },
                    ActKind::Select {
                        handle: handle("combobox", "Choice")?,
                        value: "second choice".to_owned(),
                    },
                    click("option", "Beta")?,
                    click("option", "Alpha")?,
                    click("checkbox", "Red")?,
                    click("checkbox", "Blue")?,
                    click("radio", "Small")?,
                    click("button", "Post")?,
                ],
            },
        )
        .await?;
    let requests = server.recorded_requests().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].method, "POST");
    assert_eq!(
        requests[1].content_type.as_deref(),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(requests[1].target, "/parity/assets/alternate?retained=1");
    assert_eq!(
        requests[1].body,
        concat!(
            "before=before&q=updated+%2B+%C3%A9&token=first&legend=keep&_charset_=UTF-8",
            "&read=keep&presentation=keep&notes=a%0D%0Ab%0D%0Ac%0D%0Ad",
            "&choice=second+choice&tag=b&tag=a&color=&color=on&size=S&mode=post&after=after",
        )
    );
    assert_eq!(
        act.url,
        server.url("/parity/assets/alternate?retained=1#posted")
    );
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn native_eco_implicit_submission_uses_the_default_button() -> TestResult {
    let server = FixtureServer::start().await?;
    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco-implicit-submit");
    driver.navigate(&server.url("/parity/forms")).await?;
    let page = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    for (role, name) in [("textarea", "Notes"), ("textbox", "Disabled field")] {
        let result = act_form_control(
            &driver,
            &hand,
            ActKind::Type {
                handle: find_handle(&page.nodes, role, name)?.to_owned(),
                text: "no navigation".to_owned(),
                submit: true,
            },
        )
        .await;
        if name == "Disabled field" {
            assert!(matches!(result, Err(SahasraError::TargetNotActionable(_))));
        } else {
            assert_eq!(result?.applied, 1);
        }
        assert_eq!(server.recorded_requests().await.len(), 1);
    }
    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: find_handle(&page.nodes, "textbox", "Query")?.to_owned(),
                        text: "enter + é".to_owned(),
                        submit: false,
                    },
                    ActKind::Key {
                        key: "Return".to_owned(),
                    },
                ],
            },
        )
        .await?;
    assert_eq!(
        server.recorded_requests().await[1].target,
        concat!(
            "/parity/assets/result?before=before&q=enter+%2B+%C3%A9&token=first&legend=keep",
            "&_charset_=UTF-8&read=keep&presentation=keep&notes=no+navigation%0D%0A",
            "&choice=v&tag=a&tag=a&color=red&color=&size=L&mode=get&after=after",
        )
    );
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn native_eco_resets_defaults_and_posts_plain_text_through_a_redirect() -> TestResult {
    let server = FixtureServer::start().await?;
    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco-plain-submit");
    driver.navigate(&server.url("/parity/forms")).await?;
    let page = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let handle = |role, name| find_handle(&page.nodes, role, name).map(ToOwned::to_owned);
    let click = |role, name| -> Result<_, Box<dyn Error>> {
        Ok(ActKind::Click {
            handle: handle(role, name)?,
        })
    };
    let blocked = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: handle("textbox", "Read only")?,
                        text: "discard".to_owned(),
                        submit: false,
                    },
                    click("button", "Plain")?,
                ],
            },
        )
        .await;
    assert!(
        matches!(blocked, Err(SahasraError::TargetNotActionable(ref message)) if message.contains("read-only"))
    );
    assert_eq!(server.recorded_requests().await.len(), 1);
    let act = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Select {
                        handle: handle("combobox", "Tags")?,
                        value: "Beta".to_owned(),
                    },
                    click("radio", "Small")?,
                    click("checkbox", "Red")?,
                    click("button", "Reset")?,
                    click("button", "Plain")?,
                ],
            },
        )
        .await?;
    let requests = server.recorded_requests().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/parity/assets/plain?retained=1");
    assert_eq!(requests[1].content_type.as_deref(), Some("text/plain"));
    assert_eq!(
        requests[1].body,
        concat!(
            "before=before\r\nq=a +é&~=*\r\ntoken=first\r\nlegend=keep\r\n_charset_=UTF-8\r\n",
            "read=keep\r\npresentation=keep\r\nnotes=hello & world\r\nline 2\r\n",
            "choice=v\r\ntag=a\r\ntag=a\r\ncolor=red\r\ncolor=\r\nsize=L\r\nmode=plain\r\nafter=after\r\n",
        ),
    );
    assert_eq!(requests[2].method, "GET");
    assert_eq!(requests[2].target, "/parity/assets/result?done=1");
    assert!(requests[2].body.is_empty());
    assert_eq!(act.url, server.url("/parity/assets/result?done=1#posted"));
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn native_eco_checks_resolved_link_form_and_redirect_urls_against_policy() -> TestResult {
    let server = FixtureServer::start().await?;
    let driver = NativeHttpEcoDriver::new().with_url_policy(Arc::new(|url| {
        if [
            "/parity/assets/link",
            "/parity/assets/alternate",
            "/parity/assets/result",
        ]
        .iter()
        .any(|path| url.contains(path))
        {
            return Err("fixture URL denied".to_owned());
        }
        Ok(())
    }));
    let start_url = server.url("/parity/forms");
    driver.navigate(&start_url).await?;
    let hand = HandId::new("eco-form-policy");
    let page = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    for (role, name) in [
        ("link", "Link to missing page"),
        ("button", "Post"),
        ("button", "Plain"),
    ] {
        let result = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click {
                        handle: find_handle(&page.nodes, role, name)?.to_owned(),
                    }],
                },
            )
            .await;
        assert!(matches!(result, Err(SahasraError::NetworkBlocked(_))));
        assert_eq!(driver.current_url().await?, start_url);
    }
    let requests = server.recorded_requests().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].target, "/parity/assets/plain?retained=1");
    server.shutdown();
    Ok(())
}

#[tokio::test]
async fn native_eco_resolves_links_and_empty_forms_and_preserves_http_status() -> TestResult {
    let server = FixtureServer::start().await?;
    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("eco-form-navigation");
    let start_url = server.url("/parity/forms?old=1#old");
    driver.navigate(&start_url).await?;
    let page = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    for (role, name) in [
        ("link", "No content"),
        ("link", "Reset content"),
        ("button", "Dialog only"),
    ] {
        driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click {
                        handle: find_handle(&page.nodes, role, name)?.to_owned(),
                    }],
                },
            )
            .await?;
        assert_eq!(driver.current_url().await?, start_url);
        assert_eq!(driver.title().await?, "Form parity");
    }
    assert_eq!(
        driver
            .navigate(&server.url("/parity/assets/empty"))
            .await?
            .http_status,
        Some(204)
    );
    assert_eq!(driver.current_url().await?, start_url);
    for (role, name, expected) in [
        ("button", "Empty", "/parity/assets/result?#empty"),
        ("button", "Same page", "/parity/forms?#old"),
        ("link", "Base fragment", "/parity/assets/#anchored"),
        (
            "link",
            "Link to missing page",
            "/parity/assets/link%20space//%C3%A9?x=1&y=2#target",
        ),
    ] {
        let page = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
        let act = driver
            .act(
                &hand,
                &ActRequest {
                    actions: vec![ActKind::Click {
                        handle: find_handle(&page.nodes, role, name)?.to_owned(),
                    }],
                },
            )
            .await?;
        assert_eq!(act.url, server.url(expected));
        if name == "Link to missing page" {
            assert_eq!(driver.title().await?, "Missing Link");
        }
        assert_eq!(driver.go_back().await?.url, start_url);
    }
    assert_eq!(driver.go_forward().await?.http_status, Some(404));
    let requests = server.recorded_requests().await;
    assert_eq!(
        requests
            .iter()
            .map(|r| r.target.as_str())
            .collect::<Vec<_>>(),
        [
            "/parity/forms?old=1",
            "/parity/assets/empty",
            "/parity/assets/reset",
            "/parity/assets/empty",
            "/parity/assets/result?",
            "/parity/forms?",
            "/parity/assets/",
            "/parity/assets/link%20space//%C3%A9?x=1&y=2",
        ]
    );
    let log = driver.network_logs(&hand, &NetworkQuery::default()).await?;
    assert!(
        log.entries
            .iter()
            .any(|entry| entry.status == Some(205) && !entry.failed)
    );
    assert!(
        log.entries
            .iter()
            .any(|entry| entry.status == Some(404) && !entry.failed)
    );
    server.shutdown();
    Ok(())
}

// ============================================================================
// Shared Snapshot Query & Assertion Helpers
// ============================================================================

fn find_handle<'a>(
    nodes: &'a [SnapshotNode],
    role: &str,
    name: &str,
) -> Result<&'a str, Box<dyn Error>> {
    nodes
        .iter()
        .find(|n| n.role == role && n.name == name)
        .map(|n| n.handle.as_str())
        .ok_or_else(|| format!("expected node ({role}, \"{name}\") not found in snapshot").into())
}

async fn assert_stale_click(driver: &NativeHttpEcoDriver, hand: &HandId, handle: String) {
    let err = driver
        .act(
            hand,
            &ActRequest {
                actions: vec![ActKind::Click { handle }],
            },
        )
        .await;
    assert!(matches!(
        err,
        Err(SahasraError::ProtocolError(ref msg)) if msg.contains(STALE_ELEMENT_REF_CODE)
    ));
}

async fn assert_unsupported_controls_rejected(driver: &dyn BrowserDriver) {
    assert!(matches!(
        driver
            .start_screencast(ScreencastConfig::grid_preset())
            .await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver.stop_screencast().await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver
            .dispatch_pointer_input(PointerInputEvent::down(10.0, 20.0, MouseButton::Left))
            .await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver
            .dispatch_key_input(KeyInputEvent::key_down("Enter"))
            .await,
        Err(SahasraError::ProtocolError(_))
    ));
}

fn expected_docs_interactive() -> Vec<(&'static str, &'static str)> {
    vec![
        ("searchbox", "Search documentation"),
        ("button", "Toggle contrast theme"),
        ("link", "Overview"),
        ("link", "BrowserDriver Trait"),
        ("link", "Compact AXTree & Handles"),
        ("link", "RAM Budget Governor"),
        ("link", "Proxy Enclave Layers"),
        ("link", "Verification Gates"),
        ("link", "Open Interactive SPA Fixture"),
        ("link", "Open Checkout Flow Fixture"),
        ("button", "Copy BrowserDriver snippet"),
        ("button", "Copy Snapshot protocol snippet"),
        ("button", "Copy Governor config snippet"),
        ("button", "Mark page helpful"),
        ("link", "Previous: Quickstart Guide"),
        ("link", "Next: Swarm Scheduling & MCP"),
    ]
}

fn expected_spa_filtered_interactive() -> Vec<(&'static str, &'static str)> {
    vec![
        ("button", "Increment Counter"),
        ("button", "Launch New Hand"),
        ("searchbox", "Filter hands"),
        ("combobox", "Status filter"),
        ("checkbox", "Only supervised hands"),
        ("button", "Refresh Fleet"),
        ("link", "Clear filters"),
        ("button", "Sort by Hand"),
        ("button", "Sort by Engine"),
        ("button", "Sort by RSS"),
        ("checkbox", "Select hand-03"),
        ("button", "Observe hand-03"),
        ("button", "Resume hand-03"),
        ("checkbox", "Select hand-07"),
        ("button", "Observe hand-07"),
        ("button", "Resume hand-07"),
    ]
}

fn expected_checkout_mfa_interactive() -> Vec<(&'static str, &'static str)> {
    vec![
        ("link", "Step 1: Sign In"),
        ("link", "Step 2: MFA Verification"),
        ("link", "Step 3: Review & Pay"),
        ("textbox", "Promo code"),
        ("textbox", "One-time MFA code"),
        ("checkbox", "Trust this enclave for 30 days"),
        ("link", "Back to Docs"),
        ("button", "Cancel Order"),
        ("button", "Confirm MFA Checkout"),
    ]
}

fn expected_stress_interactive() -> Vec<(String, String)> {
    let mut expected = vec![
        ("link".to_owned(), "Back to Docs".to_owned()),
        ("link".to_owned(), "Open SPA Console".to_owned()),
    ];
    for cluster in 1..=12usize {
        expected.push((
            "checkbox".to_owned(),
            format!("Enable cluster {cluster} worker"),
        ));
        expected.push((
            "textbox".to_owned(),
            format!("Cluster {cluster} concurrency limit"),
        ));
        expected.push((
            "button".to_owned(),
            format!("Dispatch cluster {cluster} batch"),
        ));
    }
    expected
}

// ============================================================================
// Scenario (a): Cold-Start Latency, Memory Footprint, Capabilities & Guards
// ============================================================================

#[tokio::test]
async fn native_eco_cold_start_capabilities_and_unsupported_controls() -> TestResult {
    let server = FixtureServer::start().await?;
    let docs_url = server.url("/docs");
    let hand = HandId::new("eco1");

    let start = Instant::now();
    let driver = NativeHttpEcoDriver::new();
    let nav = driver.navigate(&docs_url).await?;
    let snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let elapsed = start.elapsed();

    println!(
        "NATIVE_ECO_COLD_START_MS={:.3} (budget < {COLD_START_BUDGET_MS}ms, nodes={})",
        elapsed.as_secs_f64() * 1000.0,
        snap.nodes.len()
    );
    assert!(
        elapsed.as_millis() < COLD_START_BUDGET_MS,
        "cold create + navigate(/docs) + snapshot took {}ms, expected < {COLD_START_BUDGET_MS}ms",
        elapsed.as_millis()
    );

    assert_eq!(driver.memory_rss_mb(), Some(2));
    assert_eq!(driver.config(), &NativeHttpEcoConfig::default());

    let caps = driver.capabilities();
    assert_eq!(caps.engine, BrowserEngine::NativeHttpEco);
    assert_eq!(caps.license, "Apache-2.0");
    assert!(!caps.supports_js);
    assert!(!caps.supports_screencast);
    assert!(!caps.supports_input_dispatch);
    assert!(!caps.supports_zero_restart_takeover);
    assert!(caps.supports_cookies_storage);

    assert_eq!(nav.url, docs_url);
    assert_eq!(nav.http_status, Some(200));
    assert_eq!(
        nav.title,
        "Sahasra Runtime Architecture & Protocol Reference"
    );
    assert_eq!(driver.current_url().await?, docs_url);
    assert_eq!(driver.title().await?, nav.title);
    assert_eq!(snap.rev, 1);

    assert!(!snap.text.contains("SCRIPT_LEAK_SENTINEL"));
    assert!(!snap.text.contains("decorative-svg-sentinel"));
    assert!(!snap.text.contains("Hidden Docs Sentinel"));
    assert!(!snap.text.contains("box-sizing: border-box"));

    assert_unsupported_controls_rejected(&driver).await;

    driver.close().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// Scenario (b): Cookie Jar, 302 Redirect Set-Cookie & Fresh-Driver Round-Trip
// ============================================================================

async fn assert_status_echoes_both_cookies(
    driver: &NativeHttpEcoDriver,
    hand_label: &str,
) -> TestResult {
    let snap = driver
        .snapshot(&HandId::new(hand_label), &SnapshotRequest::default())
        .await?;
    assert!(
        snap.nodes.iter().any(|n| n.role == "status"
            && n.name.contains("sid=eco_mfa_token")
            && n.name.contains("hop=redirected")),
        "expected status node to echo both cookies, got:\n{}",
        snap.text
    );
    Ok(())
}

#[tokio::test]
async fn native_eco_cookie_jar_redirect_and_roundtrip_across_fresh_driver() -> TestResult {
    let server = FixtureServer::start().await?;
    let mfa_url = server.url("/checkout?step=mfa");
    let redirect_url = server.url("/redirect-login");
    let docs_url = server.url("/docs");
    let hand = HandId::new("eco2");

    let driver = NativeHttpEcoDriver::new();

    // First visit sets sid=eco_mfa_token; second visit transmits it back.
    assert_eq!(driver.navigate(&mfa_url).await?.http_status, Some(200));
    let first_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(
        first_snap
            .nodes
            .iter()
            .any(|n| n.role == "status" && n.name == "Cookie: none")
    );

    driver.navigate(&mfa_url).await?;
    let second_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(
        second_snap
            .nodes
            .iter()
            .any(|n| n.role == "status" && n.name.contains("sid=eco_mfa_token"))
    );

    // 302 redirect captures hop=redirected and sends both cookies to /docs.
    let redir_nav = driver.navigate(&redirect_url).await?;
    assert_eq!(redir_nav.url, docs_url);
    assert_eq!(redir_nav.http_status, Some(200));
    assert_status_echoes_both_cookies(&driver, "eco2").await?;

    let exported_cookies = driver.export_cookies().await?;
    assert!(
        exported_cookies
            .iter()
            .any(|c| c.name == "sid" && c.value == "eco_mfa_token" && c.http_only && c.path == "/")
    );
    assert!(
        exported_cookies
            .iter()
            .any(|c| c.name == "hop" && c.value == "redirected" && c.path == "/")
    );

    // Round-trip cookies via export_cookies -> import_cookies onto a fresh driver.
    let cookie_clone = NativeHttpEcoDriver::new();
    cookie_clone.import_cookies(&exported_cookies).await?;
    cookie_clone.navigate(&mfa_url).await?;
    assert_status_echoes_both_cookies(&cookie_clone, "eco2b").await?;

    // Round-trip full StorageSnapshot onto a third fresh driver.
    driver.navigate(&mfa_url).await?;
    driver.set_local_storage_item("mfa_session", "ok").await?;
    let exported_storage = driver.export_storage().await?;
    assert_eq!(exported_storage.url, mfa_url);

    let restored = NativeHttpEcoDriver::new();
    restored.import_storage(&exported_storage).await?;
    assert_eq!(restored.current_url().await?, mfa_url);
    assert_eq!(
        restored.get_local_storage_item("mfa_session").await?,
        Some("ok".to_owned())
    );
    assert_status_echoes_both_cookies(&restored, "eco2c").await?;

    let recorded = server.recorded_requests().await;
    let docs_req = recorded
        .iter()
        .find(|r| r.target == "/docs")
        .ok_or("expected server to record /docs request after 302 redirect")?;
    let docs_cookie = docs_req.cookie_header.as_deref().unwrap_or_default();
    assert!(docs_cookie.contains("hop=redirected"));
    assert!(docs_cookie.contains("sid=eco_mfa_token"));

    driver.close().await?;
    cookie_clone.close().await?;
    restored.close().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// Scenario (c): ActKind Type/Click Form Mutation, Links, POST Submit & Diffs
// ============================================================================

async fn verify_spa_select_and_checkbox_diff(
    driver: &NativeHttpEcoDriver,
    hand: &HandId,
    spa_url: &str,
) -> TestResult {
    let docs_snap = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    let spa_link =
        find_handle(&docs_snap.nodes, "link", "Open Interactive SPA Fixture")?.to_owned();
    driver
        .act(
            hand,
            &ActRequest {
                actions: vec![ActKind::Click { handle: spa_link }],
            },
        )
        .await?;
    assert_eq!(driver.current_url().await?, spa_url);

    let spa_snap = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    assert!(!spa_snap.text.contains("Confirm Launch"));

    let select_handle = find_handle(&spa_snap.nodes, "combobox", "Status filter")?.to_owned();
    let row_cb = find_handle(&spa_snap.nodes, "checkbox", "Select hand-03")?.to_owned();
    driver
        .act(
            hand,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: select_handle.clone(),
                        text: "Running".to_owned(),
                        submit: false,
                    },
                    ActKind::Click {
                        handle: row_cb.clone(),
                    },
                ],
            },
        )
        .await?;

    let spa_diff = driver
        .snapshot(
            hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(spa_snap.rev),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        )
        .await?;
    assert!(spa_diff.changed);
    assert!(spa_diff.text.contains(&format!(
        "~ {select_handle} combobox \"Status filter\" value=\"running\""
    )));
    assert!(spa_diff.text.contains(&format!(
        "~ {row_cb} checkbox \"Select hand-03\" value=\"true\""
    )));
    Ok(())
}

async fn verify_checkout_post_and_link_return(
    driver: &NativeHttpEcoDriver,
    server: &FixtureServer,
    hand: &HandId,
    submit_handle: String,
    confirm_url: &str,
    docs_url: &str,
) -> TestResult {
    let submit_res = driver
        .act(
            hand,
            &ActRequest {
                actions: vec![ActKind::Click {
                    handle: submit_handle,
                }],
            },
        )
        .await?;
    assert_eq!(submit_res.applied, 1);
    assert_eq!(submit_res.url, confirm_url);

    let confirm_snap = driver.snapshot(hand, &SnapshotRequest::default()).await?;
    assert_eq!(confirm_snap.title, "Checkout Confirmed — Sahasra");
    assert!(confirm_snap.nodes.iter().any(|n| n.role == "status"
        && n.name.contains("promo=SAVE10")
        && n.name.contains("totp=482910")
        && n.name.contains("trust=yes")
        && n.name.contains("flow=mfa_checkout")
        && n.name.contains("sid=eco_mfa_token")));

    let recorded = server.recorded_requests().await;
    let post_req = recorded
        .iter()
        .find(|r| r.method == "POST" && r.target == "/checkout/confirm")
        .ok_or("expected server to record POST /checkout/confirm")?;
    assert!(post_req.body.contains("promo=SAVE10"));
    assert!(post_req.body.contains("trust=yes"));
    assert!(post_req.body.contains("flow=mfa_checkout"));

    let return_docs = find_handle(&confirm_snap.nodes, "link", "Return to Docs")?.to_owned();
    driver
        .act(
            hand,
            &ActRequest {
                actions: vec![ActKind::Click {
                    handle: return_docs,
                }],
            },
        )
        .await?;
    assert_eq!(driver.current_url().await?, docs_url);
    Ok(())
}

#[tokio::test]
async fn native_eco_act_form_mutation_checkbox_link_submit_and_delta_diff() -> TestResult {
    let server = FixtureServer::start().await?;
    let mfa_url = server.url("/checkout?step=mfa");
    let confirm_url = server.url("/checkout/confirm");
    let docs_url = server.url("/docs");
    let spa_url = server.url("/spa?state=filtered");
    let hand = HandId::new("eco3");

    let driver = NativeHttpEcoDriver::new();
    driver.navigate(&mfa_url).await?;

    let snap1 = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert_eq!(snap1.rev, 1);
    for (role, name) in expected_checkout_mfa_interactive() {
        let _ = find_handle(&snap1.nodes, role, name)?;
    }

    let promo_handle = find_handle(&snap1.nodes, "textbox", "Promo code")?.to_owned();
    let trust_handle =
        find_handle(&snap1.nodes, "checkbox", "Trust this enclave for 30 days")?.to_owned();
    let submit_handle = find_handle(&snap1.nodes, "button", "Confirm MFA Checkout")?.to_owned();

    let act_mutate = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![
                    ActKind::Type {
                        handle: promo_handle.clone(),
                        text: "SAVE10".to_owned(),
                        submit: false,
                    },
                    ActKind::Click {
                        handle: trust_handle.clone(),
                    },
                    ActKind::WaitMs { ms: 0 },
                ],
            },
        )
        .await?;
    assert_eq!(act_mutate.applied, 3);

    let diff = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(1),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        )
        .await?;
    assert!(diff.changed);
    assert_eq!(diff.rev, 2);
    assert_eq!(diff.nodes.len(), 2);
    assert!(diff.removed_handles.is_empty());
    assert!(diff.text.contains(&format!(
        "~ {promo_handle} textbox \"Promo code\" value=\"SAVE10\""
    )));
    assert!(diff.text.contains(&format!(
        "~ {trust_handle} checkbox \"Trust this enclave for 30 days\" value=\"true\""
    )));

    let no_change = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(2),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        )
        .await?;
    assert!(!no_change.changed);
    assert!(no_change.text.is_empty());

    verify_checkout_post_and_link_return(
        &driver,
        &server,
        &hand,
        submit_handle,
        &confirm_url,
        &docs_url,
    )
    .await?;
    verify_spa_select_and_checkbox_diff(&driver, &hand, &spa_url).await?;

    driver.close().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// Scenario (d): Per-Origin localStorage Persistence Across Restarts & Isolation
// ============================================================================

#[tokio::test]
async fn native_eco_local_storage_per_origin_persistence_and_isolation() -> TestResult {
    let origin_a = FixtureServer::start().await?;
    let origin_b = FixtureServer::start().await?;
    assert_ne!(origin_a.base_url, origin_b.base_url);

    let url_a = origin_a.url("/docs");
    let url_b = origin_b.url("/docs");
    let hand = HandId::new("eco4");

    let driver1 = NativeHttpEcoDriver::new();
    driver1.navigate(&url_a).await?;
    driver1.set_local_storage_item("theme", "dark").await?;
    driver1
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::Eval {
                    expression: "localStorage.setItem('enclave_token', 'origin_a_secret')"
                        .to_owned(),
                }],
            },
        )
        .await?;
    driver1.set_session_storage_item("tab_seq", "1").await?;
    let session_a = driver1.export_session_storage().await?;
    assert_eq!(session_a.get("tab_seq").map(String::as_str), Some("1"));

    // Distinct Origin B must be isolated from Origin A.
    driver1.navigate(&url_b).await?;
    assert_eq!(driver1.get_local_storage_item("theme").await?, None);
    assert_eq!(driver1.get_local_storage_item("enclave_token").await?, None);
    assert_eq!(driver1.get_session_storage_item("tab_seq").await?, None);

    driver1.set_local_storage_item("theme", "light").await?;
    driver1.set_local_storage_item("b_only", "42").await?;
    let exported_b = driver1.export_storage().await?;
    assert!(!exported_b.local_storage.contains_key("enclave_token"));

    driver1.navigate(&url_a).await?;
    assert_eq!(driver1.get_local_storage_item("b_only").await?, None);
    let exported_a = driver1.export_storage().await?;
    driver1.close().await?;

    // Fresh driver (restart): import both origins and verify persistence + isolation.
    let driver2 = NativeHttpEcoDriver::new();
    driver2.import_storage(&exported_a).await?;
    driver2.import_session_storage(&session_a).await?;
    assert_eq!(
        driver2.get_local_storage_item("theme").await?,
        Some("dark".to_owned())
    );
    assert_eq!(
        driver2.get_local_storage_item("enclave_token").await?,
        Some("origin_a_secret".to_owned())
    );
    assert_eq!(
        driver2.get_session_storage_item("tab_seq").await?,
        Some("1".to_owned())
    );

    driver2.import_storage(&exported_b).await?;
    assert_eq!(
        driver2.get_local_storage_item("theme").await?,
        Some("light".to_owned())
    );
    assert_eq!(
        driver2.get_local_storage_item("b_only").await?,
        Some("42".to_owned())
    );
    assert_eq!(driver2.get_local_storage_item("enclave_token").await?, None);

    driver2.navigate(&url_a).await?;
    assert_eq!(
        driver2.get_local_storage_item("theme").await?,
        Some("dark".to_owned())
    );
    assert_eq!(
        driver2.get_local_storage_item("enclave_token").await?,
        Some("origin_a_secret".to_owned())
    );
    assert_eq!(driver2.get_local_storage_item("b_only").await?, None);

    driver2.close().await?;
    origin_a.shutdown();
    origin_b.shutdown();
    Ok(())
}

// ============================================================================
// Scenario (e): History Navigation (go_back/go_forward/reload) & Stale Handles
// ============================================================================

#[tokio::test]
async fn native_eco_history_navigation_reload_and_stale_handle_invalidation() -> TestResult {
    let server = FixtureServer::start().await?;
    let docs_url = server.url("/docs");
    let spa_url = server.url("/spa?state=filtered");
    let mfa_url = server.url("/checkout?step=mfa");
    let hand = HandId::new("eco5");

    let driver = NativeHttpEcoDriver::new();
    driver.navigate(&docs_url).await?;
    driver.navigate(&spa_url).await?;
    driver.navigate(&mfa_url).await?;

    assert!(matches!(
        driver.go_forward().await,
        Err(SahasraError::ProtocolError(_))
    ));

    let mfa_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let stale_mfa = find_handle(&mfa_snap.nodes, "button", "Cancel Order")?.to_owned();

    assert_eq!(driver.go_back().await?.url, spa_url);
    assert_stale_click(&driver, &hand, stale_mfa).await;

    let spa_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let stale_spa = find_handle(&spa_snap.nodes, "button", "Refresh Fleet")?.to_owned();

    assert_eq!(driver.go_back().await?.url, docs_url);
    assert_stale_click(&driver, &hand, stale_spa).await;
    assert!(matches!(
        driver.go_back().await,
        Err(SahasraError::ProtocolError(_))
    ));

    assert_eq!(driver.go_forward().await?.url, spa_url);
    let spa_snap_2 = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let pre_reload = find_handle(&spa_snap_2.nodes, "button", "Refresh Fleet")?.to_owned();

    let spa_hits_before = server
        .recorded_requests()
        .await
        .iter()
        .filter(|r| r.target == "/spa?state=filtered")
        .count();

    let reloaded = driver.reload().await?;
    assert_eq!(reloaded.url, spa_url);
    assert_eq!(reloaded.http_status, Some(200));

    let spa_hits_after = server
        .recorded_requests()
        .await
        .iter()
        .filter(|r| r.target == "/spa?state=filtered")
        .count();
    assert_eq!(spa_hits_after, spa_hits_before + 1);
    assert_stale_click(&driver, &hand, pre_reload).await;

    let fresh_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let fresh_btn = find_handle(&fresh_snap.nodes, "button", "Refresh Fleet")?.to_owned();
    let ok_click = driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::Click { handle: fresh_btn }],
            },
        )
        .await?;
    assert_eq!(ok_click.applied, 1);

    driver.close().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// Scenario (f): Raw HTML Token Reduction >= 90% & 100% Interactive Recall
// ============================================================================

#[derive(Debug)]
struct PageCompressionMetrics {
    path: &'static str,
    raw_html_bytes: usize,
    raw_html_tokens: usize,
    compact_bytes: usize,
    compact_tokens: usize,
    kept_nodes: usize,
    interactive_recalled: usize,
    interactive_expected: usize,
    token_reduction_pct: f64,
    byte_reduction_pct: f64,
}

async fn measure_page_compression(
    driver: &NativeHttpEcoDriver,
    server: &FixtureServer,
    hand_label: &str,
    path: &'static str,
    raw_html: &str,
    expected_interactive: &[(String, String)],
) -> Result<PageCompressionMetrics, Box<dyn Error>> {
    let hand = HandId::new(hand_label);
    let nav = driver.navigate(&server.url(path)).await?;
    assert_eq!(nav.http_status, Some(200));

    let snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let actual_pairs: HashSet<(String, String)> = snap
        .nodes
        .iter()
        .map(|n| (n.role.clone(), n.name.clone()))
        .collect();

    let mut recalled = 0usize;
    for (role, name) in expected_interactive {
        let present = actual_pairs.contains(&(role.clone(), name.clone()));
        assert!(
            present,
            "missing expected interactive control ({role}, \"{name}\") on {path}\nSnapshot:\n{}",
            snap.text
        );
        recalled += 1;
    }

    let raw_html_tokens = estimate_tokens(raw_html);
    let compact_tokens = estimate_tokens(&snap.text);
    let token_red = reduction_pct(compact_tokens, raw_html_tokens)?;
    let byte_red = reduction_pct(snap.text.len(), raw_html.len())?;

    if token_red < MIN_PER_PAGE_TOKEN_REDUCTION_PCT {
        println!(
            "--- Below-threshold snapshot for {path} ({token_red:.2}%) ---\n{}\n---",
            snap.text
        );
    }

    Ok(PageCompressionMetrics {
        path,
        raw_html_bytes: raw_html.len(),
        raw_html_tokens,
        compact_bytes: snap.text.len(),
        compact_tokens,
        kept_nodes: snap.nodes.len(),
        interactive_recalled: recalled,
        interactive_expected: expected_interactive.len(),
        token_reduction_pct: token_red,
        byte_reduction_pct: byte_red,
    })
}

fn print_compression_summary(
    pages: &[PageCompressionMetrics],
    agg_token_red: f64,
    agg_byte_red: f64,
) {
    let total_raw_tokens: usize = pages.iter().map(|m| m.raw_html_tokens).sum();
    let total_compact_tokens: usize = pages.iter().map(|m| m.compact_tokens).sum();
    let total_recalled: usize = pages.iter().map(|m| m.interactive_recalled).sum();
    let total_expected: usize = pages.iter().map(|m| m.interactive_expected).sum();

    println!("\n=== NativeHttpEcoDriver Raw-HTML Token Reduction Gate (>= 90%) ===");
    for m in pages {
        println!(
            "{:<20} | raw_tok={:>5} | compact_tok={:>4} ({:>2} nodes) | tok_red={:>6.2}% | byte_red={:>6.2}% | recall={}/{}",
            m.path,
            m.raw_html_tokens,
            m.compact_tokens,
            m.kept_nodes,
            m.token_reduction_pct,
            m.byte_reduction_pct,
            m.interactive_recalled,
            m.interactive_expected,
        );
    }
    println!(
        "AGGREGATE            | raw_tok={total_raw_tokens:>5} | compact_tok={total_compact_tokens:>4}            | tok_red={agg_token_red:>6.2}% | byte_red={agg_byte_red:>6.2}% | recall={total_recalled}/{total_expected}"
    );
    let report = json!({
        "gate": "NATIVE-ECO-RAW-HTML-90",
        "aggregate_token_reduction_pct": (agg_token_red * 100.0).round() / 100.0,
        "aggregate_byte_reduction_pct": (agg_byte_red * 100.0).round() / 100.0,
        "interactive_recall": format!("{total_recalled}/{total_expected}"),
        "pages": pages.iter().map(|m| json!({
            "path": m.path,
            "raw_html_tokens": m.raw_html_tokens,
            "compact_tokens": m.compact_tokens,
            "kept_nodes": m.kept_nodes,
            "token_reduction_pct": (m.token_reduction_pct * 100.0).round() / 100.0,
            "byte_reduction_pct": (m.byte_reduction_pct * 100.0).round() / 100.0,
            "interactive_recall": format!("{}/{}", m.interactive_recalled, m.interactive_expected),
        })).collect::<Vec<_>>()
    });
    println!("NATIVE_ECO_COMPRESSION_JSON={report}\n");
}

#[tokio::test]
async fn native_eco_raw_html_token_reduction_gate_90pct_and_100pct_recall() -> TestResult {
    let server = FixtureServer::start().await?;
    let driver = NativeHttpEcoDriver::new();

    let to_owned_pairs = |pairs: Vec<(&str, &str)>| -> Vec<(String, String)> {
        pairs
            .into_iter()
            .map(|(r, n)| (r.to_owned(), n.to_owned()))
            .collect()
    };

    let pages = vec![
        measure_page_compression(
            &driver,
            &server,
            "h1",
            "/docs",
            &render_docs_html(None),
            &to_owned_pairs(expected_docs_interactive()),
        )
        .await?,
        measure_page_compression(
            &driver,
            &server,
            "h2",
            "/spa?state=filtered",
            &render_spa_filtered_html(),
            &to_owned_pairs(expected_spa_filtered_interactive()),
        )
        .await?,
        measure_page_compression(
            &driver,
            &server,
            "h3",
            "/checkout?step=mfa",
            &render_checkout_mfa_html(None),
            &to_owned_pairs(expected_checkout_mfa_interactive()),
        )
        .await?,
        measure_page_compression(
            &driver,
            &server,
            "h4",
            "/stress",
            &render_stress_html(),
            &expected_stress_interactive(),
        )
        .await?,
    ];

    let total_raw_tokens: usize = pages.iter().map(|m| m.raw_html_tokens).sum();
    let total_compact_tokens: usize = pages.iter().map(|m| m.compact_tokens).sum();
    let total_raw_bytes: usize = pages.iter().map(|m| m.raw_html_bytes).sum();
    let total_compact_bytes: usize = pages.iter().map(|m| m.compact_bytes).sum();
    let total_recalled: usize = pages.iter().map(|m| m.interactive_recalled).sum();
    let total_expected: usize = pages.iter().map(|m| m.interactive_expected).sum();

    let agg_token_red = reduction_pct(total_compact_tokens, total_raw_tokens)?;
    let agg_byte_red = reduction_pct(total_compact_bytes, total_raw_bytes)?;
    let mean_token_red =
        pages.iter().map(|m| m.token_reduction_pct).sum::<f64>() / count_to_f64(pages.len())?;
    print_compression_summary(&pages, agg_token_red, agg_byte_red);
    println!("MEAN_4PAGE_TOKEN_REDUCTION_PCT={mean_token_red:.2}%");

    for m in &pages {
        assert!(
            m.token_reduction_pct >= MIN_PER_PAGE_TOKEN_REDUCTION_PCT,
            "page {} token reduction {:.2}% < {MIN_PER_PAGE_TOKEN_REDUCTION_PCT:.2}% (raw={}, compact={})",
            m.path,
            m.token_reduction_pct,
            m.raw_html_tokens,
            m.compact_tokens
        );
    }
    assert!(
        agg_token_red >= MIN_RAW_HTML_TOKEN_REDUCTION_PCT,
        "aggregate token reduction {agg_token_red:.2}% < {MIN_RAW_HTML_TOKEN_REDUCTION_PCT:.2}%"
    );
    assert!(
        mean_token_red >= MIN_RAW_HTML_TOKEN_REDUCTION_PCT,
        "mean 4-page token reduction {mean_token_red:.2}% < {MIN_RAW_HTML_TOKEN_REDUCTION_PCT:.2}%"
    );
    assert_eq!(total_recalled, total_expected);

    driver.close().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// Scenario (g): about:blank, data:text/html, close() & Eco Routing Helpers
// ============================================================================

async fn assert_closed_driver_rejects_operations(driver: &NativeHttpEcoDriver, hand: &HandId) {
    assert!(driver.is_closed().await);
    assert!(matches!(
        driver.current_url().await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver.title().await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver.navigate("about:blank").await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver.snapshot(hand, &SnapshotRequest::default()).await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver.export_storage().await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver.export_cookies().await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver.reload().await,
        Err(SahasraError::ProtocolError(_))
    ));
}

fn assert_native_eco_routing_helpers() {
    assert!(AvailableEngines::native_http_eco_available());
    let empty_engines = AvailableEngines::default();
    assert!(empty_engines.native_http_eco());
    assert!(empty_engines.has_any_eco_engine());
    assert_eq!(
        empty_engines.eco_support_summary(),
        NativeEcoSupportSummary {
            native_http_eco: true,
            external_eco_binaries: false,
            lite_chromium_fallback_ready: false,
        }
    );

    assert!(EcoRoutingPolicy::native_http_eco_available());
    let policy = EcoRoutingPolicy::default();
    let enclave = EnclaveConfig::default_for("native-eco-check");
    let clean_signals = EcoPageSignals::default();

    assert!(policy.can_use_native_http_eco(&enclave, InteractionMode::Headless, &clean_signals));
    assert!(policy.can_use_native_http_eco(&enclave, InteractionMode::Observe, &clean_signals));
    assert!(!policy.can_use_native_http_eco(&enclave, InteractionMode::Takeover, &clean_signals));
    assert!(!policy.can_use_native_http_eco(
        &enclave,
        InteractionMode::Headless,
        &EcoPageSignals {
            requires_takeover: true,
            ..EcoPageSignals::default()
        }
    ));
    assert!(!policy.can_use_native_http_eco(
        &enclave,
        InteractionMode::Headless,
        &EcoPageSignals {
            heavy_spa: true,
            ..EcoPageSignals::default()
        }
    ));
    assert!(!policy.can_use_native_http_eco(
        &enclave,
        InteractionMode::Headless,
        &EcoPageSignals {
            eco_probe_failed: true,
            ..EcoPageSignals::default()
        }
    ));

    let mut req_full = EnclaveConfig::default_for("require-full");
    req_full.engine.migration_policy = MigrationPolicy::RequireFullFromStart;
    assert!(!policy.can_use_native_http_eco(&req_full, InteractionMode::Headless, &clean_signals));
}

#[tokio::test]
async fn native_eco_special_urls_close_and_eco_routing_helpers() -> TestResult {
    let custom_cfg = NativeHttpEcoConfig {
        request_timeout: Duration::from_secs(5),
        max_redirects: 3,
        max_body_bytes: 2 * 1024 * 1024,
        user_agent: "Sahasra-Verifier/0.2".to_owned(),
    };
    let driver = NativeHttpEcoDriver::with_config(custom_cfg.clone());
    assert_eq!(driver.config(), &custom_cfg);
    assert!(!driver.is_closed().await);

    let hand = HandId::new("eco7");

    // 1. about:blank
    let blank_nav = driver.navigate("about:blank").await?;
    assert_eq!(blank_nav.url, "about:blank");
    assert_eq!(blank_nav.title, "");
    assert_eq!(blank_nav.http_status, Some(200));
    let blank_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(blank_snap.nodes.is_empty());

    // 2. Percent-encoded data:text/html URL with interactive input & button.
    let data_url = "data:text/html;charset=utf-8,%3Ctitle%3EData%20Page%3C%2Ftitle%3E%3Ch1%3EInline%20Doc%3C%2Fh1%3E%3Cinput%20type%3D%22text%22%20aria-label%3D%22Quick%20note%22%20value%3D%22%22%2F%3E%3Cbutton%3ESave%3C%2Fbutton%3E";
    let data_nav = driver.navigate(data_url).await?;
    assert_eq!(data_nav.title, "Data Page");
    assert_eq!(data_nav.http_status, Some(200));
    let data_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let note_handle = find_handle(&data_snap.nodes, "textbox", "Quick note")?.to_owned();
    let _ = find_handle(&data_snap.nodes, "button", "Save")?;
    driver
        .act(
            &hand,
            &ActRequest {
                actions: vec![ActKind::Type {
                    handle: note_handle.clone(),
                    text: "offline-ok".to_owned(),
                    submit: false,
                }],
            },
        )
        .await?;
    let data_diff = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                mode: SnapshotMode::Diff,
                since_rev: Some(data_snap.rev),
                max_nodes: None,
                include_text: false,
                selector: None,
                include_iframes: false,
            },
        )
        .await?;
    assert!(data_diff.changed);
    assert!(data_diff.text.contains(&format!(
        "~ {note_handle} textbox \"Quick note\" value=\"offline-ok\""
    )));

    // 3. Base64-encoded data:text/html URL: "<title>B64</title><button>Launch</button>"
    let b64_url = "data:text/html;base64,PHRpdGxlPkI2NDwvdGl0bGU+PGJ1dHRvbj5MYXVuY2g8L2J1dHRvbj4=";
    let b64_nav = driver.navigate(b64_url).await?;
    assert_eq!(b64_nav.title, "B64");
    let b64_snap = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    let _ = find_handle(&b64_snap.nodes, "button", "Launch")?;

    // 4. Unsupported non-HTTP(S) schemes and unreachable HTTPS loopback ports return a clear ProtocolError.
    assert!(matches!(
        driver.navigate("ftp://example.com").await,
        Err(SahasraError::ProtocolError(_))
    ));
    assert!(matches!(
        driver.navigate("https://127.0.0.1:1/").await,
        Err(SahasraError::ProtocolError(_))
    ));

    // 5. close() marks closed and rejects subsequent operations.
    driver.close().await?;
    assert_closed_driver_rejects_operations(&driver, &hand).await;

    // 6. AvailableEngines & EcoRoutingPolicy native HTTP Eco helpers.
    assert_native_eco_routing_helpers();

    Ok(())
}

#[tokio::test]
async fn native_eco_snapshot_prunes_paragraphs_by_default_and_includes_them_with_include_text()
-> TestResult {
    let driver = NativeHttpEcoDriver::new();
    let hand = HandId::new("h-eco-text");
    let html_url = "data:text/html,<html><head><title>Prose Demo</title></head><body><h1>Header</h1><p>Important paragraph body.</p><button>Continue</button></body></html>";
    driver.navigate(html_url).await?;

    let compact = driver.snapshot(&hand, &SnapshotRequest::default()).await?;
    assert!(
        compact
            .nodes
            .iter()
            .any(|n| n.role == "button" && n.name == "Continue")
    );
    assert!(
        !compact
            .nodes
            .iter()
            .any(|n| n.name.contains("Important paragraph body.")),
        "default compact snapshot should prune plain <p> prose, got:\n{}",
        compact.text
    );

    let with_text = driver
        .snapshot(
            &hand,
            &SnapshotRequest {
                include_text: true,
                ..SnapshotRequest::default()
            },
        )
        .await?;
    assert!(
        with_text
            .nodes
            .iter()
            .any(|n| n.role == "paragraph" && n.name == "Important paragraph body."),
        "include_text=true should retain <p> paragraph, got:\n{}",
        with_text.text
    );

    driver.close().await?;
    Ok(())
}
