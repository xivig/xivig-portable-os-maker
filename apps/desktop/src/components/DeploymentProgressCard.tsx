import { useEffect, useState } from "react";
import type { DeploymentProgressEvent } from "../types";

function formatElapsed(seconds: number): string {
  const hrs = Math.floor(seconds / 3600);
  const mins = Math.floor((seconds % 3600) / 60);
  const secs = seconds % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return hrs > 0 ? `${pad(hrs)}:${pad(mins)}:${pad(secs)}` : `${pad(mins)}:${pad(secs)}`;
}

interface DeploymentProgressCardProps {
  progress: DeploymentProgressEvent | null;
  busy: boolean;
  onCancel?: () => void;
}

export function DeploymentProgressCard({
  progress,
  busy,
  onCancel,
}: DeploymentProgressCardProps) {
  const [localElapsed, setLocalElapsed] = useState(0);
  const isError = Boolean(progress?.error);
  const isDone = Boolean(progress?.done && !isError);
  const jobId = progress?.jobId;

  useEffect(() => {
    if (!busy || isDone || isError) return;
    const startedAt = Date.now();
    const base = progress?.elapsedSeconds ?? 0;
    setLocalElapsed(base);
    const id = window.setInterval(() => {
      const ticked = base + Math.floor((Date.now() - startedAt) / 1000);
      setLocalElapsed((prev) => (ticked > prev ? ticked : prev));
    }, 1000);
    return () => window.clearInterval(id);
    // Reset only when a new job starts or active/done/error state flips.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [jobId, busy, isDone, isError]);

  if (!progress && !busy) return null;

  const pct = Math.max(0, Math.min(100, progress?.percent ?? 0));
  const displayedElapsed = Math.max(localElapsed, progress?.elapsedSeconds ?? 0);

  return (
    <div
      className="xv-panel"
      aria-live="polite"
      aria-label="Real-time deployment progress"
      style={{
        borderColor: isError
          ? "rgba(239, 68, 68, 0.45)"
          : isDone
            ? "var(--xv-success-border)"
            : "var(--xv-accent-border)",
      }}
    >
      <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-3">
        <div className="d-flex align-items-center gap-2">
          <span
            className={`xv-status-dot ${!isDone && !isError ? "xv-status-dot--live" : ""}`}
            style={{
              backgroundColor: isError
                ? "var(--xv-danger)"
                : isDone
                  ? "var(--xv-success)"
                  : "var(--xv-accent)",
            }}
          />
          <span className="xv-section-label mb-0">
            {progress?.stageLabel ?? "Initializing…"}
          </span>
          {progress?.activeProgram && (
            <span className="xv-badge xv-badge--info font-monospace">
              {progress.activeProgram}
            </span>
          )}
        </div>
        <div className="d-flex align-items-center gap-2">
          <span className="xv-badge font-monospace">
            Elapsed {formatElapsed(displayedElapsed)}
          </span>
          <span
            className={`xv-badge fw-bold font-monospace ${
              isError
                ? "xv-badge--danger"
                : isDone
                  ? "xv-badge--safe"
                  : "xv-badge--info"
            }`}
          >
            {pct.toFixed(1)}%
          </span>
          {busy && !isDone && !isError && onCancel && (
            <button
              type="button"
              className="btn btn-sm btn-outline-danger py-0 px-2 fw-semibold"
              style={{ fontSize: "0.73rem" }}
              onClick={onCancel}
            >
              Stop / Cancel
            </button>
          )}
        </div>
      </div>

      <div
        className="xv-progress-track mb-3"
        role="progressbar"
        aria-valuenow={Math.round(pct)}
        aria-valuemin={0}
        aria-valuemax={100}
      >
        <div
          className={`xv-progress-fill ${
            isError
              ? "xv-progress-fill--error"
              : isDone
                ? "xv-progress-fill--done"
                : ""
          }`}
          style={{
            width: `${busy && pct < 4 ? 5 : pct}%`,
          }}
        />
      </div>

      <div
        className={`font-monospace small px-3 py-2 rounded-3 ${
          isError ? "text-danger" : "xv-text-secondary"
        }`}
        style={{
          backgroundColor: "var(--xv-surface-subtle)",
          border: "1px solid var(--xv-border-subtle)",
          overflowWrap: "anywhere",
        }}
      >
        {progress?.message ?? "Preparing deployment pipeline…"}
      </div>
    </div>
  );
}
