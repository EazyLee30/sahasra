import { useState } from 'react';
import type { Edition, LicenseStatusResponse } from '../types/control-plane';
import {
  EDITION_CATALOG,
  editionDisplayName,
  validateOfflineLicensePreview,
} from '../data/demo-fixtures';

export interface CommercialDrawerProps {
  open: boolean;
  licenseStatus: LicenseStatusResponse;
  onClose: () => void;
  onPreviewEdition: (edition: Edition, options?: { licenseId?: string | null; note?: string }) => void;
}

export function CommercialDrawer({
  open,
  licenseStatus,
  onClose,
  onPreviewEdition,
}: CommercialDrawerProps) {
  const [licenseInput, setLicenseInput] = useState('');
  const [feedback, setFeedback] = useState<{ ok: boolean; message: string } | null>(null);

  if (!open) {
    return null;
  }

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
              Zero-crippled Community core · Offline Ed25519 license verification ready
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
              <span className="drawer-subtitle">Pricing figures are early charter hypotheses</span>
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
                  </div>
                );
              })}
            </div>
          </section>

          {/* Offline License Key Verification Preview */}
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
        </div>
      </aside>
    </div>
  );
}
