import { Fragment, useEffect, useState } from "react";
import { getAuditChainStatus } from "../../lib/ipc";
import { useAppStore } from "../../stores/appStore";
import type { AuditChainStatus } from "../../types";

function formatHistorySummary(text: string): string {
  return text.replace(/^([^:]{6,60}:\s*)\1+/i, "$1");
}

export function HistoryView() {
  const history = useAppStore((s) => s.history);
  const refreshAuditData = useAppStore((s) => s.refreshAuditData);
  const [expandedKey, setExpandedKey] = useState<string | null>(null);
  const [chain, setChain] = useState<AuditChainStatus | null>(null);

  useEffect(() => {
    void refreshAuditData();
    void getAuditChainStatus().then(setChain).catch(() => {});
  }, [refreshAuditData]);

  return (
    <div className="d-flex flex-column gap-3">
      <div className="xv-deploy-hero">
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-3">
          <div className="min-w-0" style={{ flex: "1 1 320px" }}>
            <div className="xv-eyebrow mb-1">Audit Trail</div>
            <h1 className="xv-page-title mb-1">Deployment History</h1>
            <p className="small xv-text-secondary mb-0">
              Live records loaded from <code>%LOCALAPPDATA%\XivigOSStudio\jobs.jsonl</code>.
            </p>
          </div>
          <div className="d-flex flex-wrap align-items-center justify-content-end gap-2 flex-shrink-0 ms-auto">
            {chain && (
              <span
                className={`xv-badge ${
                  chain.valid ? "xv-badge--safe" : "xv-badge--danger"
                }`}
                title={
                  chain.error ??
                  `${chain.chainedRecords} SHA-256 chained, ${chain.legacyUnhashedRecords} legacy records`
                }
              >
                {chain.valid
                  ? chain.chainedRecords > 0
                    ? `Chain Verified (${chain.chainedRecords})`
                    : "Chain Ready"
                  : "Chain Tampered!"}
              </span>
            )}
            <button
              type="button"
              className="btn btn-sm xv-btn-ghost px-3"
              onClick={() => {
                void refreshAuditData();
                void getAuditChainStatus().then(setChain).catch(() => {});
              }}
            >
              Refresh
            </button>
          </div>
        </div>
      </div>

      <div className="xv-panel">
        <div className="xv-section-label">Persisted Deployment Records</div>
        {history.length === 0 ? (
          <div className="xv-empty-state">
            <div className="xv-empty-icon" aria-hidden="true">
              <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                <path d="M3 12a9 9 0 1 0 3-6.7L3 8" />
                <path d="M3 3v5h5" />
                <path d="M12 7v5l3 2" />
              </svg>
            </div>
            <div className="fw-semibold xv-text-primary">No History Recorded</div>
            <div className="small xv-text-secondary">
              No deployment or dry-run jobs have been logged yet on this machine.
            </div>
          </div>
        ) : (
          <div className="table-responsive">
            <table
              className="table xv-table align-middle mb-0"
              style={{ tableLayout: "fixed", width: "100%" }}
            >
              <colgroup>
                <col style={{ width: "21%" }} />
                <col style={{ width: "15%" }} />
                <col style={{ width: "74px" }} />
                <col style={{ width: "132px" }} />
                <col />
                <col style={{ width: "72px" }} />
              </colgroup>
              <thead>
                <tr>
                  <th>Target Disk</th>
                  <th>Edition</th>
                  <th>Mode</th>
                  <th>Status</th>
                  <th>Summary</th>
                  <th className="text-end">Details</th>
                </tr>
              </thead>
              <tbody>
                {history.map((r) => {
                  const rowKey = `${r.jobId}-${r.timestampUtc}`;
                  const isOpen = expandedKey === rowKey;
                  const isWarn =
                    r.status.includes("recovery") || r.status.includes("fail");
                  return (
                    <Fragment key={rowKey}>
                      <tr>
                        <td style={{ minWidth: 0 }}>
                          <div className="fw-semibold text-truncate" title={r.targetModel}>
                            {r.targetModel}
                          </div>
                          <div
                            className="font-monospace xv-text-secondary text-truncate"
                            style={{ fontSize: "0.7rem" }}
                            title={r.targetSerial ?? "N/A"}
                          >
                            {r.targetSerial ?? "N/A"}
                          </div>
                        </td>
                        <td className="text-truncate" title={r.editionName}>
                          {r.editionName}
                        </td>
                        <td>
                          <span
                            className={`xv-badge ${
                              r.dryRun ? "" : "xv-badge--info"
                            }`}
                          >
                            {r.dryRun ? "Dry-Run" : "Live"}
                          </span>
                        </td>
                        <td>
                          <span
                            className={`xv-badge text-capitalize ${
                              isWarn ? "xv-badge--warn" : "xv-badge--safe"
                            }`}
                          >
                            {r.status}
                          </span>
                        </td>
                        <td style={{ minWidth: 0 }}>
                          <div
                            className="small xv-text-secondary xv-summary-clamp"
                            title={r.summary}
                          >
                            {formatHistorySummary(r.summary)}
                          </div>
                        </td>
                        <td className="text-end text-nowrap">
                          <button
                            type="button"
                            className="btn btn-sm xv-btn-ghost py-1 px-2"
                            style={{ fontSize: "0.72rem" }}
                            onClick={() => setExpandedKey(isOpen ? null : rowKey)}
                          >
                            {isOpen ? "Hide" : "View"}
                          </button>
                        </td>
                      </tr>
                      {isOpen && (
                        <tr>
                          <td colSpan={6} className="pt-0 pb-3 border-top-0">
                            <div className="xv-cmd-item d-flex flex-column gap-2">
                              <div className="d-flex flex-wrap gap-3 small xv-text-secondary font-monospace">
                                <span>
                                  <strong className="xv-text-primary">Job:</strong>{" "}
                                  {r.jobId}
                                </span>
                                <span>
                                  <strong className="xv-text-primary">Plan:</strong>{" "}
                                  {r.planId}
                                </span>
                                <span>
                                  <strong className="xv-text-primary">Time:</strong>{" "}
                                  {r.timestampUtc}
                                </span>
                              </div>
                              <pre
                                className="font-monospace xv-code-surface mb-0"
                                style={{ whiteSpace: "pre-wrap", wordBreak: "break-word" }}
                              >
                                {r.summary}
                              </pre>
                            </div>
                          </td>
                        </tr>
                      )}
                    </Fragment>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
}
