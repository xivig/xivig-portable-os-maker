import { useEffect } from "react";
import { useAppStore } from "../../stores/appStore";

export function RecoveryView() {
  const recoveryItems = useAppStore((s) => s.recoveryItems);
  const isDeploying = useAppStore((s) => s.isDeploying);
  const isRefreshingAudit = useAppStore((s) => s.isRefreshingAudit);
  const refreshAuditData = useAppStore((s) => s.refreshAuditData);

  useEffect(() => {
    // Avoid triggering heavy CIM disk enumeration while an active operation is writing.
    if (!useAppStore.getState().isDeploying) {
      void refreshAuditData();
    }
  }, [refreshAuditData]);

  return (
    <div className="d-flex flex-column gap-3">
      <div className="d-flex flex-wrap justify-content-between align-items-end gap-3">
        <div>
          <div className="xv-eyebrow">Checkpoints &amp; Safety</div>
          <h1 className="xv-page-title">Recovery &amp; Interrupted Jobs</h1>
          <p className="small xv-text-secondary mb-0 mt-1">
            Real-time checkpoint monitor. Any interrupted write flags the disk as
            partially modified.
          </p>
        </div>
        <button
          type="button"
          className="btn btn-sm xv-btn-ghost px-3"
          disabled={isRefreshingAudit}
          onClick={() => void refreshAuditData()}
        >
          {isRefreshingAudit ? "Refreshing…" : "Refresh"}
        </button>
      </div>

      {isDeploying && (
        <div
          className="small p-2 px-3 rounded-3"
          role="note"
          style={{
            backgroundColor: "var(--xv-accent-soft)",
            border: "1px solid var(--xv-accent-border)",
          }}
        >
          An operation is currently running — live CIM disk re-scan paused automatically to keep the UI responsive.
        </div>
      )}

      <div className="xv-panel d-flex flex-column gap-3">
        <div className="xv-section-label mb-0">Active Recovery Items</div>
        {recoveryItems.length === 0 ? (
          <div className="xv-empty-state">
            <div className="xv-empty-icon" aria-hidden="true">
              <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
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
          recoveryItems.map((s) => (
            <div key={s.jobId} className="xv-card">
              <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-2">
                <div>
                  <span className="fw-semibold">{s.targetModel}</span>{" "}
                  <span className="font-monospace small xv-text-secondary">
                    ({s.jobId})
                  </span>
                </div>
                <span
                  className={`xv-badge ${
                    s.diskMayBeModified ? "xv-badge--warn" : "xv-badge--safe"
                  }`}
                >
                  {s.diskMayBeModified ? "Disk May Be Modified" : "Disk Unmodified"}
                </span>
              </div>
              <div className="small fw-semibold xv-accent-text mb-1">
                Recommended: {s.recommendedAction}
              </div>
              <p className="small xv-text-secondary mb-0">{s.explanation}</p>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
