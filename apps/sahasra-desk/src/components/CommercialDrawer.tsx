import { useState } from 'react';
import type { DaemonControlClient } from '../lib/daemon-client';
import type {
  ConnectionMode,
  Edition,
  LicenseStatusResponse,
  LicenseVerifyResponseDto,
} from '../types/control-plane';
import {
  EDITION_CATALOG,
  editionDisplayName,
  validateOfflineLicensePreview,
} from '../data/demo-fixtures';

export interface CommercialDrawerProps {
  open: boolean;
  connectionMode: ConnectionMode;
  daemonClient: DaemonControlClient;
  licenseStatus: LicenseStatusResponse;
  onClose: () => void;
  onPreviewEdition: (
    edition: Edition,
    options?: { licenseId?: string | null; note?: string }
  ) => void;
  onLicenseActivated: (result: LicenseVerifyResponseDto) => void;
}

export interface CommercialLicenseActionOutcome {
  ok: boolean;
  message: string;
  result: LicenseVerifyResponseDto | null;
  activated: boolean;
}

function formatLicenseDate(ts: string | null | undefined): string {
  if (!ts) {
    return 'Perpetual / None';
  }
  const parsed = new Date(ts);
  if (Number.isNaN(parsed.getTime())) {
    return ts;
  }
  return parsed.toISOString().slice(0, 10);
}

/**
 * Verifies an offline signed license token against the live daemon without mutating the active edition.
 */
export async function runCommercialLicenseVerify(
  daemonClient: Pick<DaemonControlClient, 'verifyLicenseKey'>,
  rawLicenseKey: string
): Promise<CommercialLicenseActionOutcome> {
  const trimmed = rawLicenseKey.trim();
  if (!trimmed) {
    return {
      ok: false,
      message: 'Paste a signed SAHASRA-LIC-V1... offline license key before verifying.',
      result: null,
      activated: false,
    };
  }
  try {
    const res = await daemonClient.verifyLicenseKey(trimmed);
    return {
      ok: res.valid,
      message:
        res.message ||
        (res.valid
          ? `Verified ${editionDisplayName(res.edition)} license.`
          : 'License key verification failed.'),
      result: res,
      activated: false,
    };
  } catch (err) {
    return {
      ok: false,
      message: err instanceof Error ? err.message : 'License verification failed.',
      result: null,
      activated: false,
    };
  }
}

/**
 * Activates an offline signed license token on the live daemon and propagates only accepted activations.
 */
export async function runCommercialLicenseActivate(
  daemonClient: Pick<DaemonControlClient, 'activateLicenseKey'>,
  rawLicenseKey: string,
  onLicenseActivated?: (result: LicenseVerifyResponseDto) => void
): Promise<CommercialLicenseActionOutcome> {
  const trimmed = rawLicenseKey.trim();
  if (!trimmed) {
    return {
      ok: false,
      message: 'Paste a signed SAHASRA-LIC-V1... offline license key before activating.',
      result: null,
      activated: false,
    };
  }
  try {
    const res = await daemonClient.activateLicenseKey(trimmed);
    if (res.valid && res.activated) {
      onLicenseActivated?.(res);
      return {
        ok: true,
        message: res.message || `Activated ${editionDisplayName(res.edition)} license.`,
        result: res,
        activated: true,
      };
    }
    return {
      ok: false,
      message: res.message || 'License activation rejected by daemon.',
      result: res,
      activated: false,
    };
  } catch (err) {
    return {
      ok: false,
      message: err instanceof Error ? err.message : 'License activation failed.',
      result: null,
      activated: false,
    };
  }
}

export function CommercialDrawer({
  open,
  connectionMode,
  daemonClient,
  licenseStatus,
  onClose,
  onPreviewEdition,
  onLicenseActivated,
}: CommercialDrawerProps) {
  const [licenseInput, setLicenseInput] = useState('');
  const [busyAction, setBusyAction] = useState<'verify' | 'activate' | null>(null);
  const [feedback, setFeedback] = useState<{ ok: boolean; message: string } | null>(null);
  const [verifyResult, setVerifyResult] = useState<LicenseVerifyResponseDto | null>(null);

  if (!open) {
    return null;
  }

  const isDemoMode = connectionMode === 'demo-simulation';
  const isLiveMode = !isDemoMode;
  const isBusy = busyAction !== null;
  const transportLabel = connectionMode === 'live-tauri' ? 'Tauri UDS' : 'HTTP';

  const runLiveLicenseAction = async (mode: 'verify' | 'activate') => {
    if (isBusy) {
      return;
    }
    setBusyAction(mode);
    try {
      const outcome =
        mode === 'verify'
          ? await runCommercialLicenseVerify(daemonClient, licenseInput)
          : await runCommercialLicenseActivate(daemonClient, licenseInput, onLicenseActivated);
      setVerifyResult(outcome.result);
      setFeedback({ ok: outcome.ok, message: outcome.message });
    } finally {
      setBusyAction(null);
    }
  };

  const handleVerifyOfflineKey = () => {
    const result = validateOfflineLicensePreview(licenseInput);
    setFeedback({ ok: result.ok, message: result.message });
    if (result.ok && result.edition) {
      onPreviewEdition(result.edition, {
        licenseId: result.licenseId ?? null,
        note: result.message,
      });
    }
  };

  const handleApplySampleKey = (sampleKey: string) => {
    setLicenseInput(sampleKey);
    const result = validateOfflineLicensePreview(sampleKey);
    setFeedback({ ok: result.ok, message: result.message });
    if (result.ok && result.edition) {
      onPreviewEdition(result.edition, {
        licenseId: result.licenseId ?? null,
        note: result.message,
      });
    }
  };

  const handleResetCommunity = () => {
    setLicenseInput('');
    setFeedback({
      ok: true,
      message: 'Reverted to Apache-2.0 Community Edition (full local Swarm Grid enabled).',
    });
    onPreviewEdition('community', {
      licenseId: null,
      note: 'Running Apache-2.0 Community Edition with full local Swarm Grid and Zero-restart Takeover enabled.',
    });
  };

  return (
    <div
      className="drawer-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="commercial-drawer-title"
      onClick={onClose}
    >
      <aside className="commercial-drawer" onClick={(e) => e.stopPropagation()}>
        <div className="drawer-header">
          <div>
            <h2 id="commercial-drawer-title" className="drawer-title">
              Edition &amp; Open-Core Entitlements
            </h2>
            <p className="drawer-subtitle">
              {isLiveMode
                ? `Zero-crippled Community core · Live daemon Ed25519 verification (${transportLabel})`
                : 'Zero-crippled Community core · Offline Ed25519 demo simulation preview'}
            </p>
          </div>
          <button type="button" className="btn" onClick={onClose}>
            Close (Esc)
          </button>
        </div>

        <div className="drawer-content">
          {/* Active License Card */}
          <section className="drawer-card">
            <div className="drawer-card-header">
              <h3 className="drawer-section-heading">Active Runtime Tier</h3>
              <span className={`edition-pill edition-pill--${licenseStatus.edition}`}>
                <span className="edition-pill-dot" />
                <span>{licenseStatus.display_name}</span>
              </span>
            </div>

            <div className="inspector-kv-list">
              <div className="inspector-kv">
                <span className="inspector-k">Holder</span>
                <span className="inspector-v">{licenseStatus.holder ?? 'Local Workstation'}</span>
              </div>
              <div className="inspector-kv">
                <span className="inspector-k">Issuer</span>
                <span className="inspector-v">{licenseStatus.issuer}</span>
              </div>
              <div className="inspector-kv">
                <span className="inspector-k">License ID</span>
                <span className="inspector-v">{licenseStatus.license_id ?? 'Open-Core (None required)'}</span>
              </div>
              <div className="inspector-kv">
                <span className="inspector-k">Verification</span>
                <span className="inspector-v">
                  {licenseStatus.offline_verified && licenseStatus.signature_valid
                    ? 'Offline Verified · No phone-home'
                    : 'Unverified'}
                </span>
              </div>
              <div className="inspector-kv">
                <span className="inspector-k">Seats</span>
                <span className="inspector-v">{licenseStatus.seats ?? 1}</span>
              </div>
              <div className="inspector-kv">
                <span className="inspector-k">Expires</span>
                <span className="inspector-v">{formatLicenseDate(licenseStatus.expires_at)}</span>
              </div>
            </div>

            <p className="tier-tagline">{licenseStatus.verification_note}</p>
          </section>

          {/* Active Capabilities */}
          <section className="drawer-card">
            <div className="drawer-card-header">
              <h3 className="drawer-section-heading">Capability Entitlements</h3>
              <span className="drawer-subtitle">
                {licenseStatus.capabilities.filter((c) => c.enabled).length} /{' '}
                {licenseStatus.capabilities.length} active
              </span>
            </div>

            <div className="capability-list">
              {licenseStatus.capabilities.map((cap) => (
                <div
                  key={cap.id}
                  className={`capability-row ${cap.enabled ? '' : 'capability-row--locked'}`}
                >
                  <div>
                    <div className="capability-name">{cap.label}</div>
                    <div className="capability-desc">{cap.description}</div>
                  </div>
                  <span
                    className={`tier-tag ${
                      cap.enabled
                        ? 'tier-tag--unlocked'
                        : cap.min_edition === 'pro'
                          ? 'tier-tag--pro'
                          : 'tier-tag--team'
                    }`}
                  >
                    {cap.enabled ? 'ACTIVE' : editionDisplayName(cap.min_edition).toUpperCase()}
                  </span>
                </div>
              ))}
            </div>
          </section>

          {/* 4-Tier Open-Core Upgrade Matrix */}
          <section className="drawer-card">
            <div className="drawer-card-header">
              <h3 className="drawer-section-heading">4-Tier Open-Core Matrix</h3>
              <span className="drawer-subtitle">
                {isLiveMode
                  ? 'Reference tier matrix · Activate a signed SAHASRA-LIC-V1 key below to upgrade'
                  : 'Pricing figures are early charter hypotheses'}
              </span>
            </div>

            <div className="tier-matrix">
              {EDITION_CATALOG.map((tier) => {
                const isActive = licenseStatus.edition === tier.id;
                return (
                  <div
                    key={tier.id}
                    className={`tier-card ${isActive ? 'tier-card--active' : ''}`}
                  >
                    <div className="tier-card-top">
                      <span className="tier-card-name">{tier.name}</span>
                      <span className="tier-price">{tier.pricing_hypothesis}</span>
                    </div>
                    <p className="tier-tagline">{tier.tagline}</p>
                    <ul className="tier-highlights">
                      {tier.highlights.map((item) => (
                        <li key={item}>{item}</li>
                      ))}
                    </ul>
                    {isDemoMode ? (
                      <button
                        type="button"
                        className={`btn btn--xs ${isActive ? 'btn--gold' : ''}`}
                        disabled={isActive}
                        onClick={() => {
                          setFeedback({
                            ok: true,
                            message: `Switched UI preview to ${tier.name} tier.`,
                          });
                          onPreviewEdition(tier.id);
                        }}
                      >
                        {isActive ? 'Current Tier' : `Preview ${tier.name}`}
                      </button>
                    ) : (
                      <span className={`tier-tag ${isActive ? 'tier-tag--unlocked' : ''}`}>
                        {isActive
                          ? 'CURRENT TIER'
                          : tier.id === 'community'
                            ? 'OPEN-CORE BASE'
                            : 'REQUIRES LICENSE'}
                      </span>
                    )}
                  </div>
                );
              })}
            </div>
          </section>

          {/* Ed25519 Offline License Verify & Activate (Live) / Demo Simulation */}
          {isLiveMode ? (
            <section className="drawer-card">
              <div className="drawer-card-header">
                <h3 className="drawer-section-heading">Ed25519 Offline License Verify &amp; Activate</h3>
                <span className="drawer-subtitle">
                  SAHASRA-LIC-V1 · Live daemon ({transportLabel})
                </span>
              </div>

              <textarea
                className="license-textarea"
                value={licenseInput}
                onChange={(e) => setLicenseInput(e.target.value)}
                placeholder="Paste signed offline license token: SAHASRA-LIC-V1.<key_id>.<payload_b64>.<sig_b64>"
                aria-label="Offline Ed25519 license key input"
                disabled={isBusy}
              />

              <div className="license-actions" aria-busy={isBusy}>
                <button
                  type="button"
                  className="btn btn--jade"
                  disabled={isBusy}
                  onClick={() => {
                    void runLiveLicenseAction('verify');
                  }}
                >
                  {busyAction === 'verify' ? 'Verifying…' : 'Verify Key'}
                </button>
                <button
                  type="button"
                  className="btn btn--gold"
                  disabled={isBusy}
                  onClick={() => {
                    void runLiveLicenseAction('activate');
                  }}
                >
                  {busyAction === 'activate' ? 'Activating…' : 'Activate License'}
                </button>
              </div>

              {feedback && (
                <div
                  className={`validation-banner ${
                    feedback.ok ? 'validation-banner--ok' : 'validation-banner--err'
                  }`}
                  role={feedback.ok ? 'status' : 'alert'}
                >
                  {feedback.message}
                </div>
              )}

              {verifyResult && verifyResult.valid && (
                <div className="eco-stack-xs">
                  <div className="eco-inline-group">
                    <span
                      className={`eco-pill ${
                        verifyResult.activated ? 'eco-pill--gold' : 'eco-pill--jade'
                      }`}
                    >
                      {verifyResult.activated ? 'Activated on Daemon' : 'Verified · Not Yet Activated'}
                    </span>
                  </div>

                  <div className="inspector-kv-list">
                    <div className="inspector-kv">
                      <span className="inspector-k">Verified Edition</span>
                      <span className="inspector-v">{editionDisplayName(verifyResult.edition)}</span>
                    </div>
                    <div className="inspector-kv">
                      <span className="inspector-k">Holder</span>
                      <span className="inspector-v">{verifyResult.holder ?? '—'}</span>
                    </div>
                    <div className="inspector-kv">
                      <span className="inspector-k">License ID</span>
                      <span className="inspector-v">{verifyResult.license_id ?? '—'}</span>
                    </div>
                    <div className="inspector-kv">
                      <span className="inspector-k">Seats</span>
                      <span className="inspector-v">{verifyResult.seats}</span>
                    </div>
                    <div className="inspector-kv">
                      <span className="inspector-k">Expires</span>
                      <span className="inspector-v">{formatLicenseDate(verifyResult.expires_at)}</span>
                    </div>
                    {verifyResult.license_path && (
                      <div className="inspector-kv">
                        <span className="inspector-k">License Path</span>
                        <span className="inspector-v">{verifyResult.license_path}</span>
                      </div>
                    )}
                  </div>

                  <div className="eco-stack-xs">
                    <span className="eco-sub-heading">
                      Enabled Features ({verifyResult.enabled_features.length})
                    </span>
                    <div className="eco-chip-wrap">
                      {verifyResult.enabled_features.map((feature) => (
                        <span key={feature} className="eco-pill eco-pill--jade">
                          {feature}
                        </span>
                      ))}
                    </div>
                  </div>
                </div>
              )}
            </section>
          ) : (
            <section className="drawer-card">
              <div className="drawer-card-header">
                <h3 className="drawer-section-heading">Offline License Key Verification</h3>
                <span className="drawer-subtitle">Ed25519 envelope · Local-first</span>
              </div>

              <textarea
                className="license-textarea"
                value={licenseInput}
                onChange={(e) => setLicenseInput(e.target.value)}
                placeholder="Paste offline signed key: SHSR-PRO-2026Q4-LOCALDEV-ED25519PREVIEW9A4F"
                aria-label="Offline license key input"
              />

              <div className="sample-keys-row">
                <span className="drawer-subtitle">Quick test keys:</span>
                {EDITION_CATALOG.filter((tier) => tier.sample_key).map((tier) => (
                  <button
                    key={tier.id}
                    type="button"
                    className="btn btn--xs"
                    onClick={() => {
                      if (tier.sample_key) {
                        handleApplySampleKey(tier.sample_key);
                      }
                    }}
                  >
                    {tier.name} Sample
                  </button>
                ))}
              </div>

              <div className="license-actions">
                <button type="button" className="btn btn--gold" onClick={handleVerifyOfflineKey}>
                  Verify Offline Key
                </button>
                <button type="button" className="btn" onClick={handleResetCommunity}>
                  Reset to Community
                </button>
              </div>

              {feedback && (
                <div
                  className={`validation-banner ${
                    feedback.ok ? 'validation-banner--ok' : 'validation-banner--err'
                  }`}
                >
                  {feedback.message}
                </div>
              )}
            </section>
          )}
        </div>
      </aside>
    </div>
  );
}
