import { useEffect, useMemo, useState } from "react";
import {
  formatEta,
  formatTransferStatusLabel,
  parseTransferMetrics,
  type TransferStatusKind,
} from "../lib/transferTelemetry";
import type { DeploymentProgressEvent } from "../types";

const MAX_SPEED_SAMPLES = 40;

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
  const [speedHistory, setSpeedHistory] = useState<number[]>([]);
  const [peakRate, setPeakRate] = useState(0);
  const [lastWrittenGiB, setLastWrittenGiB] = useState<number | null>(null);
  const [lastDrive, setLastDrive] = useState<string | null>(null);
  const [lastAvgRate, setLastAvgRate] = useState<number | null>(null);
  const [lastStatus, setLastStatus] = useState<TransferStatusKind>("preparing");

  const isError = Boolean(progress?.error);
  const isDone = Boolean(progress?.done && !isError);
  const jobId = progress?.jobId;
  const currentMessage = progress?.message ?? "";

  useEffect(() => {
    setSpeedHistory([]);
    setPeakRate(0);
    setLastWrittenGiB(null);
    setLastDrive(null);
    setLastAvgRate(null);
    setLastStatus("preparing");
  }, [jobId]);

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

  useEffect(() => {
    if (!currentMessage) return;
    const sample = parseTransferMetrics(currentMessage);
    if (!sample) return;
    setLastDrive(sample.drive);
    setLastWrittenGiB(sample.writtenGiB);
    setLastStatus(sample.status);
    if (sample.avgMBs !== null) {
      setLastAvgRate(sample.avgMBs);
    }
    setPeakRate((prev) => (sample.rateMBs > prev ? sample.rateMBs : prev));
    setSpeedHistory((prev) => {
      const next = [...prev, sample.rateMBs];
      return next.length > MAX_SPEED_SAMPLES ? next.slice(next.length - MAX_SPEED_SAMPLES) : next;
    });
  }, [currentMessage]);

  const displayedElapsed = Math.max(localElapsed, progress?.elapsedSeconds ?? 0);
  const currentRate =
    speedHistory.length > 0 ? (speedHistory[speedHistory.length - 1] ?? null) : null;
  const computedAvg =
    lastAvgRate !== null
      ? lastAvgRate
      : lastWrittenGiB !== null && displayedElapsed >= 5
        ? (lastWrittenGiB * 1024) / displayedElapsed
        : null;
  const effectiveStatus: TransferStatusKind = isError
    ? "error"
    : isDone
      ? "done"
      : lastStatus;
  const etaLabel =
    isDone
      ? "Complete"
      : lastWrittenGiB !== null && computedAvg !== null
        ? formatEta(lastWrittenGiB, computedAvg) ?? "Calculating…"
        : "Measuring…";

  const spark = useMemo(() => {
    const width = 360;
    const height = 74;
    const padY = 8;
    const maxVal = Math.max(...speedHistory, peakRate, 1);
    if (speedHistory.length === 0) {
      return { width, height, line: "", area: "", avgY: height / 2, maxVal };
    }
    const pts = speedHistory.map((v, i) => {
      const x =
        speedHistory.length === 1
          ? width / 2
          : (i / (speedHistory.length - 1)) * width;
      const y = height - padY - (v / maxVal) * (height - padY * 2);
      return { x, y };
    });
    const line = pts
      .map((p, i) => `${i === 0 ? "M" : "L"}${p.x.toFixed(1)},${p.y.toFixed(1)}`)
      .join(" ");
    const firstPt = pts[0];
    const lastPt = pts[pts.length - 1];
    const area =
      firstPt && lastPt
        ? `${line} L${lastPt.x.toFixed(1)},${height} L${firstPt.x.toFixed(1)},${height} Z`
        : "";
    const avgVal = computedAvg ?? 0;
    const avgY = height - padY - (Math.min(avgVal, maxVal) / maxVal) * (height - padY * 2);
    return { width, height, line, area, avgY, maxVal };
  }, [speedHistory, peakRate, computedAvg]);

  if (!progress && !busy) return null;

  const pct = Math.max(0, Math.min(100, progress?.percent ?? 0));
  const strokeColor = isError
    ? "var(--xv-danger)"
    : isDone
      ? "var(--xv-success)"
      : effectiveStatus === "slow" || effectiveStatus === "io-wait"
        ? "var(--xv-amber)"
        : "var(--xv-accent)";

  const showTelemetryPanel =
    speedHistory.length > 0 ||
    progress?.stage === "apply-image" ||
    progress?.stage === "mirror-os-files";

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
            style={{ backgroundColor: strokeColor }}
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

      {showTelemetryPanel && (
        <div className="xv-tele-wrap mb-3">
          <div className="xv-tele-kpis">
            <div className="xv-tele-kpi">
              <div className="xv-tele-label">
                Written {lastDrive ? `(${lastDrive}:\\)` : ""}
              </div>
              <div className="xv-tele-value font-monospace">
                {lastWrittenGiB !== null ? `${lastWrittenGiB.toFixed(2)} GiB` : "—"}
              </div>
              <div className="xv-tele-sub">est. ~20.0 GiB total</div>
            </div>

            <div className="xv-tele-kpi">
              <div className="xv-tele-label">Write Speed</div>
              <div className="xv-tele-value font-monospace" style={{ color: strokeColor }}>
                {currentRate !== null ? `${currentRate.toFixed(2)} MB/s` : "—"}
              </div>
              <div className="xv-tele-sub font-monospace">
                Peak {peakRate > 0 ? `${peakRate.toFixed(2)} MB/s` : "—"}
              </div>
            </div>

            <div className="xv-tele-kpi">
              <div className="xv-tele-label">Average / ETA</div>
              <div className="xv-tele-value font-monospace">
                {computedAvg !== null ? `${computedAvg.toFixed(2)} MB/s` : "—"}
              </div>
              <div className="xv-tele-sub font-monospace">ETA {etaLabel}</div>
            </div>

            <div className="xv-tele-kpi">
              <div className="xv-tele-label">Transfer State</div>
              <div className="xv-tele-value">
                <span
                  className={`xv-badge ${
                    effectiveStatus === "done"
                      ? "xv-badge--safe"
                      : effectiveStatus === "error"
                        ? "xv-badge--danger"
                        : effectiveStatus === "slow" || effectiveStatus === "io-wait"
                          ? "xv-badge--warn"
                          : "xv-badge--info"
                  }`}
                >
                  {formatTransferStatusLabel(effectiveStatus)}
                </span>
              </div>
              <div className="xv-tele-sub">
                {speedHistory.length > 0
                  ? `${speedHistory.length} live sample${speedHistory.length === 1 ? "" : "s"}`
                  : "DISM pass 1: dirs"}
              </div>
            </div>
          </div>

          <div className="xv-tele-chart-box">
            <div className="d-flex justify-content-between align-items-center mb-1">
              <span className="xv-tele-label mb-0">Live Write Speed (MB/s)</span>
              <span className="xv-tele-sub font-monospace">
                Scale 0 – {spark.maxVal.toFixed(1)} MB/s
              </span>
            </div>
            {speedHistory.length === 0 ? (
              <div className="xv-tele-chart-empty small xv-text-secondary">
                Waiting for first volume write sample (DISM creates folders first)…
              </div>
            ) : (
              <svg
                className="xv-tele-svg"
                viewBox={`0 0 ${spark.width} ${spark.height}`}
                preserveAspectRatio="none"
                role="img"
                aria-label="Live write speed sparkline chart"
              >
                <defs>
                  <linearGradient id="xvSpeedGrad" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" stopColor={strokeColor} stopOpacity="0.34" />
                    <stop offset="100%" stopColor={strokeColor} stopOpacity="0.02" />
                  </linearGradient>
                </defs>
                <line
                  x1="0"
                  y1={spark.height * 0.5}
                  x2={spark.width}
                  y2={spark.height * 0.5}
                  stroke="currentColor"
                  strokeOpacity="0.1"
                  strokeDasharray="3 4"
                />
                {computedAvg !== null && computedAvg > 0 && (
                  <line
                    x1="0"
                    y1={spark.avgY}
                    x2={spark.width}
                    y2={spark.avgY}
                    stroke={strokeColor}
                    strokeOpacity="0.45"
                    strokeDasharray="4 3"
                    strokeWidth="1"
                  />
                )}
                <path d={spark.area} fill="url(#xvSpeedGrad)" />
                <path
                  d={spark.line}
                  fill="none"
                  stroke={strokeColor}
                  strokeWidth="2.2"
                  strokeLinejoin="round"
                  strokeLinecap="round"
                />
              </svg>
            )}
          </div>
        </div>
      )}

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
