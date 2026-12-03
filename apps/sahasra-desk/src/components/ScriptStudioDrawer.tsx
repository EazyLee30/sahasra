import { type FormEvent, useCallback, useEffect, useMemo, useState } from 'react';
import { serializeProtocolPipelineToToml } from '../data/demo-fixtures';
import { type DaemonControlClient, parseProtocolPipelineInput } from '../lib/daemon-client';
import type {
  ConnectionMode,
  HandSummary,
  SaveScriptRequestDto,
  ScriptHandoffAction,
  ScriptKind,
  ScriptRecordDto,
  ScriptRecordingStatus,
  ScriptRunRequestDto,
  ScriptRunResultDto,
  ScriptSummaryDto,
  StopScriptRecordingResponse,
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

export function parseHostFilterInput(raw: string): string[] {
  const hosts: string[] = [];
  for (const token of raw.split(/[,\n]+/)) {
    const cleaned = token
      .trim()
      .replace(/^https?:\/\//i, '')
      .replace(/\/.*$/, '')
      .trim();
    if (cleaned.length > 0 && !hosts.includes(cleaned)) {
      hosts.push(cleaned);
    }
  }
  return hosts;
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

  const fullBrowserHands = useMemo(
    () =>
      hands.filter(
        (hand) =>
          hand.kind === 'browser' &&
          hand.engine_mode === 'full' &&
          hand.state !== 'Closed' &&
          hand.state !== 'Hibernated' &&
          hand.state !== 'Failed'
      ),
    [hands]
  );

  // Library & editor state
  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [loadedRecord, setLoadedRecord] = useState<ScriptRecordDto | null>(null);
  const [creatingNew, setCreatingNew] = useState(false);

  const [editorName, setEditorName] = useState('my-restock-pipeline');
  const [editorKind, setEditorKind] = useState<ScriptKind>('protocol_pipeline');
  const [editorFormat, setEditorFormat] = useState<'json' | 'toml'>('json');
  const [editorDescription, setEditorDescription] = useState('');
  const [editorTags, setEditorTags] = useState('zero-browser, hot-reload');
  const [editorBody, setEditorBody] = useState<string>(NEW_SCRIPT_TEMPLATES.protocol_pipeline);
  const [editorDirty, setEditorDirty] = useState(false);

  // Wave G Zero-Browser Recorder state
  const [recorderExpanded, setRecorderExpanded] = useState(true);
  const [recorderHandId, setRecorderHandId] = useState('');
  const [recorderHostsInput, setRecorderHostsInput] = useState('');
  const [recorderIgnoreStatic, setRecorderIgnoreStatic] = useState(true);
  const [recorderSaveCookiesToVault, setRecorderSaveCookiesToVault] = useState(true);
  const [recorderScriptName, setRecorderScriptName] = useState('');
  const [recordingStarting, setRecordingStarting] = useState(false);
  const [recordingStopping, setRecordingStopping] = useState(false);
  const [activeRecorderHandId, setActiveRecorderHandId] = useState<string | null>(null);
  const [recordingStatus, setRecordingStatus] = useState<ScriptRecordingStatus | null>(null);
  const [lastSynthesis, setLastSynthesis] = useState<StopScriptRecordingResponse | null>(null);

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
    setEditorFormat('json');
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

  // Keep recorder Full Hand selector pointing at a valid live Full Hand when not recording
  useEffect(() => {
    if (!open || activeRecorderHandId) {
      return;
    }
    if (
      fullBrowserHands.length > 0 &&
      (!recorderHandId || !fullBrowserHands.some((h) => h.hand_id === recorderHandId))
    ) {
      setRecorderHandId(fullBrowserHands[0]!.hand_id);
    } else if (fullBrowserHands.length === 0 && recorderHandId) {
      setRecorderHandId('');
    }
  }, [open, activeRecorderHandId, fullBrowserHands, recorderHandId]);

  // Poll GET /v1/hands/{id}/record/status every 1.5s while a recording session is active
  const isRecordingActive = Boolean(activeRecorderHandId && recordingStatus?.recording);
  useEffect(() => {
    if (!open || !isRecordingActive || !activeRecorderHandId) {
      return;
    }
    let cancelled = false;
    let inFlight = false;
    const handToPoll = activeRecorderHandId;

    const timer = window.setInterval(() => {
      if (cancelled || inFlight) {
        return;
      }
      inFlight = true;
      void daemonClient
        .getScriptRecordingStatus(handToPoll)
        .then((nextStatus) => {
          if (cancelled) {
            return;
          }
          setRecordingStatus(nextStatus);
          if (!nextStatus.recording) {
            setActiveRecorderHandId(null);
          }
        })
        .catch(() => {
          // Preserve current UI state across transient poll errors.
        })
        .finally(() => {
          inFlight = false;
        });
    }, 1500);

    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [open, isRecordingActive, activeRecorderHandId, daemonClient]);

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
    setEditorFormat('json');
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
    if (nextKind === 'protocol_pipeline') {
      setEditorFormat('json');
    }
    setEditorDirty(true);
    if (creatingNew || !editorBody.trim()) {
      setEditorBody(NEW_SCRIPT_TEMPLATES[nextKind]);
    }
  };

  const handleFormatPipeline = () => {
    if (editorKind !== 'protocol_pipeline') {
      return;
    }
    try {
      const parsed = parseProtocolPipelineInput(editorBody);
      if (editorFormat === 'toml') {
        setEditorBody(serializeProtocolPipelineToToml(parsed));
      } else {
        setEditorBody(JSON.stringify(parsed, null, 2));
      }
      setError(null);
    } catch (err) {
      setError(
        `Invalid pipeline ${editorFormat.toUpperCase()}: ${
          err instanceof Error ? err.message : 'syntax error'
        }`
      );
    }
  };

  const handleTogglePipelineFormat = () => {
    if (editorKind !== 'protocol_pipeline') {
      return;
    }
    try {
      const parsed = parseProtocolPipelineInput(editorBody);
      if (editorFormat === 'toml') {
        setEditorBody(JSON.stringify(parsed, null, 2));
        setEditorFormat('json');
      } else {
        setEditorBody(serializeProtocolPipelineToToml(parsed));
        setEditorFormat('toml');
      }
      setError(null);
    } catch (err) {
      setError(
        `Cannot convert pipeline format: ${err instanceof Error ? err.message : 'syntax error'}`
      );
    }
  };

  const handleStartRecording = async () => {
    if (recordingStarting || isRecordingActive) {
      return;
    }
    const targetHandId = recorderHandId.trim();
    if (!targetHandId) {
      setError('Select a live Full Browser Hand to start network recording.');
      return;
    }

    const includeHosts = parseHostFilterInput(recorderHostsInput);
    setRecordingStarting(true);
    setError(null);
    setNotice(null);
    try {
      const status = await daemonClient.startScriptRecording(targetHandId, {
        ...(includeHosts.length > 0 ? { include_hosts: includeHosts } : {}),
        ignore_static_assets: recorderIgnoreStatic,
      });
      setRecordingStatus(status);
      setActiveRecorderHandId(status.hand_id);
      setLastSynthesis(null);
      setNotice(
        `Recording live browser API traffic on ${status.hand_id} (polling every 1.5s${
          includeHosts.length > 0 ? ` · hosts: ${includeHosts.join(', ')}` : ''
        }).`
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to start browser script recording.');
    } finally {
      setRecordingStarting(false);
    }
  };

  const handleStopRecording = async () => {
    const targetHandId = activeRecorderHandId ?? recorderHandId.trim();
    if (recordingStopping || !targetHandId) {
      return;
    }

    const cleanTargetScriptName = recorderScriptName.trim();
    const shouldSave = cleanTargetScriptName.length > 0;
    setRecordingStopping(true);
    setError(null);
    setNotice(null);
    try {
      const synthesized = await daemonClient.stopScriptRecording(targetHandId, {
        ...(shouldSave ? { script_name: cleanTargetScriptName } : {}),
        description: `Zero-browser pipeline recorded from ${targetHandId}`,
        save_script: shouldSave,
        save_cookies_to_vault: recorderSaveCookiesToVault,
      });
      setActiveRecorderHandId(null);
      setRecordingStatus((prev) => (prev ? { ...prev, recording: false } : prev));
      setLastSynthesis(synthesized);

      // Auto-load the synthesized pipeline_toml directly into the Script Studio editor
      const generatedToml =
        synthesized.pipeline_toml.trim().length > 0
          ? synthesized.pipeline_toml
          : serializeProtocolPipelineToToml(synthesized.pipeline);
      const effectiveName =
        synthesized.saved_script_name ??
        (cleanTargetScriptName || `recorded-${synthesized.hand_id}-pipeline`);

      setEditorKind('protocol_pipeline');
      setEditorFormat('toml');
      setEditorName(effectiveName);
      setEditorDescription(
        `Zero-browser pipeline recorded from ${synthesized.hand_id} (${synthesized.synthesized_steps} steps)`
      );
      setEditorTags('zero-browser, recorded, hot-reload');
      setEditorBody(generatedToml);
      setRunEnclave(synthesized.enclave || runEnclave);

      const rawVars = synthesized.pipeline.vars;
      if (rawVars && typeof rawVars === 'object' && !Array.isArray(rawVars)) {
        const varLines = Object.entries(rawVars as Record<string, unknown>)
          .filter(([, v]) => v !== null && v !== undefined)
          .map(([k, v]) => `${k}=${String(v)}`);
        if (varLines.length > 0) {
          setVarsInput(varLines.join('\n'));
        }
      }

      if (synthesized.saved_script_name) {
        const refreshed = await daemonClient.listScripts();
        onScriptsChanged(refreshed);
        const savedRecord = await daemonClient.getScript(synthesized.saved_script_name);
        setLoadedRecord(savedRecord);
        setSelectedName(synthesized.saved_script_name);
        setCreatingNew(false);
        setEditorDirty(false);
        setRunInlineBuffer(false);
      } else {
        setLoadedRecord(null);
        setSelectedName(null);
        setCreatingNew(true);
        setEditorDirty(true);
        setRunInlineBuffer(true);
      }

      setNotice(
        `Synthesized ${synthesized.synthesized_steps}-step Zero-Browser Pipeline (${synthesized.extracted_variables.length} vars, ${synthesized.cookies_captured} cookies${
          synthesized.cookies_saved_to_vault ? ' saved to Vault' : ''
        }) and loaded TOML into Script Studio${
          synthesized.saved_script_name ? ` (saved as "${synthesized.saved_script_name}")` : ''
        }.`
      );
    } catch (err) {
      setError(
        err instanceof Error ? err.message : 'Failed to stop recording & synthesize pipeline.'
      );
    } finally {
      setRecordingStopping(false);
    }
  };

  const handleRunSynthesizedZeroBrowser = async () => {
    if (running || !lastSynthesis) {
      return;
    }

    const parsedVars = parseKeyValueLines(varsInput);
    const req: ScriptRunRequestDto = {
      enclave: lastSynthesis.enclave || runEnclave.trim() || 'shop',
      ...(Object.keys(parsedVars).length > 0 ? { vars: parsedVars } : {}),
      materialize_browser_on_handoff: false,
      notify_desktop: notifyDesktop,
    };

    if (lastSynthesis.saved_script_name && !editorDirty) {
      req.script_name = lastSynthesis.saved_script_name;
    } else {
      req.kind = 'protocol_pipeline';
      try {
        req.pipeline = parseProtocolPipelineInput(editorBody);
      } catch {
        req.pipeline = lastSynthesis.pipeline;
      }
    }

    setRunning(true);
    setError(null);
    setNotice(null);
    try {
      const result = await daemonClient.runScriptHand(req);
      setLastResult(result);
      setNotice(
        `Zero-Browser run ${result.run_id} finished in ${result.total_latency_ms}ms with 0 Chromium processes (~2–8 MiB RAM).`
      );
    } catch (err) {
      setError(
        err instanceof Error ? err.message : 'Zero-browser execution of synthesized pipeline failed.'
      );
    } finally {
      setRunning(false);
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
        pipeline = parseProtocolPipelineInput(editorBody);
      } catch (err) {
        setError(
          `Pipeline ${editorFormat.toUpperCase()} parse error: ${
            err instanceof Error ? err.message : 'invalid definition'
          }`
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
          req.pipeline = parseProtocolPipelineInput(editorBody);
        } catch (err) {
          setError(
            `Inline pipeline ${editorFormat.toUpperCase()} error: ${
              err instanceof Error ? err.message : 'invalid definition'
            }`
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
              WAVE G · ZERO-BROWSER SCRIPT STUDIO · RECORDER &amp; HOT-RELOAD ENGINE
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

          {/* Wave G — Record from Browser Hand (Zero-Browser Pipeline Synthesizer) */}
          <section
            className={`eco-card recorder-card ${
              isRecordingActive ? 'recorder-card--recording' : ''
            }`}
            aria-label="Record from Browser Hand"
          >
            <div className="eco-card-header">
              <div>
                <div className="eco-inline-group">
                  <h3 className="eco-card-title">Record from Browser Hand</h3>
                  {isRecordingActive ? (
                    <span className="recorder-rec-badge" role="status" aria-live="polite">
                      <span className="recorder-rec-dot" aria-hidden="true" />
                      REC · {activeRecorderHandId}
                    </span>
                  ) : (
                    <span className="eco-pill eco-pill--gold">CDP → 0-BROWSER TOML</span>
                  )}
                </div>
                <p className="eco-card-subtitle">
                  Capture live API exchanges from any Full Chromium Hand, auto-extract{' '}
                  <code>{'{{vars}}'}</code> &amp; Vault cookies, and synthesize a zero-browser{' '}
                  <code>ProtocolPipeline</code>.
                </p>
              </div>
              <div className="eco-inline-group">
                {recordingStatus && (
                  <span className="eco-pill eco-pill--jade">
                    {recordingStatus.captured_count} API · {recordingStatus.ignored_static_count}{' '}
                    static ignored
                  </span>
                )}
                <button
                  type="button"
                  className="btn btn--xs"
                  aria-expanded={recorderExpanded}
                  onClick={() => setRecorderExpanded((prev) => !prev)}
                >
                  {recorderExpanded ? 'Collapse' : 'Expand'}
                </button>
              </div>
            </div>

            {recorderExpanded && (
              <div className="recorder-body">
                <div className="watch-form-grid">
                  <div className="eco-field-group">
                    <label htmlFor="recorder-hand-select" className="eco-field-label">
                      Live Full Browser Hand
                    </label>
                    <select
                      id="recorder-hand-select"
                      className="eco-select"
                      value={recorderHandId}
                      onChange={(e) => setRecorderHandId(e.target.value)}
                      disabled={isRecordingActive || recordingStarting || recordingStopping}
                    >
                      {fullBrowserHands.length === 0 ? (
                        <option value="">No live Full Hands available</option>
                      ) : (
                        fullBrowserHands.map((hand) => (
                          <option key={hand.hand_id} value={hand.hand_id}>
                            {hand.hand_id} · {hand.name} ({hand.enclave} · {hand.state})
                          </option>
                        ))
                      )}
                    </select>
                  </div>

                  <div className="eco-field-group">
                    <label htmlFor="recorder-script-name" className="eco-field-label">
                      Target Script Name (optional — auto-saves if set)
                    </label>
                    <input
                      id="recorder-script-name"
                      type="text"
                      className="eco-input"
                      value={recorderScriptName}
                      onChange={(e) => setRecorderScriptName(e.target.value)}
                      placeholder="recorded-checkout-pipeline"
                      disabled={recordingStopping}
                    />
                  </div>

                  <div className="eco-field-group watch-form-span-2">
                    <label htmlFor="recorder-host-filter" className="eco-field-label">
                      Host Filter (optional comma-separated hosts, e.g.{' '}
                      <code>api.shop.example.com, checkout.example.com</code>)
                    </label>
                    <input
                      id="recorder-host-filter"
                      type="text"
                      className="eco-input"
                      value={recorderHostsInput}
                      onChange={(e) => setRecorderHostsInput(e.target.value)}
                      placeholder="Leave blank to capture all non-static API hosts"
                      disabled={isRecordingActive || recordingStarting || recordingStopping}
                    />
                  </div>
                </div>

                <div className="watch-submit-footer">
                  <div className="eco-inline-group">
                    <label className="eco-inline-check">
                      <input
                        type="checkbox"
                        checked={recorderIgnoreStatic}
                        onChange={(e) => setRecorderIgnoreStatic(e.target.checked)}
                        disabled={isRecordingActive || recordingStarting || recordingStopping}
                      />
                      <span>Ignore static assets</span>
                    </label>

                    <label className="eco-inline-check">
                      <input
                        type="checkbox"
                        checked={recorderSaveCookiesToVault}
                        onChange={(e) => setRecorderSaveCookiesToVault(e.target.checked)}
                        disabled={recordingStopping}
                      />
                      <span>Save cookies to Vault</span>
                    </label>
                  </div>

                  <div className="eco-inline-group">
                    {!isRecordingActive ? (
                      <button
                        type="button"
                        className="btn btn--crimson btn--xs recorder-start-cta"
                        disabled={
                          fullBrowserHands.length === 0 ||
                          !recorderHandId ||
                          recordingStarting ||
                          recordingStopping
                        }
                        onClick={() => void handleStartRecording()}
                      >
                        {recordingStarting ? 'Arming Recorder…' : '● Start Recording'}
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="btn btn--gold btn--xs recorder-stop-cta"
                        disabled={recordingStopping}
                        onClick={() => void handleStopRecording()}
                      >
                        {recordingStopping
                          ? 'Synthesizing Pipeline…'
                          : '■ Stop & Generate Zero-Browser Pipeline'}
                      </button>
                    )}
                  </div>
                </div>

                {/* Live Recording Metrics & Captured API Exchange Table */}
                {recordingStatus && (
                  <div className="recorder-live-panel">
                    <div className="watch-telemetry-grid">
                      <div
                        className={`watch-metric-cell ${
                          recordingStatus.recording ? 'recorder-metric-cell--rec' : ''
                        }`}
                      >
                        <span className="eco-meta-label">Recorder State</span>
                        <span className="watch-metric-val">
                          {recordingStatus.recording
                            ? `LIVE · ${recordingStatus.hand_id}`
                            : `STOPPED · ${recordingStatus.hand_id}`}
                        </span>
                      </div>
                      <div className="watch-metric-cell watch-metric-cell--turbo">
                        <span className="eco-meta-label">Captured API Calls</span>
                        <span className="watch-metric-val">
                          {recordingStatus.captured_count} / {recordingStatus.max_entries}
                        </span>
                      </div>
                      <div className="watch-metric-cell">
                        <span className="eco-meta-label">Ignored Static Assets</span>
                        <span className="watch-metric-val">
                          {recordingStatus.ignored_static_count}
                        </span>
                      </div>
                      <div className="watch-metric-cell">
                        <span className="eco-meta-label">Started At</span>
                        <span className="watch-metric-val">
                          {formatShortTimestamp(recordingStatus.started_at)}
                        </span>
                      </div>
                    </div>

                    {recordingStatus.captured_requests.length === 0 ? (
                      <p className="ep-empty-note">
                        Waiting for XHR / Fetch API traffic on{' '}
                        <code>{recordingStatus.hand_id}</code>… Interact with the Browser Hand, then
                        click &ldquo;Stop &amp; Generate Zero-Browser Pipeline&rdquo;.
                      </p>
                    ) : (
                      <div className="eco-table-wrap recorder-exchange-table-wrap">
                        <table className="eco-table">
                          <thead>
                            <tr>
                              <th>#</th>
                              <th>Method</th>
                              <th>Status</th>
                              <th>URL</th>
                              <th>Duration</th>
                            </tr>
                          </thead>
                          <tbody>
                            {recordingStatus.captured_requests.map((ex) => (
                              <tr key={`${ex.seq}-${ex.url}`}>
                                <td>
                                  <span className="eco-sub-mono">{ex.seq}</span>
                                </td>
                                <td>
                                  <span className="eco-pill eco-pill--azure">{ex.method}</span>
                                </td>
                                <td>
                                  <span className={`eco-pill ${httpStatusPillClass(ex.status)}`}>
                                    {ex.status ?? '—'}
                                  </span>
                                </td>
                                <td>
                                  <code className="eco-path-code" title={ex.url}>
                                    {ex.url}
                                  </code>
                                </td>
                                <td>
                                  <span className="eco-sub-mono">
                                    {ex.duration_ms !== null ? `${ex.duration_ms} ms` : '—'}
                                  </span>
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    )}
                  </div>
                )}

                {/* Synthesis Summary Card + 1-Click Zero-Browser Run CTA */}
                {lastSynthesis && (
                  <div className="recorder-synthesis-panel" role="region" aria-label="Synthesis summary">
                    <div className="recorder-synthesis-header">
                      <div className="eco-inline-group">
                        <span className="eco-pill eco-pill--jade">
                          {lastSynthesis.synthesized_steps} SYNTHESIZED STEPS
                        </span>
                        <span
                          className={`eco-pill ${
                            lastSynthesis.cookies_saved_to_vault
                              ? 'eco-pill--gold'
                              : 'eco-pill--muted'
                          }`}
                        >
                          {lastSynthesis.cookies_saved_to_vault
                            ? `VAULT · ${lastSynthesis.cookies_captured} COOKIES SAVED`
                            : `${lastSynthesis.cookies_captured} COOKIES CAPTURED`}
                        </span>
                        {lastSynthesis.saved_script_name && (
                          <span className="eco-pill eco-pill--emerald">
                            SAVED · {lastSynthesis.saved_script_name}
                          </span>
                        )}
                      </div>

                      <button
                        type="button"
                        className="btn btn--jade btn--xs recorder-run-zero-cta"
                        disabled={running}
                        onClick={() => void handleRunSynthesizedZeroBrowser()}
                      >
                        {running
                          ? 'Executing (0 Chromium)…'
                          : '▶ Run Zero-Browser Now (0 Chromium)'}
                      </button>
                    </div>

                    {lastSynthesis.vault_session_key && (
                      <div className="eco-inline-group">
                        <span className="eco-meta-label">Vault Session Key:</span>
                        <button
                          type="button"
                          className="eco-hash-badge"
                          onClick={() =>
                            void copyText(lastSynthesis.vault_session_key!, 'Vault session key')
                          }
                          title="Click to copy Vault session key"
                        >
                          {lastSynthesis.vault_session_key}
                        </button>
                      </div>
                    )}

                    {lastSynthesis.extracted_variables.length > 0 && (
                      <div className="eco-subpanel">
                        <span className="eco-sub-heading">
                          Auto-Extracted Variables ({lastSynthesis.extracted_variables.length})
                        </span>
                        <div className="eco-chip-wrap">
                          {lastSynthesis.extracted_variables.map((varName) => (
                            <span key={varName} className="recorder-var-chip">
                              {`{{${varName}}}`}
                            </span>
                          ))}
                        </div>
                      </div>
                    )}

                    {lastSynthesis.warnings.length > 0 && (
                      <div className="recorder-warnings-box" role="note">
                        <span className="eco-sub-heading">
                          Synthesis Warnings ({lastSynthesis.warnings.length})
                        </span>
                        <ul className="recorder-warnings-list">
                          {lastSynthesis.warnings.map((warning, idx) => (
                            <li key={`${idx}-${warning}`}>{warning}</li>
                          ))}
                        </ul>
                      </div>
                    )}
                  </div>
                )}
              </div>
            )}
          </section>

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
                          ? `Protocol Pipeline Definition (${editorFormat.toUpperCase()})`
                          : `${scriptKindLabel(editorKind)} Source Code`}
                      </label>
                      {editorKind === 'protocol_pipeline' && (
                        <div className="eco-inline-group">
                          <button
                            type="button"
                            className="btn btn--xs"
                            onClick={handleTogglePipelineFormat}
                          >
                            Switch to {editorFormat === 'toml' ? 'JSON' : 'TOML'}
                          </button>
                          <button
                            type="button"
                            className="btn btn--xs"
                            onClick={handleFormatPipeline}
                          >
                            Format {editorFormat.toUpperCase()}
                          </button>
                        </div>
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
