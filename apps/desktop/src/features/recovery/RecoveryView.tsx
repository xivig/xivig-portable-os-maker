import { useEffect, useState } from "react";
import { cleanupStaleDriveMounts, formatIpcError, isTauriRuntime } from "../../lib/ipc";
import { useAppStore } from "../../stores/appStore";

export function RecoveryView() {
  const recoveryItems = useAppStore((s) => s.recoveryItems);
  const isDeploying = useAppStore((s) => s.isDeploying);
  const isRefreshingAudit = useAppStore((s) => s.isRefreshingAudit);
  const refreshAuditData = useAppStore((s) => s.refreshAuditData);
  const [cleaningMounts, setCleaningMounts] = useState(false);
  const [cleanupMsg, setCleanupMsg] = useState<string | null>(null);
  const [cleanupWarnings, setCleanupWarnings] = useState<string[]>([]);

  const handleCleanStaleMounts = async () => {
    setCleanupMsg(null);
    setCleanupWarnings([]);
    if (!isTauriRuntime()) {
      setCleanupMsg("Launch the desktop executable to clean stale drive letters.");
      return;
    }
    setCleaningMounts(true);
    try {
      const res = await cleanupStaleDriveMounts();
      setCleanupMsg(res.message);
      setCleanupWarnings(res.warnings ?? []);
    } catch (err) {
      setCleanupMsg(formatIpcError(err));
    } finally {
      setCleaningMounts(false);
    }
  };

  useEffect(() => {
    // Avoid triggering heavy CIM disk enumeration while an active operation is writing.
    if (!useAppStore.getState().isDeploying) {
      void refreshAuditData();
    }
  }, [refreshAuditData]);

  return (
    <div className="d-flex flex-column gap-3">
      <div className="xv-deploy-hero">
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-3">
          <div className="min-w-0" style={{ flex: "1 1 320px" }}>
            <div className="xv-eyebrow mb-1">Checkpoints &amp; Safety</div>
            <h1 className="xv-page-title mb-1">Recovery &amp; Interrupted Jobs</h1>
            <p className="small xv-text-secondary mb-0">
              Checkpoint monitor — interrupted writes flag affected disks automatically.
            </p>
          </div>
          <div className="d-flex flex-wrap align-items-center justify-content-end gap-2 flex-shrink-0 ms-auto">
            {recoveryItems.length > 0 && (
              <span className="xv-dt-pill xv-dt-pill--danger">
                {recoveryItems.length} Pending
              </span>
            )}
            <button
              type="button"
              className="btn btn-sm xv-btn-ghost px-3 text-nowrap"
              disabled={cleaningMounts || isDeploying}
              onClick={() => void handleCleanStaleMounts()}
              title="Removes orphaned ghost drive letters (like leftover S:/W:/R:) that are no longer mounted"
            >
              {cleaningMounts ? "Cleaning…" : "Clean Stale Letters"}
            </button>
            <button
              type="button"
              className="btn btn-sm xv-btn-ghost px-3 text-nowrap"
              disabled={isRefreshingAudit}
              onClick={() => void refreshAuditData()}
            >
              {isRefreshingAudit ? "Refreshing…" : "↻ Refresh"}
            </button>
          </div>
        </div>
      </div>

      {cleanupMsg && (
        <div
          className="small py-1 px-3 rounded-3 d-flex flex-column gap-1"
          role="status"
          style={{
            backgroundColor: "var(--xv-accent-soft)",
            border: "1px solid var(--xv-accent-border)",
          }}
        >
          <div>{cleanupMsg}</div>
          {cleanupWarnings.length > 0 && (
            <ul className="mb-0 ps-3 xv-text-secondary" style={{ fontSize: "0.74rem" }}>
              {cleanupWarnings.map((w, i) => (
                <li key={i}>{w}</li>
              ))}
            </ul>
          )}
        </div>
      )}

      {isDeploying && (
        <div
          className="small py-1 px-3 rounded-3"
          role="note"
          style={{
            backgroundColor: "var(--xv-accent-soft)",
            border: "1px solid var(--xv-accent-border)",
          }}
        >
          Operation running — live CIM disk re-scan paused to keep UI responsive.
        </div>
      )}

      <div className="xv-panel p-2 px-3 d-flex flex-column gap-2">
        <div className="xv-section-label mb-0">Active Recovery Items</div>
        {recoveryItems.length === 0 ? (
          <div className="xv-empty-state py-3">
            <div className="xv-empty-icon" aria-hidden="true">
              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10Z" />
                <path d="m9 12 2 2 4-4" />
              </svg>
            </div>
            <span className="xv-badge xv-badge--safe">All Clean</span>
            <div className="small xv-text-secondary">
              No interrupted or partially modified deployments detected.
            </div>
          </div>
        ) : (
          <div className="row g-2 row-cols-1 row-cols-lg-2">
            {recoveryItems.map((s) => (
              <div key={s.jobId} className="col" style={{ minWidth: 0 }}>
                <div className="xv-card p-2 px-3 h-100 d-flex flex-column gap-1">
                  <div className="d-flex flex-nowrap justify-content-between align-items-center gap-2">
                    <div className="min-w-0 text-truncate">
                      <span className="fw-semibold small">{s.targetModel}</span>{" "}
                      <span className="font-monospace xv-text-secondary" style={{ fontSize: "0.74rem" }}>
                        ({s.jobId})
                      </span>
                    </div>
                    <span
                      className={`xv-badge flex-shrink-0 ${
                        s.diskMayBeModified ? "xv-badge--warn" : "xv-badge--safe"
                      }`}
                    >
                      {s.diskMayBeModified ? "Disk May Be Modified" : "Disk Unmodified"}
                    </span>
                  </div>
                  <div className="small fw-semibold xv-accent-text">
                    Recommended: {s.recommendedAction}
                  </div>
                  <p className="xv-text-secondary mb-0" style={{ fontSize: "0.76rem", lineHeight: 1.35 }}>
                    {s.explanation}
                  </p>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
