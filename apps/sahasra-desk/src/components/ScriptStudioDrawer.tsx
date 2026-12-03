import { type FormEvent, useCallback, useEffect, useMemo, useState } from 'react';
import type { DaemonControlClient } from '../lib/daemon-client';
import type {
  ConnectionMode,
  HandSummary,
  SaveScriptRequestDto,
  ScriptHandoffAction,
  ScriptKind,
  ScriptRecordDto,
  ScriptRunRequestDto,
  ScriptRunResultDto,
  ScriptSummaryDto,
} from '../types/control-plane';

export interface ScriptStudioDrawerProps {
  open: boolean;
  scripts: ScriptSummaryDto[];
  hands: HandSummary[];
  enclaves: string[];
  connectionMode: ConnectionMode;
  daemonClient: DaemonControlClient;
  onClose: () => void;
  onScriptsChanged: (scripts: ScriptSummaryDto[]) => void;
  onTakeoverScriptHand: (result: ScriptRunResultDto) => Promise<void> | void;
}

const SCRIPT_KINDS: readonly { id: ScriptKind; label: string }[] = [
  { id: 'protocol_pipeline', label: 'Protocol Pipeline' },
  { id: 'python', label: 'Python' },
  { id: 'bun', label: 'Bun' },
  { id: 'node', label: 'Node' },
  { id: 'shell', label: 'Shell' },
] as const;

const NEW_SCRIPT_TEMPLATES: Record<ScriptKind, string> = {
  protocol_pipeline: JSON.stringify(
    {
      name: 'custom-zero-browser-pipeline',
      description: 'Native HTTP/2 probe & pre-payment reservation (0 Chromium unless handoff)',
      steps: [
        {
          name: 'probe_stock',
          method: 'GET',
          url: 'https://shop.example.com/api/v1/stock?sku={{sku}}',
          respect_etag: true,
          extract_json: {
            in_stock: 'data.in_stock',
          },
        },
      ],
    },
    null,
    2
  ),
  python: [
    '#!/usr/bin/env python3',
    'import json, os',
    '',
    'enclave = os.environ.get("SAHASRA_ENCLAVE", "default")',
    'sku = os.environ.get("SAHASRA_VAR_SKU", "KEYCAP-A1")',
    'print(json.dumps({"ok": True, "enclave": enclave, "sku": sku, "browser_launched": False}))',
  ].join('\n'),
  bun: [
    '// Zero-browser Bun script (runs at ~6 MiB RAM without Chromium)',
    'const enclave = process.env.SAHASRA_ENCLAVE ?? "default";',
    'const sku = process.env.SAHASRA_VAR_SKU ?? "KEYCAP-A1";',
    'console.log(JSON.stringify({ ok: true, enclave, sku, browser_launched: false }));',
  ].join('\n'),
  node: [
    '// Zero-browser Node script (runs without Chromium)',
    'const enclave = process.env.SAHASRA_ENCLAVE || "default";',
    'console.log(JSON.stringify({ ok: true, enclave, browser_launched: false }));',
  ].join('\n'),
  shell: [
    '#!/usr/bin/env sh',
    'set -eu',
    'echo "enclave=${SAHASRA_ENCLAVE:-default} zero_browser=true"',
  ].join('\n'),
};

function connectionModeLabel(mode: ConnectionMode): string {
  switch (mode) {
    case 'live-tauri':
      return 'LIVE · TAURI IPC';
    case 'live-http':
      return 'LIVE · HTTP';
    case 'demo-simulation':
      return 'DEMO · SIM';
  }
}

function scriptKindLabel(kind: ScriptKind): string {
  switch (kind) {
    case 'protocol_pipeline':
      return 'Protocol Pipeline';
    case 'python':
      return 'Python';
    case 'bun':
      return 'Bun';
    case 'node':
      return 'Node';
    case 'shell':
      return 'Shell';
  }
}

function scriptKindPillClass(kind: ScriptKind): string {
  switch (kind) {
    case 'protocol_pipeline':
      return 'eco-pill--jade';
    case 'python':
      return 'eco-pill--azure';
    case 'bun':
      return 'eco-pill--gold';
    case 'node':
      return 'eco-pill--emerald';
    case 'shell':
      return 'eco-pill--violet';
  }
}

function handoffActionLabel(action: ScriptHandoffAction): string {
  switch (action) {
    case 'done':
      return 'Done (0-Browser)';
    case 'handoff_payment':
      return 'Handoff Payment';
    case 'halt_verification':
      return 'Halted · Verification';
    case 'retry':
      return 'Retry Requested';
  }
}

function handoffActionPillClass(action: ScriptHandoffAction): string {
  switch (action) {
    case 'done':
      return 'eco-pill--emerald';
    case 'handoff_payment':
      return 'eco-pill--gold';
    case 'halt_verification':
      return 'eco-pill--crimson';
    case 'retry':
      return 'eco-pill--azure';
  }
}

function httpStatusPillClass(code: number | null): string {
  if (code === null) {
    return 'eco-pill--muted';
  }
  if (code >= 200 && code < 300) {
    return 'eco-pill--emerald';
  }
  if (code >= 300 && code < 400) {
    return 'eco-pill--azure';
  }
  if (code >= 400 && code < 500) {
    return 'eco-pill--gold';
  }
  return 'eco-pill--crimson';
}

function formatShortTimestamp(ts: string | null | undefined): string {
  if (!ts) {
    return '—';
  }
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) {
    return ts;
  }
  const hh = String(date.getHours()).padStart(2, '0');
  const mm = String(date.getMinutes()).padStart(2, '0');
  const ss = String(date.getSeconds()).padStart(2, '0');
  return `${hh}:${mm}:${ss}`;
}

export function parseKeyValueLines(raw: string): Record<string, string> {
  const vars: Record<string, string> = {};
  for (const line of raw.split('\n')) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith('#')) {
      continue;
    }
    const eqIdx = trimmed.indexOf('=');
    if (eqIdx <= 0) {
      continue;
    }
    const key = trimmed.slice(0, eqIdx).trim();
    const val = trimmed.slice(eqIdx + 1).trim();
    if (key.length > 0) {
      vars[key] = val;
    }
  }
  return vars;
}

export function ScriptStudioDrawer({
  open,
  scripts,
  hands,
  enclaves,
  connectionMode,
  daemonClient,
  onClose,
  onScriptsChanged,
  onTakeoverScriptHand,
}: ScriptStudioDrawerProps) {
  const enclaveOptions = useMemo(() => {
    const merged = new Set<string>(['shop', ...enclaves.map((e) => e.trim()).filter(Boolean)]);
    return Array.from(merged);
  }, [enclaves]);

  const browserHands = useMemo(
    () => hands.filter((hand) => hand.kind === 'browser' && hand.state !== 'Closed'),
    [hands]
  );

  // Library & editor state
  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [loadedRecord, setLoadedRecord] = useState<ScriptRecordDto | null>(null);
  const [creatingNew, setCreatingNew] = useState(false);

  const [editorName, setEditorName] = useState('my-restock-pipeline');
  const [editorKind, setEditorKind] = useState<ScriptKind>('protocol_pipeline');
  const [editorDescription, setEditorDescription] = useState('');
  const [editorTags, setEditorTags] = useState('zero-browser, hot-reload');
  const [editorBody, setEditorBody] = useState<string>(NEW_SCRIPT_TEMPLATES.protocol_pipeline);
  const [editorDirty, setEditorDirty] = useState(false);

  // Runner state
  const [runEnclave, setRunEnclave] = useState('shop');
  const [sourceHandId, setSourceHandId] = useState('');
  const [varsInput, setVarsInput] = useState('sku=KEYCAP-A1\nqty=1');
  const [materializeBrowserOnHandoff, setMaterializeBrowserOnHandoff] = useState(true);
  const [notifyDesktop, setNotifyDesktop] = useState(true);
  const [runInlineBuffer, setRunInlineBuffer] = useState(false);

  // Async & telemetry state
  const [loadingList, setLoadingList] = useState(false);
  const [loadingRecord, setLoadingRecord] = useState(false);
  const [saving, setSaving] = useState(false);
  const [deletingName, setDeletingName] = useState<string | null>(null);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [lastResult, setLastResult] = useState<ScriptRunResultDto | null>(null);

  const applyRecordToEditor = useCallback((record: ScriptRecordDto) => {
    setLoadedRecord(record);
    setSelectedName(record.name);
    setCreatingNew(false);
    setEditorName(record.name);
    setEditorKind(record.kind);
    setEditorDescription(record.description);
    setEditorTags(record.tags.join(', '));
    setEditorBody(
      record.kind === 'protocol_pipeline'
        ? JSON.stringify(record.pipeline ?? { steps: [] }, null, 2)
        : (record.content ?? '')
    );
    setEditorDirty(false);
    setRunInlineBuffer(false);
  }, []);

  const loadScriptByName = useCallback(
    async (name: string) => {
      setLoadingRecord(true);
      setError(null);
      try {
        const record = await daemonClient.getScript(name);
        if (record) {
          applyRecordToEditor(record);
        } else {
          setError(`Script "${name}" was not found in the daemon registry.`);
        }
      } catch (err) {
        setError(err instanceof Error ? err.message : `Failed to load script "${name}".`);
      } finally {
        setLoadingRecord(false);
      }
    },
    [applyRecordToEditor, daemonClient]
  );

  const handleRefreshScripts = useCallback(async () => {
    setLoadingList(true);
    setError(null);
    try {
      const list = await daemonClient.listScripts();
      onScriptsChanged(list);
      if (selectedName && list.some((item) => item.name === selectedName)) {
        await loadScriptByName(selectedName);
      } else if (!creatingNew && list.length > 0 && !selectedName) {
        await loadScriptByName(list[0]!.name);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to refresh scripts library.');
    } finally {
      setLoadingList(false);
    }
  }, [creatingNew, daemonClient, loadScriptByName, onScriptsChanged, selectedName]);

  // Initial load on open
  useEffect(() => {
    if (!open) {
      return;
    }
    if (!selectedName && !creatingNew && scripts.length > 0) {
      void loadScriptByName(scripts[0]!.name);
    }
  }, [open, selectedName, creatingNew, scripts, loadScriptByName]);

  if (!open) {
    return null;
  }

  const copyText = async (text: string, label: string) => {
    try {
      if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        setNotice(`Copied ${label} to clipboard.`);
        window.setTimeout(() => setNotice(null), 2200);
      }
    } catch {
      // Ignore clipboard errors in headless/restricted environments.
    }
  };

  const handleStartNewScript = () => {
    setCreatingNew(true);
    setSelectedName(null);
    setLoadedRecord(null);
    setEditorName(`user-pipeline-${scripts.length + 1}`);
    setEditorKind('protocol_pipeline');
    setEditorDescription('Custom zero-browser protocol pipeline');
    setEditorTags('zero-browser, custom, hot-reload');
    setEditorBody(NEW_SCRIPT_TEMPLATES.protocol_pipeline);
    setEditorDirty(true);
    setRunInlineBuffer(true);
    setError(null);
    setNotice(null);
  };

  const handleEditorKindChange = (nextKind: ScriptKind) => {
    setEditorKind(nextKind);
    setEditorDirty(true);
    if (creatingNew || !editorBody.trim()) {
      setEditorBody(NEW_SCRIPT_TEMPLATES[nextKind]);
    }
  };

  const handleFormatPipelineJson = () => {
    if (editorKind !== 'protocol_pipeline') {
      return;
    }
    try {
      const parsed: unknown = JSON.parse(editorBody);
      if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
        setError('Protocol pipeline must be a valid JSON object (e.g. { "steps": [...] }).');
        return;
      }
      setEditorBody(JSON.stringify(parsed, null, 2));
      setError(null);
    } catch (err) {
      setError(
        `Invalid pipeline JSON: ${err instanceof Error ? err.message : 'syntax error'}`
      );
    }
  };

  const handleSaveScript = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (saving) {
      return;
    }
    const cleanName = editorName.trim();
    if (!cleanName) {
      setError('Script name is required.');
      return;
    }

    let pipeline: Record<string, unknown> | null = null;
    let content: string | null = null;

    if (editorKind === 'protocol_pipeline') {
      try {
        const parsed: unknown = JSON.parse(editorBody);
        if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
          setError('Protocol pipeline JSON must be an object (e.g. { "steps": [...] }).');
          return;
        }
        pipeline = parsed as Record<string, unknown>;
      } catch (err) {
        setError(
          `Pipeline JSON parse error: ${err instanceof Error ? err.message : 'invalid JSON'}`
        );
        return;
      }
    } else {
      if (!editorBody.trim()) {
        setError('Script source content must not be empty.');
        return;
      }
      content = editorBody;
    }

    const tags = editorTags
      .split(',')
      .map((t) => t.trim())
      .filter(Boolean);

    const payload: SaveScriptRequestDto = {
      name: cleanName,
      kind: editorKind,
      description: editorDescription.trim() || undefined,
      content,
      pipeline,
      tags,
    };

    setSaving(true);
    setError(null);
    setNotice(null);
    try {
      const saved = await daemonClient.saveScript(payload);
      applyRecordToEditor(saved);
      const refreshed = await daemonClient.listScripts();
      onScriptsChanged(refreshed);
      setNotice(
        `Hot-reloaded "${saved.name}" (${scriptKindLabel(saved.kind)}) live — ZERO daemon restart.`
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to save & hot-reload script.');
    } finally {
      setSaving(false);
    }
  };

  const handleDeleteScript = async (name: string) => {
    if (deletingName) {
      return;
    }
    setDeletingName(name);
    setError(null);
    setNotice(null);
    try {
      const res = await daemonClient.deleteScript(name);
      const refreshed = await daemonClient.listScripts();
      onScriptsChanged(refreshed);
      if (res.deleted) {
        setNotice(`Deleted user script "${res.name}" from live registry.`);
        if (selectedName === name) {
          if (refreshed.length > 0) {
            await loadScriptByName(refreshed[0]!.name);
          } else {
            handleStartNewScript();
          }
        }
      } else {
        setError(`Script "${res.name}" could not be deleted (built-in scripts are protected).`);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : `Failed to delete script "${name}".`);
    } finally {
      setDeletingName(null);
    }
  };

  const handleRunScript = async () => {
    if (running) {
      return;
    }

    const parsedVars = parseKeyValueLines(varsInput);
    const req: ScriptRunRequestDto = {
      enclave: runEnclave.trim() || 'shop',
      ...(sourceHandId.trim() ? { source_hand_id: sourceHandId.trim() } : {}),
      ...(Object.keys(parsedVars).length > 0 ? { vars: parsedVars } : {}),
      materialize_browser_on_handoff: materializeBrowserOnHandoff,
      notify_desktop: notifyDesktop,
    };

    const useInline = runInlineBuffer || creatingNew || !selectedName;
    if (useInline) {
      req.kind = editorKind;
      if (editorKind === 'protocol_pipeline') {
        try {
          const parsed: unknown = JSON.parse(editorBody);
          if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
            setError('Inline protocol pipeline must be a valid JSON object.');
            return;
          }
          req.pipeline = parsed as Record<string, unknown>;
        } catch (err) {
          setError(
            `Inline pipeline JSON error: ${err instanceof Error ? err.message : 'invalid JSON'}`
          );
          return;
        }
      } else {
        req.content = editorBody;
      }
    } else {
      req.script_name = selectedName;
    }

    setRunning(true);
    setError(null);
    setNotice(null);
    try {
      const result = await daemonClient.runScriptHand(req);
      setLastResult(result);
      setNotice(
        result.browser_launched
          ? `Run ${result.run_id} finished in ${result.total_latency_ms}ms — Browser materialized for human handoff (${result.handoff_action}).`
          : `Run ${result.run_id} completed in ${result.total_latency_ms}ms with 0 Chromium processes (~2–8 MiB RAM).`
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Zero-browser script execution failed.');
    } finally {
      setRunning(false);
    }
  };

  const extractedEntries = lastResult ? Object.entries(lastResult.extracted_vars) : [];
  const isBuiltinSelected = loadedRecord?.source === 'builtin' && editorName === loadedRecord.name;

  return (
    <div
      className="drawer-backdrop"
      role="presentation"
      onClick={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <aside
        className="drawer-panel script-studio-drawer"
        role="dialog"
        aria-modal="true"
        aria-labelledby="script-studio-drawer-title"
      >
        <div className="drawer-header">
          <div className="drawer-title-group">
            <span className="drawer-kicker">
              WAVE F · ZERO-BROWSER SCRIPT STUDIO · HOT-RELOAD ENGINE
            </span>
            <h2 id="script-studio-drawer-title" className="drawer-title">
              Script Studio (0-Browser Pipeline Runner)
            </h2>
          </div>
          <div className="drawer-header-actions">
            <span className="eco-pill eco-pill--jade">0-BROWSER FIRST</span>
            <span className="eco-mode-chip">{connectionModeLabel(connectionMode)}</span>
            <button
              type="button"
              className="btn btn--xs"
              onClick={() => void handleRefreshScripts()}
              disabled={loadingList}
            >
              {loadingList ? 'Refreshing…' : 'Refresh'}
            </button>
            <button type="button" className="btn btn--xs" onClick={onClose}>
              Close
            </button>
          </div>
        </div>

        <div className="drawer-body script-studio-body">
          {/* Mandatory Zero-Browser First & Human Handoff Compliance Banner */}
          <div className="script-zero-browser-banner" role="note">
            <div className="eco-inline-group">
              <span className="script-zero-badge">ZERO-BROWSER FIRST · ~2–8 MiB RAM</span>
              <span className="watch-safety-badge">HUMAN-IN-THE-LOOP GUARD</span>
            </div>
            <p className="watch-safety-copy">
              <strong>Runs at ~2–8 MiB RAM without Chromium;</strong> only opens a browser window if
              human verification or payment handoff is needed —{' '}
              <strong>never bypasses CAPTCHAs or auto-pays.</strong> Scripts execute under Enclave{' '}
              <code>NetPolicyGuard</code> and can bridge authenticated session cookies from a Source
              Hand.
            </p>
          </div>

          {error && (
            <div className="validation-banner validation-banner--err" role="alert">
              {error}
            </div>
          )}

          {notice && (
            <div className="validation-banner validation-banner--ok" role="status">
              {notice}
            </div>
          )}

          {/* Top / Left Split: Script Library + Inline Hot-Reload Editor */}
          <div className="script-studio-split">
            {/* Script Library */}
            <section className="eco-card script-library-pane" aria-label="Script library">
              <div className="eco-card-header">
                <div>
                  <h3 className="eco-card-title">Script Library</h3>
                  <p className="eco-card-subtitle">
                    Built-in &amp; live hot-reloaded user scripts ({scripts.length})
                  </p>
                </div>
                <button
                  type="button"
                  className="btn btn--xs btn--jade"
                  onClick={handleStartNewScript}
                >
                  + New Script
                </button>
              </div>

              <div className="script-library-list">
                {scripts.length === 0 ? (
                  <p className="ep-empty-note">
                    No scripts loaded yet. Click &ldquo;+ New Script&rdquo; to author a zero-browser
                    pipeline.
                  </p>
                ) : (
                  scripts.map((script) => {
                    const active = !creatingNew && selectedName === script.name;
                    return (
                      <article
                        key={script.name}
                        className={`script-library-item ${
                          active ? 'script-library-item--active' : ''
                        }`}
                      >
                        <button
                          type="button"
                          className="script-library-select"
                          onClick={() => void loadScriptByName(script.name)}
                        >
                          <div className="script-library-item-top">
                            <strong className="script-library-name">{script.name}</strong>
                            <span className="eco-pill eco-pill--jade">0-Browser</span>
                          </div>
                          <div className="eco-inline-group">
                            <span className={`eco-pill ${scriptKindPillClass(script.kind)}`}>
                              {scriptKindLabel(script.kind)}
                            </span>
                            <span
                              className={`eco-pill ${
                                script.source === 'builtin'
                                  ? 'eco-pill--muted'
                                  : 'eco-pill--gold'
                              }`}
                            >
                              {script.source === 'builtin' ? 'Built-in' : 'User'}
                            </span>
                            {script.hot_reloaded && (
                              <span className="eco-pill eco-pill--emerald">HOT-RELOADED</span>
                            )}
                          </div>
                          {script.description && (
                            <p className="script-library-desc">{script.description}</p>
                          )}
                          {script.tags.length > 0 && (
                            <div className="eco-chip-wrap">
                              {script.tags.map((tag) => (
                                <span key={tag} className="eco-perm-chip">
                                  #{tag}
                                </span>
                              ))}
                            </div>
                          )}
                        </button>

                        {script.source === 'user' && (
                          <div className="script-library-item-actions">
                            <span className="eco-meta-label">
                              Updated {formatShortTimestamp(script.updated_at)}
                            </span>
                            <button
                              type="button"
                              className="btn btn--xs btn--danger-subtle"
                              disabled={deletingName === script.name}
                              onClick={() => void handleDeleteScript(script.name)}
                            >
                              {deletingName === script.name ? 'Deleting…' : 'Delete'}
                            </button>
                          </div>
                        )}
                      </article>
                    );
                  })
                )}
              </div>
            </section>

            {/* Inline Hot-Reload Editor */}
            <form
              className="eco-card eco-form script-editor-pane"
              onSubmit={(event) => void handleSaveScript(event)}
              aria-label="Inline hot-reload script editor"
            >
              <div className="eco-card-header">
                <div>
                  <h3 className="eco-card-title">
                    {creatingNew
                      ? 'New Hot-Reload Script'
                      : `Inline Editor · ${loadedRecord?.name ?? editorName}`}
                  </h3>
                  <p className="eco-card-subtitle">
                    Save live via <code>POST /v1/scripts</code> with ZERO daemon restart.
                  </p>
                </div>
                <div className="eco-inline-group">
                  {editorDirty && <span className="eco-pill eco-pill--gold">UNSAVED</span>}
                  {loadedRecord?.path && (
                    <code className="eco-preflight-id" title={loadedRecord.path}>
                      {loadedRecord.path}
                    </code>
                  )}
                </div>
              </div>

              {loadingRecord ? (
                <p className="ep-empty-note">Loading script record…</p>
              ) : (
                <>
                  <div className="watch-form-grid">
                    <div className="eco-field-group">
                      <label htmlFor="script-editor-name" className="eco-field-label">
                        Script Name (ID)
                      </label>
                      <input
                        id="script-editor-name"
                        type="text"
                        className="eco-input"
                        value={editorName}
                        onChange={(e) => {
                          setEditorName(e.target.value);
                          setEditorDirty(true);
                        }}
                        placeholder="my-restock-pipeline"
                        disabled={saving}
                      />
                    </div>

                    <div className="eco-field-group">
                      <label htmlFor="script-editor-kind" className="eco-field-label">
                        Runtime Kind
                      </label>
                      <select
                        id="script-editor-kind"
                        className="eco-select"
                        value={editorKind}
                        onChange={(e) => handleEditorKindChange(e.target.value as ScriptKind)}
                        disabled={saving}
                      >
                        {SCRIPT_KINDS.map((k) => (
                          <option key={k.id} value={k.id}>
                            {k.label}
                          </option>
                        ))}
                      </select>
                    </div>

                    <div className="eco-field-group">
                      <label htmlFor="script-editor-desc" className="eco-field-label">
                        Description
                      </label>
                      <input
                        id="script-editor-desc"
                        type="text"
                        className="eco-input"
                        value={editorDescription}
                        onChange={(e) => {
                          setEditorDescription(e.target.value);
                          setEditorDirty(true);
                        }}
                        placeholder="Zero-browser HTTP/2 workflow…"
                        disabled={saving}
                      />
                    </div>

                    <div className="eco-field-group">
                      <label htmlFor="script-editor-tags" className="eco-field-label">
                        Tags (comma-separated)
                      </label>
                      <input
                        id="script-editor-tags"
                        type="text"
                        className="eco-input"
                        value={editorTags}
                        onChange={(e) => {
                          setEditorTags(e.target.value);
                          setEditorDirty(true);
                        }}
                        placeholder="zero-browser, restock"
                        disabled={saving}
                      />
                    </div>
                  </div>

                  <div className="eco-field-group">
                    <div className="eco-result-header">
                      <label htmlFor="script-editor-body" className="eco-field-label">
                        {editorKind === 'protocol_pipeline'
                          ? 'Protocol Pipeline Definition (JSON)'
                          : `${scriptKindLabel(editorKind)} Source Code`}
                      </label>
                      {editorKind === 'protocol_pipeline' && (
                        <button
                          type="button"
                          className="btn btn--xs"
                          onClick={handleFormatPipelineJson}
                        >
                          Format JSON
                        </button>
                      )}
                    </div>
                    <textarea
                      id="script-editor-body"
                      className="eco-textarea script-code-textarea"
                      rows={11}
                      spellCheck={false}
                      value={editorBody}
                      onChange={(e) => {
                        setEditorBody(e.target.value);
                        setEditorDirty(true);
                      }}
                      disabled={saving}
                    />
                  </div>

                  <div className="watch-submit-footer">
                    <span className="eco-meta-label">
                      {isBuiltinSelected
                        ? 'Tip: change Script Name to save a custom user variant, or run directly below.'
                        : 'Saves directly to ~/.sahasra/scripts/ & hot-reloads immediately.'}
                    </span>
                    <div className="eco-inline-group">
                      {loadedRecord?.source === 'user' && (
                        <button
                          type="button"
                          className="btn btn--xs btn--danger-subtle"
                          disabled={deletingName === loadedRecord.name || saving}
                          onClick={() => void handleDeleteScript(loadedRecord.name)}
                        >
                          Delete Script
                        </button>
                      )}
                      <button
                        type="submit"
                        className="btn btn--xs btn--gold"
                        disabled={saving}
                      >
                        {saving ? 'Hot-Reloading…' : 'Save & Hot-Reload (0 Restart)'}
                      </button>
                    </div>
                  </div>
                </>
              )}
            </form>
          </div>

          {/* Instant Zero-Browser Runner */}
          <section className="eco-card" aria-label="Instant zero-browser runner">
            <div className="eco-card-header">
              <div>
                <h3 className="eco-card-title">Instant Zero-Browser Runner</h3>
                <p className="eco-card-subtitle">
                  Execute directly over Rustls HTTP/2 or sandboxed script runtime with optional
                  Vault Cookie Bridge from an existing Browser Hand.
                </p>
              </div>
              <span className="eco-pill eco-pill--jade">
                Target:{' '}
                {runInlineBuffer || creatingNew || !selectedName
                  ? `Inline (${scriptKindLabel(editorKind)})`
                  : selectedName}
              </span>
            </div>

            <div className="watch-form-grid">
              <div className="eco-field-group">
                <label htmlFor="script-run-enclave" className="eco-field-label">
                  Enclave (NetPolicyGuard Scope)
                </label>
                <select
                  id="script-run-enclave"
                  className="eco-select"
                  value={runEnclave}
                  onChange={(e) => setRunEnclave(e.target.value)}
                  disabled={running}
                >
                  {enclaveOptions.map((enc) => (
                    <option key={enc} value={enc}>
                      {enc}
                    </option>
                  ))}
                </select>
              </div>

              <div className="eco-field-group">
                <label htmlFor="script-run-source-hand" className="eco-field-label">
                  Source Hand (Optional Vault Cookie Bridge)
                </label>
                <select
                  id="script-run-source-hand"
                  className="eco-select"
                  value={sourceHandId}
                  onChange={(e) => setSourceHandId(e.target.value)}
                  disabled={running}
                >
                  <option value="">None (Fresh Enclave Cookie Jar)</option>
                  {browserHands.map((hand) => (
                    <option key={hand.hand_id} value={hand.hand_id}>
                      {hand.hand_id} · {hand.name} ({hand.enclave})
                    </option>
                  ))}
                </select>
              </div>

              <div className="eco-field-group watch-form-span-2">
                <label htmlFor="script-run-vars" className="eco-field-label">
                  Template Variables (one <code>key=value</code> per line)
                </label>
                <textarea
                  id="script-run-vars"
                  className="eco-textarea script-vars-textarea"
                  rows={3}
                  spellCheck={false}
                  value={varsInput}
                  onChange={(e) => setVarsInput(e.target.value)}
                  placeholder={'sku=KEYCAP-A1\nqty=1'}
                  disabled={running}
                />
              </div>
            </div>

            <div className="watch-submit-footer">
              <div className="eco-inline-group">
                <label className="eco-inline-check">
                  <input
                    type="checkbox"
                    checked={materializeBrowserOnHandoff}
                    onChange={(e) => setMaterializeBrowserOnHandoff(e.target.checked)}
                    disabled={running}
                  />
                  <span>Materialize browser only on payment handoff</span>
                </label>

                <label className="eco-inline-check">
                  <input
                    type="checkbox"
                    checked={notifyDesktop}
                    onChange={(e) => setNotifyDesktop(e.target.checked)}
                    disabled={running}
                  />
                  <span>Desktop notification</span>
                </label>

                {selectedName && !creatingNew && (
                  <label className="eco-inline-check">
                    <input
                      type="checkbox"
                      checked={runInlineBuffer}
                      onChange={(e) => setRunInlineBuffer(e.target.checked)}
                      disabled={running}
                    />
                    <span>Run unsaved inline editor buffer</span>
                  </label>
                )}
              </div>

              <button
                type="button"
                className="btn btn--jade btn--xs script-run-cta"
                disabled={running}
                onClick={() => void handleRunScript()}
              >
                {running ? 'Executing (0-Browser)…' : '▶ Run Script (0-Browser)'}
              </button>
            </div>
          </section>

          {/* Execution Telemetry Panel */}
          <section className="eco-card" aria-label="Script execution telemetry">
            <div className="eco-card-header">
              <div>
                <h3 className="eco-card-title">Execution Telemetry</h3>
                <p className="eco-card-subtitle">
                  Live latency, browser launch status, per-step HTTP trace, extracted variables, and
                  human takeover handoff.
                </p>
              </div>
              {lastResult && (
                <div className="eco-inline-group">
                  <span
                    className={`eco-pill ${
                      lastResult.browser_launched ? 'eco-pill--gold' : 'eco-pill--emerald'
                    }`}
                  >
                    {lastResult.browser_launched ? 'Browser Materialized' : '0 Chromium'}
                  </span>
                  <span
                    className={`eco-pill ${handoffActionPillClass(lastResult.handoff_action)}`}
                  >
                    {handoffActionLabel(lastResult.handoff_action)}
                  </span>
                </div>
              )}
            </div>

            {!lastResult ? (
              <p className="ep-empty-note">
                Click &ldquo;Run Script (0-Browser)&rdquo; above to inspect zero-browser latency,
                step telemetry, extracted variables, and payment handoff.
              </p>
            ) : (
              <div className="script-telemetry-stack">
                {/* Prominent 1-Click Takeover & Pay / Verification Handoff Banner */}
                {lastResult.handoff_action === 'handoff_payment' && (
                  <div className="script-handoff-banner script-handoff-banner--payment">
                    <div className="script-handoff-copy">
                      <span className="eco-pill eco-pill--gold">PAYMENT HANDOFF REQUIRED</span>
                      <p className="watch-safety-copy">
                        Pre-payment pipeline succeeded
                        {lastResult.order_id ? ` (${lastResult.order_id})` : ''}. Sahasra never
                        auto-pays — click to open Focus Takeover and complete payment securely.
                      </p>
                    </div>
                    <button
                      type="button"
                      className="btn btn--gold btn--xs watch-takeover-cta"
                      onClick={() => void onTakeoverScriptHand(lastResult)}
                    >
                      Takeover &amp; Pay{lastResult.hand_id ? ` (${lastResult.hand_id})` : ''}
                    </button>
                  </div>
                )}

                {lastResult.handoff_action === 'halt_verification' && (
                  <div className="script-handoff-banner script-handoff-banner--verify">
                    <div className="script-handoff-copy">
                      <span className="eco-pill eco-pill--crimson">
                        HALTED · HUMAN VERIFICATION
                      </span>
                      <p className="watch-safety-copy">
                        Challenge detected and halted cleanly (never bypasses CAPTCHAs). Take over
                        manually to resolve verification.
                      </p>
                    </div>
                    <button
                      type="button"
                      className="btn btn--crimson btn--xs watch-takeover-cta"
                      onClick={() => void onTakeoverScriptHand(lastResult)}
                    >
                      Resolve Verification{lastResult.hand_id ? ` (${lastResult.hand_id})` : ''}
                    </button>
                  </div>
                )}

                {/* Key Telemetry Metrics */}
                <div className="watch-telemetry-grid">
                  <div
                    className={`watch-metric-cell ${
                      !lastResult.browser_launched ? 'watch-metric-cell--turbo' : ''
                    }`}
                  >
                    <span className="eco-meta-label">Browser Process</span>
                    <span className="watch-metric-val">
                      {lastResult.browser_launched ? 'Browser Materialized' : '0 Chromium'}
                    </span>
                  </div>
                  <div
                    className={`watch-metric-cell ${
                      lastResult.total_latency_ms < 20 ? 'watch-metric-cell--turbo' : ''
                    }`}
                  >
                    <span className="eco-meta-label">Total Latency</span>
                    <span className="watch-metric-val">
                      {lastResult.total_latency_ms} ms
                      {lastResult.total_latency_ms < 20 && (
                        <span className="watch-sub20-tag">&lt;20ms</span>
                      )}
                    </span>
                  </div>
                  <div className="watch-metric-cell">
                    <span className="eco-meta-label">Run ID / Enclave</span>
                    <span className="watch-metric-val">
                      {lastResult.run_id} · {lastResult.enclave}
                    </span>
                  </div>
                  <div className="watch-metric-cell">
                    <span className="eco-meta-label">Outcome / Exit</span>
                    <span className="watch-metric-val">
                      {lastResult.ok ? 'OK' : 'HALTED / ERR'}
                      {lastResult.exit_code !== null ? ` (exit ${lastResult.exit_code})` : ''}
                    </span>
                  </div>
                </div>

                {/* Order / Checkout / Hand Chips */}
                {(lastResult.hand_id || lastResult.order_id || lastResult.checkout_url) && (
                  <div className="watch-handoff-meta">
                    {lastResult.hand_id && (
                      <span className="eco-pill eco-pill--azure">
                        Hand: {lastResult.hand_id}
                      </span>
                    )}
                    {lastResult.order_id && (
                      <button
                        type="button"
                        className="eco-hash-badge"
                        onClick={() => void copyText(lastResult.order_id!, 'order ID')}
                      >
                        Order: {lastResult.order_id}
                      </button>
                    )}
                    {lastResult.checkout_url && (
                      <button
                        type="button"
                        className="eco-inline-cmd watch-checkout-chip"
                        onClick={() => void copyText(lastResult.checkout_url!, 'checkout URL')}
                      >
                        Checkout: {lastResult.checkout_url}
                      </button>
                    )}
                  </div>
                )}

                {lastResult.error && (
                  <p className="watch-task-error" role="alert">
                    Error: {lastResult.error}
                  </p>
                )}

                {/* Per-Step Execution Table */}
                {lastResult.steps.length > 0 && (
                  <div className="eco-table-wrap">
                    <table className="eco-table">
                      <thead>
                        <tr>
                          <th>Step</th>
                          <th>Method</th>
                          <th>Status</th>
                          <th>Latency</th>
                          <th>Extracted Keys</th>
                          <th>URL / Note</th>
                        </tr>
                      </thead>
                      <tbody>
                        {lastResult.steps.map((step, idx) => (
                          <tr key={`${step.name}-${idx}`}>
                            <td>
                              <code className="eco-engine-id">{step.name}</code>
                            </td>
                            <td>
                              <span className="eco-pill eco-pill--azure">{step.method}</span>
                            </td>
                            <td>
                              <span className={`eco-pill ${httpStatusPillClass(step.status_code)}`}>
                                {step.status_code ?? '—'}
                              </span>
                            </td>
                            <td>
                              <span className="eco-sub-mono">{step.latency_ms} ms</span>
                            </td>
                            <td>
                              {step.extracted_keys.length > 0 ? (
                                <div className="eco-chip-wrap">
                                  {step.extracted_keys.map((key) => (
                                    <span key={key} className="eco-perm-chip">
                                      {key}
                                    </span>
                                  ))}
                                </div>
                              ) : (
                                <span className="eco-meta-label">—</span>
                              )}
                            </td>
                            <td>
                              <div className="eco-stack-xs">
                                <code className="eco-path-code" title={step.url}>
                                  {step.url}
                                </code>
                                {step.error && (
                                  <span className="watch-task-error">{step.error}</span>
                                )}
                              </div>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}

                {/* Extracted Variables */}
                {extractedEntries.length > 0 && (
                  <div className="eco-subpanel">
                    <span className="eco-sub-heading">
                      Extracted Variables ({extractedEntries.length})
                    </span>
                    <div className="eco-chip-wrap">
                      {extractedEntries.map(([k, v]) => (
                        <button
                          key={k}
                          type="button"
                          className="eco-hash-badge"
                          onClick={() => void copyText(v, `variable ${k}`)}
                          title={`Click to copy ${k}`}
                        >
                          {k}={v}
                        </button>
                      ))}
                    </div>
                  </div>
                )}

                {/* Stdout / Stderr */}
                {(lastResult.stdout || lastResult.stderr) && (
                  <div className="eco-code-panel">
                    <div className="eco-code-toolbar">
                      <span className="eco-sub-heading">Script Output (stdout / stderr)</span>
                      <button
                        type="button"
                        className="btn btn--xs"
                        onClick={() =>
                          void copyText(
                            [lastResult.stdout, lastResult.stderr].filter(Boolean).join('\n'),
                            'script output'
                          )
                        }
                      >
                        Copy Output
                      </button>
                    </div>
                    {lastResult.stdout && (
                      <pre className="eco-code-pre">{lastResult.stdout}</pre>
                    )}
                    {lastResult.stderr && (
                      <pre className="eco-code-pre script-stderr-pre">{lastResult.stderr}</pre>
                    )}
                  </div>
                )}
              </div>
            )}
          </section>
        </div>
      </aside>
    </div>
  );
}
