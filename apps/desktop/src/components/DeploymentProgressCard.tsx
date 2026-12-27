import { useEffect, useMemo, useState } from "react";
import {
  formatEta,
  formatTransferStatusLabel,
  parseTransferMetrics,
  type TransferStatusKind,
} from "../lib/transferTelemetry";
import { FormattedErrorCard } from "./FormattedErrorCard";
import type { DeploymentProgressEvent } from "../types";

const MAX_SPEED_SAMPLES = 40;

type ProgressVariant = "deploy" | "partition" | "multiboot";

interface PipelineStep {
  readonly key: string;
  readonly label: string;
}

const DEPLOY_STEPS: readonly PipelineStep[] = [
  { key: "verify", label: "Verify" },
  { key: "partition", label: "Partition" },
  { key: "apply", label: "Apply" },
  { key: "boot", label: "Boot" },
  { key: "recovery", label: "WinRE" },
  { key: "done", label: "Done" },
];

const PARTITION_STEPS: readonly PipelineStep[] = [
  { key: "verify", label: "Verify" },
  { key: "diskpart", label: "DiskPart" },
  { key: "validate", label: "Validate" },
  { key: "done", label: "Done" },
];

const MULTIBOOT_STEPS: readonly PipelineStep[] = [
  { key: "verify", label: "Verify" },
  { key: "ventoy", label: "Ventoy" },
  { key: "efi", label: "EFI Check" },
  { key: "done", label: "Done" },
];

function getPipelineSteps(variant: ProgressVariant): readonly PipelineStep[] {
  switch (variant) {
    case "partition":
      return PARTITION_STEPS;
    case "multiboot":
      return MULTIBOOT_STEPS;
    default:
      return DEPLOY_STEPS;
  }
}

function getAriaLabel(variant: ProgressVariant): string {
  switch (variant) {
    case "partition":
      return "Real-time partition operation progress";
    case "multiboot":
      return "Real-time multiboot progress";
    default:
      return "Real-time deployment progress";
  }
}

function getStepperAriaLabel(variant: ProgressVariant): string {
  switch (variant) {
    case "partition":
      return "Partition operation stages";
    case "multiboot":
      return "Multiboot pipeline stages";
    default:
      return "Deployment pipeline stages";
  }
}

function resolvePipelineIndex(
  stage: string | undefined,
  done: boolean,
  variant: ProgressVariant
): number {
  const steps = getPipelineSteps(variant);
  if (done) return steps.length;
  if (variant === "partition") {
    switch (stage) {
      case "revalidate-disk-identity":
      case "revalidate":
        return 0;
      case "partition-utility":
      case "partition-layout":
      case "partition-target":
      case "clean-target":
      case "init-layout":
        return 1;
      case "verify-post-op":
      case "verify-layout":
      case "label-volume":
        return 2;
      case "complete":
        return steps.length;
      default:
        return 1;
    }
  }
  if (variant === "multiboot") {
    switch (stage) {
      case "revalidate-disk-identity":
      case "revalidate":
      case "verify-ventoy":
        return 0;
      case "ventoy-install":
      case "init-layout":
        return 1;
      case "verify-vtoyefi":
      case "label-volume":
        return 2;
      case "complete":
        return steps.length;
      default:
        return 0;
    }
  }
  switch (stage) {
    case "revalidate-disk-identity":
    case "revalidate":
      return 0;
    case "partition-layout":
    case "partition-target":
    case "clean-target":
      return 1;
    case "apply-image":
    case "mirror-os-files":
    case "raw-copy":
    case "verify-readback":
      return 2;
    case "configure-bootloader":
    case "gpt-relocate":
      return 3;
    case "configure-recovery":
    case "cleanup-temp-letters":
      return 4;
    case "complete":
      return steps.length;
    default:
      return 0;
  }
}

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
  variant?: ProgressVariant;
}

export function DeploymentProgressCard({
  progress,
  busy,
  onCancel,
  variant = "deploy",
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
    const width = 420;
    const height = 76;
    const padY = 9;
    const maxVal = Math.max(...speedHistory, peakRate, 1);
    if (speedHistory.length === 0) {
      return { width, height, line: "", area: "", avgY: height / 2, lastPt: null, maxVal };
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
    const lastPt = pts[pts.length - 1] ?? null;
    const area =
      firstPt && lastPt
        ? `${line} L${lastPt.x.toFixed(1)},${height} L${firstPt.x.toFixed(1)},${height} Z`
        : "";
    const avgVal = computedAvg ?? 0;
    const avgY = height - padY - (Math.min(avgVal, maxVal) / maxVal) * (height - padY * 2);
    return { width, height, line, area, avgY, lastPt, maxVal };
  }, [speedHistory, peakRate, computedAvg]);

  if (!progress && !busy) return null;

  const pct = Math.max(0, Math.min(100, progress?.percent ?? 0));
  const pipelineSteps = getPipelineSteps(variant);
  const activeStepIdx = resolvePipelineIndex(progress?.stage, isDone, variant);
  const strokeColor = isError
    ? "#ef4444"
    : isDone
      ? "var(--xv-success)"
      : effectiveStatus === "slow" || effectiveStatus === "io-wait"
        ? "var(--xv-amber)"
        : "var(--xv-accent)";

  const showTelemetryPanel =
    variant === "deploy" &&
    (speedHistory.length > 0 ||
      progress?.stage === "apply-image" ||
      progress?.stage === "mirror-os-files");

  const stateClass = isError
    ? "xv-deploy-prog--error"
    : isDone
      ? "xv-deploy-prog--done"
      : "xv-deploy-prog--active";

  return (
    <div
      className={`xv-panel xv-deploy-prog ${stateClass}`}
      aria-live="polite"
      aria-label={getAriaLabel(variant)}
    >
      {/* Header row */}
      <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-3">
        <div className="d-flex align-items-center gap-2 min-w-0">
          <span
            className={`xv-status-dot ${!isDone && !isError ? "xv-status-dot--live" : ""}`}
            style={{
              backgroundColor: strokeColor,
              boxShadow: `0 0 0 4px ${isError ? "rgba(239,68,68,0.18)" : isDone ? "rgba(16,185,129,0.2)" : "var(--xv-accent-glow)"}`,
            }}
          />
          <div className="d-flex flex-wrap align-items-center gap-2 min-w-0">
            <span className="xv-deploy-stage-title">
              {progress?.stageLabel ?? "Initializing…"}
            </span>
            {progress?.activeProgram && (
              <span className="xv-badge xv-badge--info font-monospace">
                {progress.activeProgram}
              </span>
            )}
          </div>
        </div>

        <div className="d-flex flex-wrap align-items-center gap-2">
          <span className="xv-badge font-monospace">
            {formatElapsed(displayedElapsed)}
          </span>
          {busy && !isDone && !isError && onCancel && (
            <button
              type="button"
              className="btn btn-sm btn-outline-danger rounded-pill py-0 px-3 fw-semibold"
              style={{ fontSize: "0.73rem" }}
              onClick={onCancel}
            >
              Stop / Cancel
            </button>
          )}
          <span
            className={`xv-deploy-pct font-monospace ${
              isError
                ? "xv-deploy-pct--error"
                : isDone
                  ? "xv-deploy-pct--done"
                  : ""
            }`}
          >
            {pct.toFixed(1)}
            <span className="xv-deploy-pct-sym">%</span>
          </span>
        </div>
      </div>

      {/* Glowing shimmer progress bar */}
      <div
        className="xv-progress-track xv-progress-track--elite mb-3"
        role="progressbar"
        aria-valuenow={Math.round(pct)}
        aria-valuemin={0}
        aria-valuemax={100}
      >
        <div
          className={`xv-progress-fill xv-progress-fill--elite ${
            isError
              ? "xv-progress-fill--error"
              : isDone
                ? "xv-progress-fill--done"
                : "xv-progress-fill--running"
          }`}
          style={{
            width: `${busy && pct < 4 ? 5 : pct}%`,
          }}
        >
          {!isDone && !isError && <span className="xv-progress-tip" aria-hidden="true" />}
        </div>
      </div>

      {/* Compact pipeline stepper */}
      <div className="xv-stage-rail mb-3" aria-label={getStepperAriaLabel(variant)}>
        {pipelineSteps.map((step, idx) => {
          const stepDone = isDone || idx < activeStepIdx;
          const stepActive = !isDone && !isError && idx === activeStepIdx;
          const stepError = isError && idx === activeStepIdx;
          return (
            <div key={step.key} className="xv-stage-node-wrap">
              <div
                className={`xv-stage-pill ${
                  stepError
                    ? "xv-stage-pill--error"
                    : stepDone
                      ? "xv-stage-pill--done"
                      : stepActive
                        ? "xv-stage-pill--active"
                        : ""
                }`}
              >
                <span className="xv-stage-dot" aria-hidden="true">
                  {stepDone ? "✓" : stepError ? "!" : idx + 1}
                </span>
                <span className="xv-stage-label">{step.label}</span>
              </div>
              {idx < pipelineSteps.length - 1 && (
                <div
                  className={`xv-stage-line ${stepDone ? "xv-stage-line--done" : ""}`}
                  aria-hidden="true"
                />
              )}
            </div>
          );
        })}
      </div>

      {/* Live write speed KPIs + sparkline */}
      {showTelemetryPanel && (
        <div className="xv-tele-wrap mb-3">
          <div className="xv-tele-kpis">
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <div className="xv-tele-label">
                Written {lastDrive ? `(${lastDrive}:\\)` : ""}
              </div>
              <div className="xv-tele-value font-monospace">
                {lastWrittenGiB !== null ? `${lastWrittenGiB.toFixed(2)} GiB` : "—"}
              </div>
              <div className="xv-tele-sub">est. ~20.0 GiB total</div>
            </div>

            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <div className="xv-tele-label">Write Speed</div>
              <div className="xv-tele-value font-monospace" style={{ color: strokeColor }}>
                {currentRate !== null ? `${currentRate.toFixed(2)} MB/s` : "—"}
              </div>
              <div className="xv-tele-sub font-monospace">
                Peak {peakRate > 0 ? `${peakRate.toFixed(2)} MB/s` : "—"}
              </div>
            </div>

            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <div className="xv-tele-label">Average / ETA</div>
              <div className="xv-tele-value font-monospace">
                {computedAvg !== null ? `${computedAvg.toFixed(2)} MB/s` : "—"}
              </div>
              <div className="xv-tele-sub font-monospace">ETA {etaLabel}</div>
            </div>

            <div className="xv-tele-kpi xv-tele-kpi--elite">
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

          <div className="xv-tele-chart-box xv-tele-chart-box--elite">
            <div className="d-flex justify-content-between align-items-center mb-1">
              <span className="xv-tele-label mb-0">Live Write Throughput (MB/s)</span>
              <span className="xv-tele-sub font-monospace">
                0 – {spark.maxVal.toFixed(1)} MB/s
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
                    <stop offset="0%" stopColor={strokeColor} stopOpacity="0.38" />
                    <stop offset="65%" stopColor={strokeColor} stopOpacity="0.09" />
                    <stop offset="100%" stopColor={strokeColor} stopOpacity="0.0" />
                  </linearGradient>
                </defs>
                <line
                  x1="0"
                  y1={spark.height * 0.25}
                  x2={spark.width}
                  y2={spark.height * 0.25}
                  stroke="currentColor"
                  strokeOpacity="0.07"
                />
                <line
                  x1="0"
                  y1={spark.height * 0.5}
                  x2={spark.width}
                  y2={spark.height * 0.5}
                  stroke="currentColor"
                  strokeOpacity="0.1"
                  strokeDasharray="3 4"
                />
                <line
                  x1="0"
                  y1={spark.height * 0.75}
                  x2={spark.width}
                  y2={spark.height * 0.75}
                  stroke="currentColor"
                  strokeOpacity="0.07"
                />
                {computedAvg !== null && computedAvg > 0 && (
                  <line
                    x1="0"
                    y1={spark.avgY}
                    x2={spark.width}
                    y2={spark.avgY}
                    stroke={strokeColor}
                    strokeOpacity="0.5"
                    strokeDasharray="4 3"
                    strokeWidth="1"
                  />
                )}
                <path d={spark.area} fill="url(#xvSpeedGrad)" />
                <path
                  d={spark.line}
                  fill="none"
                  stroke={strokeColor}
                  strokeWidth="2.4"
                  strokeLinejoin="round"
                  strokeLinecap="round"
                />
                {spark.lastPt && (
                  <>
                    <circle
                      cx={spark.lastPt.x}
                      cy={spark.lastPt.y}
                      r="5.5"
                      fill={strokeColor}
                      fillOpacity="0.22"
                    />
                    <circle
                      cx={spark.lastPt.x}
                      cy={spark.lastPt.y}
                      r="2.8"
                      fill={strokeColor}
                    />
                  </>
                )}
              </svg>
            )}
          </div>
        </div>
      )}

      {/* Live console readout or structured error card */}
      {isError && progress?.error ? (
        <FormattedErrorCard raw={progress.error} compact />
      ) : (
        <div
          className={`xv-deploy-log font-monospace small ${
            isError ? "xv-deploy-log--error" : "xv-text-secondary"
          }`}
        >
          <span className="xv-deploy-log-prompt" aria-hidden="true">
            {isError ? "!" : isDone ? "✓" : "›"}
          </span>
          <span style={{ overflowWrap: "anywhere", minWidth: 0 }}>
            {progress?.message ?? "Preparing deployment pipeline…"}
          </span>
        </div>
      )}
    </div>
  );
}
