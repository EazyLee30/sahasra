/**
 * Deterministic, zero-external-network benchmark fixture pages for Sahasra.
 *
 * Provides four realistic web page classes alongside their corresponding
 * unpruned Chromium-style CDP AXTree JSON, Sahasra compact `@hN:eM` snapshot
 * text, interactive control manifests, and post-interaction Delta Diff text.
 */

export type FixturePageId =
  | 'static-docs'
  | 'interactive-spa'
  | 'auth-checkout'
  | 'high-dom-stress';

export interface FixtureInteractiveNode {
  handle: string;
  role: string;
  name: string;
  value?: string | null;
  focusable: boolean;
}

export interface FixturePage {
  id: FixturePageId;
  path: string;
  title: string;
  category: string;
  description: string;
  html: string;
  fullAxTreeJson: string;
  compactSnapshotText: string;
  interactiveNodes: readonly FixtureInteractiveNode[];
  mutatedCompactDiffText: string;
  expectedRecallHandles: readonly string[];
}

interface RawAxValue {
  type: string;
  value?: string | number | boolean;
  sources?: Array<{
    type: string;
    value?: { type: string; value: string };
    attribute?: string;
    attributeValue?: { type: string; value: string };
  }>;
}

interface RawAxProperty {
  name: string;
  value: { type: string; value: string | number | boolean };
}

interface RawAxNode {
  nodeId: string;
  ignored: boolean;
  ignoredReasons?: Array<{ name: string; value: { type: string; value: boolean | string } }>;
  role: { type: string; value: string };
  chromeRole: { type: string; value: number };
  name?: RawAxValue;
  value?: { type: string; value: string };
  properties?: RawAxProperty[];
  parentId?: string;
  childIds: string[];
  backendDOMNodeId: number;
  frameId: string;
}

interface AxStaticSection {
  role: string;
  name: string;
  textRuns: readonly string[];
  decorativeWrappers: number;
}

const ROLE_TO_CHROME_ROLE: Readonly<Record<string, number>> = {
  RootWebArea: 145,
  generic: 103,
  none: 129,
  StaticText: 158,
  InlineTextBox: 108,
  heading: 106,
  paragraph: 132,
  navigation: 128,
  main: 118,
  complementary: 84,
  banner: 74,
  contentinfo: 86,
  region: 141,
  article: 71,
  table: 162,
  row: 146,
  cell: 80,
  status: 159,
  dialog: 93,
  textbox: 171,
  searchbox: 151,
  link: 113,
  button: 78,
  combobox: 83,
  checkbox: 81,
};

function chromeRoleCode(role: string): number {
  return ROLE_TO_CHROME_ROLE[role] ?? 103;
}

function buildFullAxTreeJson(params: {
  frameId: string;
  url: string;
  title: string;
  sections: readonly AxStaticSection[];
  interactiveNodes: readonly FixtureInteractiveNode[];
}): string {
  const nodes: RawAxNode[] = [];
  let nextId = 1;
  let nextDomId = 1000;

  const allocId = (): string => String(nextId++);
  const allocDomId = (): number => nextDomId++;

  const rootId = allocId();
  const rootNode: RawAxNode = {
    nodeId: rootId,
    ignored: false,
    role: { type: 'role', value: 'RootWebArea' },
    chromeRole: { type: 'internalRole', value: chromeRoleCode('RootWebArea') },
    name: {
      type: 'computedString',
      value: params.title,
      sources: [
        {
          type: 'relatedElement',
          value: { type: 'computedString', value: params.title },
        },
      ],
    },
    properties: [
      { name: 'url', value: { type: 'string', value: params.url } },
      { name: 'focusable', value: { type: 'booleanOrUndefined', value: true } },
      { name: 'busy', value: { type: 'boolean', value: false } },
    ],
    childIds: [],
    backendDOMNodeId: allocDomId(),
    frameId: params.frameId,
  };
  nodes.push(rootNode);

  for (const section of params.sections) {
    const sectionId = allocId();
    const sectionNode: RawAxNode = {
      nodeId: sectionId,
      ignored: false,
      role: { type: 'role', value: section.role },
      chromeRole: { type: 'internalRole', value: chromeRoleCode(section.role) },
      name: {
        type: 'computedString',
        value: section.name,
        sources: [
          {
            type: 'attribute',
            attribute: 'aria-label',
            attributeValue: { type: 'string', value: section.name },
          },
        ],
      },
      properties: [
        { name: 'focusable', value: { type: 'booleanOrUndefined', value: false } },
        { name: 'live', value: { type: 'token', value: 'off' } },
      ],
      parentId: rootId,
      childIds: [],
      backendDOMNodeId: allocDomId(),
      frameId: params.frameId,
    };
    rootNode.childIds.push(sectionId);
    nodes.push(sectionNode);

    let currentParent = sectionNode;
    for (let w = 0; w < section.decorativeWrappers; w++) {
      const wrapperId = allocId();
      const isIgnored = w % 3 === 2;
      const wrapperNode: RawAxNode = {
        nodeId: wrapperId,
        ignored: isIgnored,
        ...(isIgnored
          ? {
              ignoredReasons: [
                {
                  name: 'uninteresting',
                  value: { type: 'boolean', value: true },
                },
              ],
            }
          : {}),
        role: { type: 'role', value: isIgnored ? 'none' : 'generic' },
        chromeRole: {
          type: 'internalRole',
          value: chromeRoleCode(isIgnored ? 'none' : 'generic'),
        },
        properties: [
          { name: 'focusable', value: { type: 'booleanOrUndefined', value: false } },
          { name: 'editable', value: { type: 'token', value: 'none' } },
        ],
        parentId: currentParent.nodeId,
        childIds: [],
        backendDOMNodeId: allocDomId(),
        frameId: params.frameId,
      };
      currentParent.childIds.push(wrapperId);
      nodes.push(wrapperNode);
      if (w % 4 === 0) {
        currentParent = wrapperNode;
      }
    }

    for (const run of section.textRuns) {
      const paraId = allocId();
      const staticId = allocId();
      const inlineId = allocId();

      const paraNode: RawAxNode = {
        nodeId: paraId,
        ignored: false,
        role: { type: 'role', value: 'paragraph' },
        chromeRole: { type: 'internalRole', value: chromeRoleCode('paragraph') },
        properties: [
          { name: 'focusable', value: { type: 'booleanOrUndefined', value: false } },
        ],
        parentId: currentParent.nodeId,
        childIds: [staticId],
        backendDOMNodeId: allocDomId(),
        frameId: params.frameId,
      };
      const staticNode: RawAxNode = {
        nodeId: staticId,
        ignored: false,
        role: { type: 'role', value: 'StaticText' },
        chromeRole: { type: 'internalRole', value: chromeRoleCode('StaticText') },
        name: {
          type: 'computedString',
          value: run,
          sources: [
            { type: 'contents', value: { type: 'computedString', value: run } },
          ],
        },
        parentId: paraId,
        childIds: [inlineId],
        backendDOMNodeId: allocDomId(),
        frameId: params.frameId,
      };
      const inlineNode: RawAxNode = {
        nodeId: inlineId,
        ignored: false,
        role: { type: 'role', value: 'InlineTextBox' },
        chromeRole: {
          type: 'internalRole',
          value: chromeRoleCode('InlineTextBox'),
        },
        name: { type: 'computedString', value: run },
        parentId: staticId,
        childIds: [],
        backendDOMNodeId: allocDomId(),
        frameId: params.frameId,
      };

      currentParent.childIds.push(paraId);
      nodes.push(paraNode, staticNode, inlineNode);
    }
  }

  const controlsContainerId = allocId();
  const controlsContainer: RawAxNode = {
    nodeId: controlsContainerId,
    ignored: false,
    role: { type: 'role', value: 'region' },
    chromeRole: { type: 'internalRole', value: chromeRoleCode('region') },
    name: { type: 'computedString', value: 'Interactive Controls' },
    parentId: rootId,
    childIds: [],
    backendDOMNodeId: allocDomId(),
    frameId: params.frameId,
  };
  rootNode.childIds.push(controlsContainerId);
  nodes.push(controlsContainer);

  for (const ctrl of params.interactiveNodes) {
    const slotId = allocId();
    const ctrlId = allocId();
    const labelTextId = allocId();

    const slotNode: RawAxNode = {
      nodeId: slotId,
      ignored: false,
      role: { type: 'role', value: 'generic' },
      chromeRole: { type: 'internalRole', value: chromeRoleCode('generic') },
      properties: [
        { name: 'focusable', value: { type: 'booleanOrUndefined', value: false } },
      ],
      parentId: controlsContainerId,
      childIds: [ctrlId],
      backendDOMNodeId: allocDomId(),
      frameId: params.frameId,
    };

    const properties: RawAxProperty[] = [
      {
        name: 'focusable',
        value: { type: 'booleanOrUndefined', value: ctrl.focusable },
      },
      {
        name: 'editable',
        value: {
          type: 'token',
          value: ctrl.role === 'textbox' || ctrl.role === 'searchbox' ? 'plaintext' : 'none',
        },
      },
      {
        name: 'disabled',
        value: { type: 'boolean', value: false },
      },
      {
        name: 'sahasraHandle',
        value: { type: 'string', value: ctrl.handle },
      },
    ];

    const ctrlNode: RawAxNode = {
      nodeId: ctrlId,
      ignored: false,
      role: { type: 'role', value: ctrl.role },
      chromeRole: { type: 'internalRole', value: chromeRoleCode(ctrl.role) },
      name: {
        type: 'computedString',
        value: ctrl.name,
        sources: [
          {
            type: 'attribute',
            attribute: 'aria-label',
            attributeValue: { type: 'string', value: ctrl.name },
          },
          {
            type: 'contents',
            value: { type: 'computedString', value: ctrl.name },
          },
        ],
      },
      ...(ctrl.value !== undefined && ctrl.value !== null
        ? { value: { type: 'string', value: ctrl.value } }
        : {}),
      properties,
      parentId: slotId,
      childIds: [labelTextId],
      backendDOMNodeId: allocDomId(),
      frameId: params.frameId,
    };

    const labelTextNode: RawAxNode = {
      nodeId: labelTextId,
      ignored: false,
      role: { type: 'role', value: 'StaticText' },
      chromeRole: { type: 'internalRole', value: chromeRoleCode('StaticText') },
      name: { type: 'computedString', value: ctrl.name },
      parentId: ctrlId,
      childIds: [],
      backendDOMNodeId: allocDomId(),
      frameId: params.frameId,
    };

    controlsContainer.childIds.push(slotId);
    nodes.push(slotNode, ctrlNode, labelTextNode);
  }

  return JSON.stringify({ nodes });
}

function escapeSnapshotQuoted(text: string): string {
  return text.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
}

function formatCompactSnapshot(params: {
  url: string;
  title: string;
  rev?: number;
  landmarks?: readonly string[];
  nodes: readonly FixtureInteractiveNode[];
  tagsByHandle?: Readonly<Record<string, string>>;
}): string {
  const lines: string[] = [
    `# snapshot rev=${params.rev ?? 1} url=${params.url} title="${escapeSnapshotQuoted(params.title)}"`,
  ];
  if (params.landmarks) {
    for (const landmark of params.landmarks) {
      lines.push(landmark);
    }
  }
  for (const node of params.nodes) {
    const valuePart =
      node.value !== undefined && node.value !== null
        ? ` value="${escapeSnapshotQuoted(node.value)}"`
        : '';
    const tag = params.tagsByHandle?.[node.handle];
    const tagPart = tag ? ` ${tag}` : '';
    lines.push(
      `${node.handle} ${node.role} "${escapeSnapshotQuoted(node.name)}"${valuePart}${tagPart}`,
    );
  }
  return lines.join('\n');
}

// ============================================================================
// Fixture 1: static-docs (/docs)
// ============================================================================

const STATIC_DOCS_TITLE = 'Sahasra Runtime Architecture & Protocol Reference';

const STATIC_DOCS_NODES: readonly FixtureInteractiveNode[] = [
  { handle: '@h1:e1', role: 'textbox', name: 'Search documentation', value: '', focusable: true },
  { handle: '@h1:e2', role: 'link', name: 'Overview', focusable: true },
  { handle: '@h1:e3', role: 'link', name: 'BrowserDriver Trait', focusable: true },
  { handle: '@h1:e4', role: 'link', name: 'Compact AXTree & Handles', focusable: true },
  { handle: '@h1:e5', role: 'link', name: 'RAM Budget Governor', focusable: true },
  { handle: '@h1:e6', role: 'link', name: 'Proxy Enclave Layers', focusable: true },
  { handle: '@h1:e7', role: 'link', name: 'Verification Gates', focusable: true },
  { handle: '@h1:e8', role: 'button', name: 'Toggle contrast theme', focusable: true },
  { handle: '@h1:e9', role: 'button', name: 'Copy BrowserDriver snippet', focusable: true },
  { handle: '@h1:e10', role: 'button', name: 'Copy Snapshot protocol snippet', focusable: true },
  { handle: '@h1:e11', role: 'button', name: 'Copy Governor config snippet', focusable: true },
  { handle: '@h1:e12', role: 'link', name: 'Open Interactive SPA Fixture', focusable: true },
  { handle: '@h1:e13', role: 'link', name: 'Open Checkout Flow Fixture', focusable: true },
  { handle: '@h1:e14', role: 'button', name: 'Mark page helpful', focusable: true },
  { handle: '@h1:e15', role: 'link', name: 'Previous: Quickstart Guide', focusable: true },
  { handle: '@h1:e16', role: 'link', name: 'Next: Swarm Scheduling & MCP', focusable: true },
];

const STATIC_DOCS_HTML = `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="description" content="Offline Sahasra technical documentation fixture for token compression, navigation, and static migration benchmarks." />
  <title>${STATIC_DOCS_TITLE}</title>
  <style>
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
    button:hover { border-color: var(--accent); }
    nav.pager { display: flex; justify-content: space-between; gap: 1rem; margin-top: 3rem; padding-top: 1.5rem; border-top: 1px solid var(--border); }
    nav.pager a { padding: 0.75rem 1rem; border: 1px solid var(--border); border-radius: 0.6rem; color: var(--accent); text-decoration: none; background: var(--panel); }
  </style>
</head>
<body data-fixture-id="static-docs">
  <header class="topbar" role="banner">
    <div class="brand">
      <span>SAHASRA DOCS</span>
      <span class="badge">v0.4 Reference</span>
    </div>
    <div class="search-wrap">
      <input id="doc-search" type="search" aria-label="Search documentation" placeholder="Filter sections, traits, gates..." value="" />
      <span id="doc-search-status" role="status" aria-live="polite">6 sections indexed</span>
    </div>
    <div class="topbar-actions">
      <button id="theme-toggle" type="button" aria-label="Toggle contrast theme">Toggle contrast theme</button>
    </div>
  </header>

  <div class="layout">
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
      <div class="callout" style="margin-top: 1.5rem;">
        <strong>Related Offline Fixtures</strong>
        <p style="margin: 0.4rem 0 0.6rem; font-size: 0.85rem;">Use deterministic local fixtures for reproducible BG-01 through BG-07 runs.</p>
        <div style="display: grid; gap: 0.4rem;">
          <a href="/spa">Open Interactive SPA Fixture</a>
          <a href="/checkout">Open Checkout Flow Fixture</a>
        </div>
      </div>
    </aside>

    <main class="article-shell" role="main">
      <article>
        <h1>${STATIC_DOCS_TITLE}</h1>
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
              <button type="button" class="copy-btn" data-snippet="driver" aria-label="Copy BrowserDriver snippet">Copy BrowserDriver snippet</button>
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
              <button type="button" class="copy-btn" data-snippet="snapshot" aria-label="Copy Snapshot protocol snippet">Copy Snapshot protocol snippet</button>
            </div>
            <pre><code># snapshot rev=1 url=/checkout title="Supervised Checkout"
@h3:e4 textbox "Promo code" value=""
@h3:e5 button "Apply"
@h3:e14 button "Place Order" [supervised-guard]

# diff from=1 to=2 url=/checkout
~ @h3:e4 textbox "Promo code" value="SAVE10"
+ @h3:e18 status "Discount -$10.00 applied"</code></pre>
          </div>
        </section>

        <section id="ram-governor">
          <h2>4. RAM Budget Governor</h2>
          <p>When multiple agents share one workstation, unmanaged Chromium subprocess trees quickly trigger OS memory pressure or OOM kills. The RAM Budget Governor periodically aggregates full process-tree RSS across all active browser main, renderer, GPU, and network child processes, queues excess Hand launches when memory nears <code>max_memory_mb</code>, and hibernates idle Hands to encrypted Vault checkpoints with zero residual child processes.</p>
          <div class="code-card">
            <div class="code-header">
              <span>~/.sahasra/config.toml</span>
              <button type="button" class="copy-btn" data-snippet="governor" aria-label="Copy Governor config snippet">Copy Governor config snippet</button>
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
          <div style="margin-top: 1rem;">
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
    (() => {
      const input = document.getElementById('doc-search');
      const status = document.getElementById('doc-search-status');
      const links = Array.from(document.querySelectorAll('#toc-list a'));
      if (input && status) {
        input.addEventListener('input', () => {
          const q = input.value.trim().toLowerCase();
          let visible = 0;
          for (const link of links) {
            const match = !q || (link.textContent || '').toLowerCase().includes(q);
            link.parentElement.style.display = match ? '' : 'none';
            if (match) visible += 1;
          }
          status.textContent = visible + ' matching section' + (visible === 1 ? '' : 's') + ' found';
        });
      }
      for (const btn of document.querySelectorAll('.copy-btn')) {
        btn.addEventListener('click', () => {
          btn.setAttribute('data-copied', 'true');
        });
      }
    })();
  </script>
</body>
</html>`;

const STATIC_DOCS_AX_JSON = buildFullAxTreeJson({
  frameId: 'FRAME_DOCS_01',
  url: '/docs',
  title: STATIC_DOCS_TITLE,
  sections: [
    {
      role: 'banner',
      name: 'Documentation Header',
      decorativeWrappers: 6,
      textRuns: ['SAHASRA DOCS', 'v0.4 Reference', '6 sections indexed'],
    },
    {
      role: 'navigation',
      name: 'Table of Contents Sidebar',
      decorativeWrappers: 8,
      textRuns: [
        'Table of Contents',
        'Related Offline Fixtures',
        'Use deterministic local fixtures for reproducible BG-01 through BG-07 runs.',
      ],
    },
    {
      role: 'article',
      name: STATIC_DOCS_TITLE,
      decorativeWrappers: 14,
      textRuns: [
        'Sahasra is a local-first Agent Browser Runtime and Control Plane powered by the sahasrad supervisor daemon.',
        '1. Architecture Overview — Engine Mode (eco vs full) and Interaction Mode (headless, observe, takeover) stay strictly orthogonal.',
        'Design Invariant: Policy tiers (autonomous, supervised, human_only) are enforced inside sahasrad, never delegated to prompts.',
        '2. BrowserDriver Trait — isolates Chromium CDP and lightweight Eco engines behind async navigation, snapshot, act, and checkpoint APIs.',
        '3. Compact AXTree & Short Handles — prunes decorative wrappers and emits revision-pinned @hN:eM snapshots and incremental Delta Diffs.',
        '4. RAM Budget Governor — aggregates full process-tree RSS, queues excess launches, and hibernates idle Hands with zero child residual.',
        '5. Proxy Enclave Layers — L1 loopback fail-closed multiplexing, L2 remote DNS/WebRTC/audit, L3 NetNS/container zero-escape.',
        '6. Verification Gates — BG-01 through BG-07 with warmup, P50/P95/P99 percentiles, and Section 4.1 Iron Rule discipline.',
      ],
    },
  ],
  interactiveNodes: STATIC_DOCS_NODES,
});

const STATIC_DOCS_COMPACT = formatCompactSnapshot({
  url: '/docs',
  title: STATIC_DOCS_TITLE,
  rev: 1,
  nodes: STATIC_DOCS_NODES,
});

const STATIC_DOCS_DIFF = [
  '# diff from=1 to=2 url=/docs',
  '~ @h1:e1 textbox "Search documentation" value="governor"',
  '+ @h1:e17 status "1 matching section found"',
].join('\n');

// ============================================================================
// Fixture 2: interactive-spa (/spa, supports ?state=filtered)
// ============================================================================

const SPA_TITLE = 'Sahasra Swarm Fleet Console';
export const B5_STATIC_FILTERED_SPA_PATH = '/b5/spa-filtered';
export const B5_STATIC_FILTERED_SPA_TITLE = 'B5 Filtered Fleet';

interface SpaHandRow {
  id: string;
  enclave: string;
  engine: 'full' | 'eco';
  status: 'running' | 'paused' | 'hibernated';
  rssMb: number;
  targetPath: string;
  observeHandle: string;
  actionHandle: string;
  actionLabel: string;
}

const SPA_ROWS: readonly SpaHandRow[] = [
  { id: 'hand-01', enclave: 'research', engine: 'eco', status: 'running', rssMb: 48, targetPath: '/docs', observeHandle: '@h2:e9', actionHandle: '@h2:e10', actionLabel: 'Takeover hand-01' },
  { id: 'hand-02', enclave: 'qa-grid', engine: 'full', status: 'running', rssMb: 186, targetPath: '/spa', observeHandle: '@h2:e11', actionHandle: '@h2:e12', actionLabel: 'Takeover hand-02' },
  { id: 'hand-03', enclave: 'billing', engine: 'full', status: 'paused', rssMb: 214, targetPath: '/checkout?step=confirm', observeHandle: '@h2:e13', actionHandle: '@h2:e14', actionLabel: 'Resume hand-03' },
  { id: 'hand-04', enclave: 'crawler', engine: 'eco', status: 'hibernated', rssMb: 0, targetPath: '/docs#ram-governor', observeHandle: '@h2:e15', actionHandle: '@h2:e16', actionLabel: 'Wake hand-04' },
  { id: 'hand-05', enclave: 'research', engine: 'eco', status: 'running', rssMb: 52, targetPath: '/stress', observeHandle: '@h2:e17', actionHandle: '@h2:e18', actionLabel: 'Takeover hand-05' },
  { id: 'hand-06', enclave: 'ops-eu', engine: 'full', status: 'running', rssMb: 198, targetPath: '/spa?state=filtered', observeHandle: '@h2:e19', actionHandle: '@h2:e20', actionLabel: 'Takeover hand-06' },
  { id: 'hand-07', enclave: 'billing', engine: 'full', status: 'paused', rssMb: 205, targetPath: '/checkout?step=mfa', observeHandle: '@h2:e21', actionHandle: '@h2:e22', actionLabel: 'Resume hand-07' },
  { id: 'hand-08', enclave: 'archive', engine: 'eco', status: 'hibernated', rssMb: 0, targetPath: '/docs#proxy-enclave', observeHandle: '@h2:e23', actionHandle: '@h2:e24', actionLabel: 'Wake hand-08' },
];

const SPA_NODES: readonly FixtureInteractiveNode[] = [
  { handle: '@h2:e1', role: 'textbox', name: 'Filter hands', value: '', focusable: true },
  { handle: '@h2:e2', role: 'combobox', name: 'Status filter', value: 'all', focusable: true },
  { handle: '@h2:e3', role: 'button', name: 'Sort by Hand', focusable: true },
  { handle: '@h2:e4', role: 'button', name: 'Sort by Engine', focusable: true },
  { handle: '@h2:e5', role: 'button', name: 'Sort by RSS', focusable: true },
  { handle: '@h2:e6', role: 'button', name: 'Launch New Hand', focusable: true },
  { handle: '@h2:e7', role: 'button', name: 'Increment Counter', focusable: true },
  { handle: '@h2:e8', role: 'button', name: 'Refresh Fleet', focusable: true },
  ...SPA_ROWS.flatMap<FixtureInteractiveNode>((row) => [
    { handle: row.observeHandle, role: 'button', name: `Observe ${row.id}`, focusable: true },
    { handle: row.actionHandle, role: 'button', name: row.actionLabel, focusable: true },
  ]),
];

export function renderSpaStateHtml(state: string, title = SPA_TITLE): string {
  const normalized = state.trim().toLowerCase();
  const isFiltered = normalized === 'filtered';
  const queryValue = isFiltered ? 'checkout' : '';
  const statusValue: 'all' | 'running' | 'paused' | 'hibernated' = isFiltered
    ? 'paused'
    : 'all';
  const visibleRows = isFiltered
    ? SPA_ROWS.filter(
        (row) => row.status === 'paused' && row.targetPath.includes('checkout'),
      )
    : SPA_ROWS;
  const counterLabel = isFiltered
    ? `Showing ${visibleRows.length} of ${SPA_ROWS.length} hands (filtered)`
    : `Showing ${visibleRows.length} of ${SPA_ROWS.length} hands`;

  const rowMarkup = visibleRows
    .map(
      (row) => `          <tr data-hand-id="${row.id}" data-status="${row.status}" data-engine="${row.engine}" data-rss="${row.rssMb}">
            <td><code>${row.id}</code></td>
            <td><span class="chip">${row.enclave}</span></td>
            <td><span class="engine-pill engine-${row.engine}">${row.engine}</span></td>
            <td><span class="status-pill status-${row.status}">${row.status}</span></td>
            <td class="num">${row.rssMb} MiB</td>
            <td><code>${row.targetPath}</code></td>
            <td class="row-actions">
              <button type="button" data-action="observe" data-hand="${row.id}" aria-label="Observe ${row.id}">Observe</button>
              <button type="button" data-action="primary" data-hand="${row.id}" aria-label="${row.actionLabel}">${row.actionLabel}</button>
            </td>
          </tr>`,
    )
    .join('\n');

  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="description" content="Offline interactive SPA fleet console with search filtering, status select, sortable columns, row actions, modal dialog, and live counter." />
  <title>${title}${isFiltered ? ' (Filtered)' : ''}</title>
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
<body data-fixture-id="interactive-spa" data-spa-state="${isFiltered ? 'filtered' : 'default'}">
  <div class="shell">
    <header class="header">
      <div>
        <h1>${title}</h1>
        <p class="subtitle">Deterministic multi-hand control deck fixture for SPA routing, table sorting, live counters, and Delta Diff benchmarks.</p>
      </div>
      <div style="display: flex; align-items: center; gap: 0.65rem;">
        <span id="live-counter" role="status" aria-live="polite" data-count="0">Live events: 0</span>
        <button id="increment-counter" type="button" aria-label="Increment Counter">Increment Counter</button>
        <button id="open-launch-modal" class="primary" type="button" aria-label="Launch New Hand">Launch New Hand</button>
      </div>
    </header>

    <section class="kpis" aria-label="Fleet summary metrics">
      <div class="kpi-card"><div class="kpi-label">Visible Hands</div><div class="kpi-value" id="kpi-visible">${visibleRows.length}</div></div>
      <div class="kpi-card"><div class="kpi-label">Paused / Supervised</div><div class="kpi-value">2</div></div>
      <div class="kpi-card"><div class="kpi-label">Hibernated Residual</div><div class="kpi-value">0 MiB</div></div>
      <div class="kpi-card"><div class="kpi-label">RAM Budget Ceiling</div><div class="kpi-value">4096 MiB</div></div>
    </section>

    <section class="toolbar" aria-label="Fleet table filters">
      <input id="hand-search" type="search" aria-label="Filter hands" placeholder="Filter by hand id, enclave, or route..." value="${queryValue}" />
      <select id="status-filter" aria-label="Status filter">
        <option value="all"${statusValue === 'all' ? ' selected' : ''}>All statuses</option>
        <option value="running">Running</option>
        <option value="paused"${statusValue === 'paused' ? ' selected' : ''}>Paused</option>
        <option value="hibernated">Hibernated</option>
      </select>
      <button id="refresh-fleet" type="button" aria-label="Refresh Fleet">Refresh Fleet</button>
      <span id="table-status" role="status" aria-live="polite">${counterLabel}</span>
    </section>

${isFiltered ? `    <div class="filter-banner" role="status" data-filter-active="true">
      <span>Filtered view active: <strong>status=paused</strong>, <strong>query=checkout</strong></span>
      <a href="/spa" style="color: #fbbf24; font-weight: 600;">Clear filters</a>
    </div>` : ''}

    <main class="table-wrap">
      <table id="fleet-table" aria-label="Active Swarm Hands">
        <thead>
          <tr>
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
${rowMarkup}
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
        // Both engine names match four rows. Echo the actual filter so a
        // comparison can tell which operation produced the visible count.
        if (statusEl) statusEl.textContent = 'Showing ' + visible + ' of ' + rows.length + ' hands' +
          (search?.value ? ' (filter=' + search.value + ')' : '');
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
</html>`;
}

const SPA_HTML = renderSpaStateHtml('default');

const SPA_AX_JSON = buildFullAxTreeJson({
  frameId: 'FRAME_SPA_02',
  url: '/spa',
  title: SPA_TITLE,
  sections: [
    {
      role: 'banner',
      name: 'Fleet Console Header',
      decorativeWrappers: 8,
      textRuns: [
        SPA_TITLE,
        'Deterministic multi-hand control deck fixture for SPA routing, table sorting, live counters, and Delta Diff benchmarks.',
        'Live events: 0',
      ],
    },
    {
      role: 'region',
      name: 'Fleet summary metrics',
      decorativeWrappers: 12,
      textRuns: [
        'Visible Hands: 8',
        'Paused / Supervised: 2',
        'Hibernated Residual: 0 MiB',
        'RAM Budget Ceiling: 4096 MiB',
      ],
    },
    {
      role: 'table',
      name: 'Active Swarm Hands',
      decorativeWrappers: 24,
      textRuns: SPA_ROWS.map(
        (r) =>
          `${r.id} | enclave=${r.enclave} | engine=${r.engine} | status=${r.status} | rss=${r.rssMb} MiB | route=${r.targetPath}`,
      ),
    },
  ],
  interactiveNodes: SPA_NODES,
});

const SPA_COMPACT = formatCompactSnapshot({
  url: '/spa',
  title: SPA_TITLE,
  rev: 1,
  nodes: SPA_NODES,
});

const SPA_DIFF = [
  '# diff from=1 to=2 url=/spa?state=filtered',
  '~ @h2:e1 textbox "Filter hands" value="checkout"',
  '~ @h2:e2 combobox "Status filter" value="paused"',
  '+ @h2:e25 status "Showing 2 of 8 hands"',
  '- @h2:e9',
  '- @h2:e11',
].join('\n');

// ============================================================================
// Fixture 3: auth-checkout (/checkout, supports ?step=auth|mfa|confirm)
// ============================================================================

const CHECKOUT_TITLE = 'Sahasra Enclave Supervised Checkout & Auth Flow';

const CHECKOUT_NODES: readonly FixtureInteractiveNode[] = [
  { handle: '@h3:e1', role: 'link', name: 'Step 1: Sign In', focusable: true },
  { handle: '@h3:e2', role: 'link', name: 'Step 2: MFA Verification', focusable: true },
  { handle: '@h3:e3', role: 'link', name: 'Step 3: Review & Pay', focusable: true },
  { handle: '@h3:e4', role: 'textbox', name: 'Promo code', value: '', focusable: true },
  { handle: '@h3:e5', role: 'button', name: 'Apply', focusable: true },
  { handle: '@h3:e6', role: 'textbox', name: 'Account email', value: 'ops@enclave.local', focusable: true },
  { handle: '@h3:e7', role: 'textbox', name: 'One-time MFA code', value: '482910', focusable: true },
  { handle: '@h3:e8', role: 'textbox', name: 'Billing reference', value: 'PO-2026-SAHASRA', focusable: true },
  { handle: '@h3:e9', role: 'combobox', name: 'License tier', value: 'pro-local', focusable: true },
  { handle: '@h3:e10', role: 'checkbox', name: 'Bind license to work enclave', focusable: true },
  { handle: '@h3:e11', role: 'checkbox', name: 'Accept checkout supervision policy', focusable: true },
  { handle: '@h3:e12', role: 'button', name: 'Request Human Takeover', focusable: true },
  { handle: '@h3:e13', role: 'button', name: 'Cancel Order', focusable: true },
  { handle: '@h3:e14', role: 'button', name: 'Place Order', focusable: true },
];

export function renderCheckoutStepHtml(step: string): string {
  const normalized = step.trim().toLowerCase();
  const activeStep: 'auth' | 'mfa' | 'confirm' =
    normalized === 'auth'
      ? 'auth'
      : normalized === 'mfa'
        ? 'mfa'
        : 'confirm';

  const stepHeadline =
    activeStep === 'auth'
      ? 'Step 1: Enclave Sign In'
      : activeStep === 'mfa'
        ? 'Step 2: Multi-Factor Verification (TOTP)'
        : 'Step 3: Supervised Order Confirmation';

  const stepContent =
    activeStep === 'auth'
      ? `      <section class="panel" aria-label="Enclave Sign In Form">
        <h2>${stepHeadline}</h2>
        <p class="muted">Authenticate into the isolated billing enclave before proceeding to MFA verification and supervised order approval.</p>
        <form id="auth-form" action="/checkout?step=mfa" method="get" class="form-grid">
          <input type="hidden" name="step" value="mfa" />
          <label class="field">
            <span>Account email</span>
            <input id="auth-email" type="email" name="email" aria-label="Account email" value="ops@enclave.local" autocomplete="username" />
          </label>
          <label class="field">
            <span>Password</span>
            <input id="auth-password" type="password" name="password" aria-label="Password" value="" placeholder="Enter enclave passphrase" autocomplete="current-password" />
          </label>
          <label class="checkbox-row">
            <input id="remember-enclave" type="checkbox" checked aria-label="Keep session cookie inside billing enclave" />
            <span>Keep HttpOnly session cookie scoped to <code>billing</code> enclave</span>
          </label>
          <div class="actions-row">
            <button type="submit" class="primary" aria-label="Sign In and Continue to MFA">Sign In &amp; Continue to MFA</button>
            <a class="btn-link" href="/checkout?step=mfa">Skip to MFA Step</a>
          </div>
        </form>
      </section>`
      : activeStep === 'mfa'
        ? `      <section class="panel" aria-label="MFA Verification Form">
        <h2>${stepHeadline}</h2>
        <p class="muted">Enter the 6-digit TOTP verification code from the enclave Vault authenticator. Supervised policies pause autonomous agents here until human approval or Vault template injection completes.</p>
        <form id="mfa-form" action="/checkout?step=confirm" method="get" class="form-grid">
          <input type="hidden" name="step" value="confirm" />
          <label class="field">
            <span>One-time MFA code</span>
            <input id="mfa-code" type="text" inputmode="numeric" maxlength="6" name="totp" aria-label="One-time MFA code" value="" placeholder="6-digit TOTP code" />
          </label>
          <label class="checkbox-row">
            <input id="trust-enclave" type="checkbox" aria-label="Trust this enclave for 30 days" />
            <span>Trust this enclave session for 30 days</span>
          </label>
          <div class="actions-row">
            <a class="btn-link" href="/checkout?step=auth">Back to Sign In</a>
            <button type="button" id="resend-totp" aria-label="Resend verification code">Resend verification code</button>
            <button type="submit" class="primary" aria-label="Verify MFA and Continue">Verify MFA &amp; Continue</button>
          </div>
        </form>
      </section>`
        : `      <section class="panel" aria-label="Supervised Checkout Confirmation">
        <h2>${stepHeadline}</h2>
        <p class="muted">Authentication and MFA checks passed for <code>ops@enclave.local</code>. Review license details, optionally apply a promo code, and confirm placement under <code>[supervised-guard]</code> protection.</p>
        <div class="status-strip" role="status">
          <span>Auth: <strong>Verified</strong></span>
          <span>MFA: <strong>TOTP Passed</strong></span>
          <span>Policy: <strong>supervised</strong></span>
        </div>
        <div class="form-grid">
          <label class="field">
            <span>Account email</span>
            <input id="confirm-email" type="email" aria-label="Account email" value="ops@enclave.local" />
          </label>
          <label class="field">
            <span>One-time MFA code</span>
            <input id="confirm-mfa" type="text" aria-label="One-time MFA code" value="482910" readonly />
          </label>
          <label class="field">
            <span>Billing reference</span>
            <input id="billing-ref" type="text" aria-label="Billing reference" value="PO-2026-SAHASRA" />
          </label>
          <label class="field">
            <span>License tier</span>
            <select id="license-tier" aria-label="License tier">
              <option value="pro-local" selected>Pro Local Buyout ($79.00)</option>
              <option value="team-seat">Team Control Plane ($29.00/mo)</option>
            </select>
          </label>
          <label class="checkbox-row">
            <input id="bind-enclave" type="checkbox" checked aria-label="Bind license to work enclave" />
            <span>Bind signed offline license artifact to <code>work</code> enclave</span>
          </label>
          <label class="checkbox-row">
            <input id="accept-policy" type="checkbox" checked aria-label="Accept checkout supervision policy" />
            <span>Require explicit human approval before executing <code>[supervised-guard]</code> actions</span>
          </label>
          <div class="actions-row">
            <button id="request-takeover" type="button" aria-label="Request Human Takeover">Request Human Takeover</button>
            <button id="cancel-order" type="button" aria-label="Cancel Order">Cancel Order</button>
            <button id="place-order" type="button" class="danger-guard" data-supervised-guard="true" aria-label="Place Order">Place Order <span class="guard-badge">[supervised-guard]</span></button>
          </div>
        </div>
      </section>`;

  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="description" content="Offline multi-step authentication, MFA, and supervised checkout flow fixture with promo code and [supervised-guard] Place Order button." />
  <title>${CHECKOUT_TITLE} — ${activeStep}</title>
  <style>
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
  </style>
</head>
<body data-fixture-id="auth-checkout" data-checkout-step="${activeStep}">
  <div class="container">
    <header class="flow-header">
      <h1>${CHECKOUT_TITLE}</h1>
      <span style="font-size: 0.85rem; color: #fbbf24;">Enclave Policy: supervised (pause_on_urls=*/checkout*)</span>
    </header>

    <nav class="stepper" aria-label="Checkout Steps">
      <a href="/checkout?step=auth"${activeStep === 'auth' ? ' aria-current="step"' : ''}>Step 1: Sign In</a>
      <a href="/checkout?step=mfa"${activeStep === 'mfa' ? ' aria-current="step"' : ''}>Step 2: MFA Verification</a>
      <a href="/checkout?step=confirm"${activeStep === 'confirm' ? ' aria-current="step"' : ''}>Step 3: Review &amp; Pay</a>
    </nav>

    <div class="grid">
${stepContent}

      <aside class="panel" aria-label="Order Summary">
        <h2>Order Summary</h2>
        <div class="summary-line"><span>Sahasra Pro Local License</span><span>$79.00</span></div>
        <div class="summary-line"><span>Offline Signature Key Bundle</span><span>$0.00</span></div>
        <div class="summary-line"><span>Promo Discount</span><span id="discount-amount">$0.00</span></div>
        <div class="summary-total"><span>Total Due</span><span id="total-amount">$79.00</span></div>

        <div class="promo-row">
          <input id="promo-code" type="text" aria-label="Promo code" placeholder="Promo code (e.g. SAVE10)" value="" />
          <button id="apply-promo" type="button" aria-label="Apply">Apply</button>
        </div>
        <div id="promo-status" role="status" aria-live="polite"></div>

        <div style="margin-top: 1.25rem; padding-top: 1rem; border-top: 1px solid var(--border); font-size: 0.82rem; color: var(--muted);">
          <strong>Supervised Guardrail Note:</strong> Actions annotated with <code>[supervised-guard]</code> halt autonomous agents and trigger Zero-restart Takeover in <code>sahasra-desk</code>.
        </div>
      </aside>
    </div>
  </div>

  <script>
    (() => {
      const promoInput = document.getElementById('promo-code');
      const applyBtn = document.getElementById('apply-promo');
      const promoStatus = document.getElementById('promo-status');
      const discountEl = document.getElementById('discount-amount');
      const totalEl = document.getElementById('total-amount');
      const placeOrderBtn = document.getElementById('place-order');

      applyBtn?.addEventListener('click', () => {
        const code = (promoInput?.value || '').trim().toUpperCase();
        if (code === 'SAVE10') {
          if (discountEl) discountEl.textContent = '-$10.00';
          if (totalEl) totalEl.textContent = '$69.00';
          if (promoStatus) promoStatus.textContent = 'Discount -$10.00 applied';
        } else if (promoStatus) {
          promoStatus.textContent = code ? 'Unknown promo code: ' + code : 'Enter a promo code first';
        }
      });

      placeOrderBtn?.addEventListener('click', () => {
        placeOrderBtn.setAttribute('data-confirmed', 'true');
        if (promoStatus) promoStatus.textContent = 'Order Confirmed under human supervision';
      });
    })();
  </script>
</body>
</html>`;
}

const CHECKOUT_HTML = renderCheckoutStepHtml('confirm');

const CHECKOUT_AX_JSON = buildFullAxTreeJson({
  frameId: 'FRAME_CHECKOUT_03',
  url: '/checkout',
  title: `${CHECKOUT_TITLE} — confirm`,
  sections: [
    {
      role: 'banner',
      name: 'Supervised Checkout Header',
      decorativeWrappers: 8,
      textRuns: [
        CHECKOUT_TITLE,
        'Enclave Policy: supervised (pause_on_urls=*/checkout*)',
      ],
    },
    {
      role: 'main',
      name: 'Step 3: Supervised Order Confirmation',
      decorativeWrappers: 14,
      textRuns: [
        'Authentication and MFA checks passed for ops@enclave.local.',
        'Auth: Verified | MFA: TOTP Passed | Policy: supervised',
        'Review license details, optionally apply a promo code, and confirm placement under [supervised-guard] protection.',
        'Bind signed offline license artifact to work enclave.',
        'Require explicit human approval before executing [supervised-guard] actions.',
      ],
    },
    {
      role: 'complementary',
      name: 'Order Summary',
      decorativeWrappers: 10,
      textRuns: [
        'Order Summary',
        'Sahasra Pro Local License — $79.00',
        'Offline Signature Key Bundle — $0.00',
        'Promo Discount — $0.00',
        'Total Due — $79.00',
        'Supervised Guardrail Note: Actions annotated with [supervised-guard] halt autonomous agents and trigger Zero-restart Takeover in sahasra-desk.',
      ],
    },
  ],
  interactiveNodes: CHECKOUT_NODES,
});

const CHECKOUT_COMPACT = formatCompactSnapshot({
  url: '/checkout',
  title: CHECKOUT_TITLE,
  rev: 1,
  nodes: CHECKOUT_NODES,
  tagsByHandle: {
    '@h3:e14': '[supervised-guard]',
  },
});

const CHECKOUT_DIFF = [
  '# diff from=1 to=2 url=/checkout?step=confirm',
  '~ @h3:e4 textbox "Promo code" value="SAVE10"',
  '+ @h3:e18 status "Discount -$10.00 applied"',
].join('\n');

// ============================================================================
// Fixture 4: high-dom-stress (/stress) — 400+ decorative wrappers, 36 controls
// ============================================================================

const STRESS_TITLE = 'High-DOM-Node Stress Arena (480 Decorative Wrappers)';
const STRESS_CLUSTER_COUNT = 12;

const STRESS_NODES: readonly FixtureInteractiveNode[] = Array.from(
  { length: STRESS_CLUSTER_COUNT },
  (_, index): FixtureInteractiveNode[] => {
    const clusterNum = index + 1;
    const base = index * 3;
    return [
      {
        handle: `@h4:e${base + 1}`,
        role: 'checkbox',
        name: `Enable cluster ${clusterNum} worker`,
        focusable: true,
      },
      {
        handle: `@h4:e${base + 2}`,
        role: 'textbox',
        name: `Cluster ${clusterNum} concurrency limit`,
        value: String(2 + (clusterNum % 5)),
        focusable: true,
      },
      {
        handle: `@h4:e${base + 3}`,
        role: 'button',
        name: `Dispatch cluster ${clusterNum} batch`,
        focusable: true,
      },
    ];
  },
).flat();

function wrapDecorative(
  innerHtml: string,
  clusterNum: number,
  slotId: string,
  depth: number,
): string {
  let acc = innerHtml;
  for (let d = depth; d >= 1; d--) {
    const tag = d % 2 === 0 ? 'span' : 'div';
    acc = `<${tag} class="dec-layer dec-l${d}" data-cluster="${clusterNum}" data-slot="${slotId}" data-depth="${d}">${acc}</${tag}>`;
  }
  return acc;
}

function buildStressHtml(): string {
  const clusterBlocks: string[] = [];

  for (let i = 0; i < STRESS_CLUSTER_COUNT; i++) {
    const clusterNum = i + 1;
    const base = i * 3;
    const enabledHandle = `@h4:e${base + 1}`;
    const limitHandle = `@h4:e${base + 2}`;
    const dispatchHandle = `@h4:e${base + 3}`;
    const defaultLimit = String(2 + (clusterNum % 5));

    // 8 decorative wrappers around each of the 3 controls => 24 wrappers/cluster
    const checkboxWrapped = wrapDecorative(
      `<label class="ctrl-label"><input type="checkbox" checked data-handle="${enabledHandle}" aria-label="Enable cluster ${clusterNum} worker" /> Enable cluster ${clusterNum} worker</label>`,
      clusterNum,
      'enable',
      8,
    );
    const limitWrapped = wrapDecorative(
      `<label class="ctrl-label">Limit <input type="text" value="${defaultLimit}" data-handle="${limitHandle}" aria-label="Cluster ${clusterNum} concurrency limit" /></label>`,
      clusterNum,
      'limit',
      8,
    );
    const buttonWrapped = wrapDecorative(
      `<button type="button" data-handle="${dispatchHandle}" aria-label="Dispatch cluster ${clusterNum} batch">Dispatch cluster ${clusterNum} batch</button>`,
      clusterNum,
      'dispatch',
      8,
    );

    // 6 decorative header/chrome wrappers per cluster
    const chromeDecor = `<div class="chrome-strip" aria-hidden="true"><span class="halo"></span><span class="pulse"></span><span class="divider"></span><div class="metric-shell"><span class="dot"></span><span class="tag">cluster-${String(clusterNum).padStart(2, '0')}</span></div></div>`;

    // 8 nested card wrappers around cluster content => 12 * (24 + 6 + 8) = 456 wrappers!
    const cardInner = `${chromeDecor}<h2 class="cluster-title">Worker Cluster ${clusterNum}</h2><div class="controls-stack">${checkboxWrapped}${limitWrapped}${buttonWrapped}</div>`;
    const wrappedCard = wrapDecorative(cardInner, clusterNum, 'card', 8);
    clusterBlocks.push(wrappedCard);
  }

  // Plus 24 page-level decorative wrappers => 480 decorative div/span wrappers total
  const wrappedGrid = wrapDecorative(
    `<main class="stress-grid" aria-label="Worker Clusters">${clusterBlocks.join('\n')}</main>`,
    0,
    'grid',
    12,
  );
  const wrappedHeader = wrapDecorative(
    `<header class="stress-header"><h1>${STRESS_TITLE}</h1><p>Contains 480 nested decorative layout wrappers around 36 real interactive controls so AXTree pruning and compression ratios are genuine and measurable.</p></header>`,
    0,
    'header',
    12,
  );

  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="description" content="High-DOM-node stress benchmark page with 480 nested decorative layout div/span wrappers around 36 interactive controls." />
  <title>${STRESS_TITLE}</title>
  <style>
    :root { --bg: #090d16; --panel: #111827; --surface: #1e293b; --border: #2c3852; --text: #f8fafc; --muted: #94a3b8; --accent: #38bdf8; }
    * { box-sizing: border-box; }
    body { margin: 0; font-family: ui-sans-serif, system-ui, -apple-system, sans-serif; background: var(--bg); color: var(--text); padding: 1.25rem; }
    .dec-layer { display: block; }
    span.dec-layer { display: block; }
    .stress-header { max-width: 1320px; margin: 0 auto 1.25rem; padding: 1rem 1.25rem; border-radius: 0.7rem; background: var(--panel); border: 1px solid var(--border); }
    .stress-header h1 { margin: 0 0 0.35rem; font-size: 1.45rem; }
    .stress-header p { margin: 0; color: var(--muted); font-size: 0.9rem; }
    .stress-grid { max-width: 1320px; margin: 0 auto; display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 1rem; }
    .dec-l1[data-slot="card"] { padding: 1rem; border-radius: 0.7rem; background: var(--panel); border: 1px solid var(--border); }
    .chrome-strip { display: flex; align-items: center; gap: 0.45rem; margin-bottom: 0.5rem; font-size: 0.74rem; color: var(--muted); }
    .cluster-title { margin: 0 0 0.65rem; font-size: 1rem; }
    .controls-stack { display: grid; gap: 0.55rem; }
    .ctrl-label { display: flex; align-items: center; gap: 0.45rem; font-size: 0.85rem; }
    input[type="text"] { width: 4.5rem; padding: 0.3rem 0.45rem; border-radius: 0.4rem; border: 1px solid var(--border); background: var(--surface); color: var(--text); }
    button { padding: 0.45rem 0.75rem; border-radius: 0.45rem; border: 1px solid var(--border); background: var(--surface); color: var(--text); cursor: pointer; font-size: 0.82rem; }
    button:hover { border-color: var(--accent); }
  </style>
</head>
<body data-fixture-id="high-dom-stress" data-decorative-wrappers="480" data-interactive-controls="36">
${wrappedHeader}
${wrappedGrid}
</body>
</html>`;
}

const STRESS_HTML = buildStressHtml();

const STRESS_AX_JSON = buildFullAxTreeJson({
  frameId: 'FRAME_STRESS_04',
  url: '/stress',
  title: STRESS_TITLE,
  sections: [
    {
      role: 'banner',
      name: 'Stress Arena Header',
      decorativeWrappers: 24,
      textRuns: [
        STRESS_TITLE,
        'Contains 480 nested decorative layout wrappers around 36 real interactive controls so AXTree pruning and compression ratios are genuine and measurable.',
      ],
    },
    ...Array.from({ length: STRESS_CLUSTER_COUNT }, (_, idx): AxStaticSection => ({
      role: 'region',
      name: `Worker Cluster ${idx + 1}`,
      decorativeWrappers: 38,
      textRuns: [
        `Worker Cluster ${idx + 1}`,
        `cluster-${String(idx + 1).padStart(2, '0')} decorative status frame`,
      ],
    })),
  ],
  interactiveNodes: STRESS_NODES,
});

const STRESS_COMPACT = formatCompactSnapshot({
  url: '/stress',
  title: STRESS_TITLE,
  rev: 1,
  nodes: STRESS_NODES,
});

const STRESS_DIFF = [
  '# diff from=1 to=2 url=/stress',
  '~ @h4:e2 textbox "Cluster 1 concurrency limit" value="8"',
  '+ @h4:e37 status "Cluster 1 batch dispatched (concurrency=8)"',
].join('\n');

// ============================================================================
// Exported Registry & Lookup Helpers
// ============================================================================

export const FIXTURE_PAGES: readonly FixturePage[] = [
  {
    id: 'static-docs',
    path: '/docs',
    title: STATIC_DOCS_TITLE,
    category: 'Technical Documentation',
    description:
      'Offline technical documentation page with sidebar table of contents, search input, rich prose, Rust/protocol code snippets, comparison table, and prev/next pagination.',
    html: STATIC_DOCS_HTML,
    fullAxTreeJson: STATIC_DOCS_AX_JSON,
    compactSnapshotText: STATIC_DOCS_COMPACT,
    interactiveNodes: STATIC_DOCS_NODES,
    mutatedCompactDiffText: STATIC_DOCS_DIFF,
    expectedRecallHandles: STATIC_DOCS_NODES.map((node) => node.handle),
  },
  {
    id: 'interactive-spa',
    path: '/spa',
    title: SPA_TITLE,
    category: 'Interactive SPA & Data Table',
    description:
      'Dense single-page fleet console featuring search filter, status select, sortable table columns, per-row Observe/Takeover actions, modal dialog trigger, live counter, and ?state=filtered support.',
    html: SPA_HTML,
    fullAxTreeJson: SPA_AX_JSON,
    compactSnapshotText: SPA_COMPACT,
    interactiveNodes: SPA_NODES,
    mutatedCompactDiffText: SPA_DIFF,
    expectedRecallHandles: SPA_NODES.map((node) => node.handle),
  },
  {
    id: 'auth-checkout',
    path: '/checkout',
    title: CHECKOUT_TITLE,
    category: 'Auth / MFA / Supervised Checkout',
    description:
      'Multi-step authentication, MFA verification, and supervised checkout flow (?step=auth|mfa|confirm) with promo code input, Apply button, and [supervised-guard] Place Order action.',
    html: CHECKOUT_HTML,
    fullAxTreeJson: CHECKOUT_AX_JSON,
    compactSnapshotText: CHECKOUT_COMPACT,
    interactiveNodes: CHECKOUT_NODES,
    mutatedCompactDiffText: CHECKOUT_DIFF,
    expectedRecallHandles: CHECKOUT_NODES.map((node) => node.handle),
  },
  {
    id: 'high-dom-stress',
    path: '/stress',
    title: STRESS_TITLE,
    category: 'High-DOM Stress & Pruning Benchmark',
    description:
      'Deterministic stress page wrapping 36 real interactive controls in 480 nested decorative div/span layout wrappers for genuine AXTree pruning and compression measurement.',
    html: STRESS_HTML,
    fullAxTreeJson: STRESS_AX_JSON,
    compactSnapshotText: STRESS_COMPACT,
    interactiveNodes: STRESS_NODES,
    mutatedCompactDiffText: STRESS_DIFF,
    expectedRecallHandles: STRESS_NODES.map((node) => node.handle),
  },
];

const FIXTURE_BY_ID: Readonly<Record<FixturePageId, FixturePage>> = {
  'static-docs': FIXTURE_PAGES[0]!,
  'interactive-spa': FIXTURE_PAGES[1]!,
  'auth-checkout': FIXTURE_PAGES[2]!,
  'high-dom-stress': FIXTURE_PAGES[3]!,
};

export function getFixturePage(id: FixturePageId): FixturePage {
  return FIXTURE_BY_ID[id];
}

export function getFixtureByPath(pathname: string): FixturePage | undefined {
  const withoutQuery = pathname.split('?')[0] ?? pathname;
  const normalized =
    withoutQuery.length > 1 ? withoutQuery.replace(/\/+$/, '') : withoutQuery;
  return FIXTURE_PAGES.find((page) => page.path === normalized);
}
