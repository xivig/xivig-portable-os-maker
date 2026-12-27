import { useId, useState } from "react";
import { formatErrorDetails, type ErrorStatPill } from "../lib/errorFormatter";

interface FormattedErrorCardProps {
  raw: string;
  compact?: boolean;
}

function pillClass(tone: ErrorStatPill["tone"]): string {
  switch (tone) {
    case "danger":
      return "xv-err-pill xv-err-pill--danger";
    case "warn":
      return "xv-err-pill xv-err-pill--warn";
    case "info":
      return "xv-err-pill xv-err-pill--info";
    default:
      return "xv-err-pill xv-err-pill--neutral";
  }
}

export function FormattedErrorCard({ raw, compact = false }: FormattedErrorCardProps) {
  const [expanded, setExpanded] = useState(false);
  const [copied, setCopied] = useState(false);
  const panelId = useId();
  const parsed = formatErrorDetails(raw);

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(parsed.details);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      /* ignore clipboard refusal */
    }
  };

  return (
    <div
      className={`xv-err-card ${compact ? "xv-err-card--compact" : ""}`}
      role="alert"
    >
      <div className="xv-err-head">
        <span className="xv-err-icon" aria-hidden="true">
          <svg
            width="14"
            height="14"
            viewBox="0 0 16 16"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.9"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M8 1.8 14.5 13H1.5L8 1.8Z" />
            <path d="M8 6.2v3.2" />
            <circle cx="8" cy="11.4" r="0.55" fill="currentColor" stroke="none" />
          </svg>
        </span>
        <div className="min-w-0 flex-grow-1">
          <div className="xv-err-title">{parsed.title}</div>
          {parsed.pills.length > 0 && (
            <div className="xv-err-pills">
              {parsed.pills.map((p, i) => (
                <span key={`${p.label}-${i}`} className={pillClass(p.tone)}>
                  {p.label}
                </span>
              ))}
            </div>
          )}
        </div>
      </div>

      <div className="xv-err-summary">{parsed.summary}</div>

      {parsed.recommendation && (
        <div className="xv-err-tip">
          <span className="xv-err-tip-label">Next step</span>
          <span>{parsed.recommendation}</span>
        </div>
      )}

      <div className="xv-err-details">
        <div className="xv-err-details-bar">
          <button
            type="button"
            className="xv-err-details-toggle"
            aria-expanded={expanded}
            aria-controls={panelId}
            onClick={() => setExpanded((prev) => !prev)}
          >
            <span aria-hidden="true">{expanded ? "▾" : "▸"}</span>
            <span>Technical details</span>
          </button>
          <button
            type="button"
            className="xv-err-copy-btn"
            onClick={() => void handleCopy()}
          >
            {copied ? "Copied" : "Copy"}
          </button>
        </div>
        {expanded && (
          <pre id={panelId} className="xv-err-pre">
            {parsed.details}
          </pre>
        )}
      </div>
    </div>
  );
}
