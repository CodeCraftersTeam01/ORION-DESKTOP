import React, { useState } from 'react';
import { Check, AlertCircle, Download, FolderOpen, RefreshCw } from 'lucide-react';

export default function EngineSetupCard({
  setupStatus,
  setupProgress,
  isSettingUp = false,
  setupError = null,
  onStartSetup,
  onSaveCustomPath,
  compact = false,
}) {
  const [showManualPath, setShowManualPath] = useState(false);
  const [manualPath, setManualPath] = useState(setupStatus?.customEnginePath || '');
  const [isSavingPath, setIsSavingPath] = useState(false);

  const bunInstalled = Boolean(setupStatus?.bunInstalled);
  const engineInstalled = Boolean(setupStatus?.engineInstalled);
  const isReady = Boolean(setupStatus?.ready);
  const platformLabel = setupStatus?.platform
    ? `${setupStatus.platform} / ${setupStatus.arch || ''}`
    : '';

  const percent = Number.isFinite(setupProgress?.percent) ? setupProgress.percent : 0;
  const stageMessage = setupProgress?.message || 'Menyiapkan instalasi...';

  const handleSavePath = async (e) => {
    e.preventDefault();
    if (!onSaveCustomPath) return;
    setIsSavingPath(true);
    try {
      const ok = await onSaveCustomPath(manualPath.trim());
      if (ok) {
        setShowManualPath(false);
      }
    } finally {
      setIsSavingPath(false);
    }
  };

  return (
    <div className={`engine-setup-card ${compact ? 'is-compact' : ''}`}>
      <div className="engine-setup-header">
        <div>
          <div className="engine-setup-title">
            {isReady ? 'Orion Engine Siap' : 'Setup Orion Engine Diperlukan'}
          </div>
          <div className="engine-setup-subtitle">
            {isReady
              ? 'Runtime Bun dan Orion CLI Engine terpasang dan siap menjalankan tugas AI.'
              : 'Aplikasi ini belum memiliki runtime Bun atau Orion CLI Engine di perangkat Anda.'}
          </div>
        </div>
        {platformLabel && (
          <span className="engine-setup-platform">{platformLabel}</span>
        )}
      </div>

      <div className="engine-setup-rows">
        <div className="engine-setup-row">
          <div className="engine-setup-row-left">
            <span className={`engine-setup-dot ${bunInstalled ? 'is-ready' : 'is-missing'}`}>
              {bunInstalled ? <Check size={11} strokeWidth={2.5} /> : null}
            </span>
            <span className="engine-setup-row-name">Runtime Bun</span>
          </div>
          <span
            className="engine-setup-row-meta"
            title={setupStatus?.bunPath || 'Belum terpasang'}
          >
            {bunInstalled ? setupStatus?.bunPath || 'Terpasang' : 'Belum terpasang'}
          </span>
        </div>

        <div className="engine-setup-row">
          <div className="engine-setup-row-left">
            <span className={`engine-setup-dot ${engineInstalled ? 'is-ready' : 'is-missing'}`}>
              {engineInstalled ? <Check size={11} strokeWidth={2.5} /> : null}
            </span>
            <span className="engine-setup-row-name">Orion CLI Engine</span>
          </div>
          <span
            className="engine-setup-row-meta"
            title={setupStatus?.enginePath || 'Belum terpasang'}
          >
            {engineInstalled ? setupStatus?.enginePath || 'Terpasang' : 'Belum terpasang'}
          </span>
        </div>
      </div>

      {isSettingUp && (
        <div className="engine-setup-progress-wrap" role="status" aria-live="polite">
          <div className="engine-setup-progress-head">
            <span className="engine-setup-progress-msg">{stageMessage}</span>
            <span className="engine-setup-progress-pct">{percent}%</span>
          </div>
          <div className="engine-setup-progress-track">
            <div
              className="engine-setup-progress-fill"
              style={{ width: `${Math.max(4, Math.min(100, percent))}%` }}
            />
          </div>
        </div>
      )}

      {setupError && !isSettingUp && (
        <div className="engine-setup-error" role="alert">
          <AlertCircle size={14} />
          <span>{setupError}</span>
        </div>
      )}

      <div className="engine-setup-actions">
        <button
          type="button"
          className="engine-setup-btn-primary"
          onClick={() => onStartSetup?.(isReady)}
          disabled={isSettingUp}
        >
          {isSettingUp ? (
            <>
              <RefreshCw size={13} className="engine-setup-spin" />
              <span>Memasang...</span>
            </>
          ) : (
            <>
              <Download size={13} />
              <span>{isReady ? 'Pasang Ulang' : 'Unduh & Pasang'}</span>
            </>
          )}
        </button>

        <button
          type="button"
          className="engine-setup-btn-secondary"
          onClick={() => setShowManualPath((prev) => !prev)}
          disabled={isSettingUp}
        >
          <FolderOpen size={13} />
          <span>Pilih Folder</span>
        </button>
      </div>

      {showManualPath && (
        <form className="engine-setup-manual-form" onSubmit={handleSavePath}>
          <input
            type="text"
            className="engine-setup-manual-input"
            value={manualPath}
            onChange={(e) => setManualPath(e.target.value)}
            placeholder="Path folder ORIONAI atau file cli.ts..."
            aria-label="Path folder ORIONAI atau file cli.ts"
          />
          <button
            type="submit"
            className="engine-setup-btn-secondary"
            disabled={isSavingPath}
          >
            {isSavingPath ? 'Menyimpan...' : 'Simpan'}
          </button>
        </form>
      )}
    </div>
  );
}
