import { useEffect, useState } from "react";
import Swal from "sweetalert2";

export type ActivityBarState = "IDLE" | "RUNNING" | "DONE" | "ERROR";

interface ActivityProgressBarProps {
  state: ActivityBarState;
  text: string;
  percent: number;
  speedMbps?: number | null;
  etaSeconds?: number | null;
  logLines: string[];
  onDiagnostics: () => void;
}

function formatElapsed(totalSeconds: number): string {
  const m = Math.floor(totalSeconds / 60);
  const s = totalSeconds % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

export function ActivityProgressBar({
  state,
  text,
  percent,
  speedMbps,
  etaSeconds,
  logLines,
  onDiagnostics,
}: ActivityProgressBarProps) {
  const [expanded, setExpanded] = useState(false);
  const [copied, setCopied] = useState(false);
  const [elapsed, setElapsed] = useState(0);

  useEffect(() => {
    if (state !== "RUNNING") return;
    setElapsed(0);
    const id = window.setInterval(() => {
      setElapsed((prev) => prev + 1);
    }, 1000);
    return () => {
      window.clearInterval(id);
    };
  }, [state]);

  const handleCopy = async () => {
    const content = logLines.length > 0 ? logLines.join("\n") : text || "Idle";
    try {
      await navigator.clipboard.writeText(content);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      const ta = document.createElement("textarea");
      ta.value = content;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      try {
        document.execCommand("copy");
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1600);
      } finally {
        document.body.removeChild(ta);
      }
    }
  };

  const escapeHtml = (raw: string) =>
    raw
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");

  const handleDiagnosticsClick = () => {
    if (state !== "RUNNING") {
      onDiagnostics();
      return;
    }
    // Never unmount the active running view (which stops listeners & appears hung).
    // Show a live, non-blocking diagnostics modal instead.
    const logPreview =
      logLines.length > 0 ? logLines.slice(0, 25).join("\n") : text || "Running…";
    const speedTxt =
      typeof speedMbps === "number" && speedMbps > 0 ? `${speedMbps.toFixed(1)} MB/s` : "—";
    const etaTxt =
      typeof etaSeconds === "number" && etaSeconds > 0 ? formatElapsed(etaSeconds) : "—";
    void Swal.fire({
      icon: "info",
      title: "Live Operation Diagnostics",
      html: `
        <div class="text-start small">
          <div class="mb-2">
            <strong>Status:</strong> ${escapeHtml(state)} &nbsp;·&nbsp;
            <strong>Progress:</strong> ${clamped.toFixed(0)}% &nbsp;·&nbsp;
            <strong>Speed:</strong> ${speedTxt} &nbsp;·&nbsp;
            <strong>ETA:</strong> ${etaTxt} &nbsp;·&nbsp;
            <strong>Elapsed:</strong> ${formatElapsed(elapsed)}
          </div>
          <div class="mb-2 text-secondary">${escapeHtml(text)}</div>
          <pre style="max-height:200px;overflow:auto;font-size:0.72rem;padding:0.5rem;border-radius:8px;background:rgba(15,23,42,0.08);white-space:pre-wrap;word-break:break-word;">${escapeHtml(logPreview)}</pre>
          <div class="text-secondary mt-2" style="font-size:0.74rem;">
            Keeping this view open so the running operation continues uninterrupted.
          </div>
        </div>
      `,
      confirmButtonText: "Keep Watching",
      buttonsStyling: false,
      customClass: {
        popup: "xv-swal-popup",
        title: "xv-swal-title",
        confirmButton: "btn btn-sm xv-btn-primary-glow px-4",
      },
    });
  };

  const pillClass =
    state === "RUNNING"
      ? "xv-dt-pill--info"
      : state === "DONE"
        ? "xv-dt-pill--safe"
        : state === "ERROR"
          ? "xv-dt-pill--danger"
          : "xv-dt-pill--idle";

  const clamped = Math.max(0, Math.min(100, percent));

  return (
    <div className="xv-dt-footer">
      <div className="d-flex flex-wrap align-items-center justify-content-between gap-2">
        <button
          type="button"
          className="btn btn-link p-0 text-decoration-none d-flex align-items-center gap-2 min-w-0 flex-grow-1 text-start"
          onClick={() => logLines.length > 0 && setExpanded((v) => !v)}
          title={logLines.length > 0 ? "Toggle live operation log" : "Activity status"}
        >
          <span className="fw-bold small xv-text-primary text-nowrap">
            ∿ Activity &amp; Progress
          </span>
          <span className={`xv-dt-pill ${pillClass}`}>{state}</span>
          <span className="small xv-text-secondary text-truncate">{text}</span>
          {state === "RUNNING" && (
            <span className="small font-monospace xv-text-secondary text-nowrap ms-auto me-1">
              {typeof speedMbps === "number" && speedMbps > 0 ? `${speedMbps.toFixed(1)} MB/s · ` : ""}
              {typeof etaSeconds === "number" && etaSeconds > 0 ? `ETA ${formatElapsed(etaSeconds)} · ` : ""}
              {clamped.toFixed(0)}% · {formatElapsed(elapsed)}
            </span>
          )}
          {state !== "RUNNING" && logLines.length > 0 && (
            <span className="small xv-text-secondary text-nowrap ms-auto me-1">
              {typeof speedMbps === "number" && speedMbps > 0 && state === "DONE"
                ? `avg ${speedMbps.toFixed(1)} MB/s · `
                : ""}
              {expanded ? "▾ Hide log" : `▸ Log (${logLines.length})`}
            </span>
          )}
        </button>

        <div className="d-flex align-items-center gap-2">
          <button
            type="button"
            className="xv-dt-btn-outline py-1 px-3"
            onClick={() => void handleCopy()}
          >
            {copied ? "Copied!" : "Copy log"}
          </button>
          <button
            type="button"
            className="xv-dt-btn-outline py-1 px-3"
            onClick={handleDiagnosticsClick}
            title={
              state === "RUNNING"
                ? "Inspect live diagnostics without interrupting the running operation"
                : "Open Recovery & Diagnostics"
            }
          >
            Diagnostics...
          </button>
        </div>
      </div>

      {(state === "RUNNING" || clamped > 0) && (
        <div className="progress mt-2" style={{ height: 6 }}>
          <div
            className={`progress-bar ${
              state === "ERROR"
                ? "bg-danger"
                : state === "DONE"
                  ? "bg-success"
                  : "progress-bar-striped progress-bar-animated"
            }`}
            style={{ width: `${Math.max(2, clamped)}%` }}
          />
        </div>
      )}

      {expanded && logLines.length > 0 && (
        <pre
          className="xv-note-raw mt-2 mb-0"
          style={{ maxHeight: 140 }}
        >
          {logLines.join("\n")}
        </pre>
      )}
    </div>
  );
}
