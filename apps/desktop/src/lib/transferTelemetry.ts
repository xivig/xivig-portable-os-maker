export type TransferStatusKind =
  | "preparing"
  | "writing"
  | "slow"
  | "io-wait"
  | "done"
  | "error";

export interface ParsedTransferSample {
  drive: string;
  writtenGiB: number;
  rateMBs: number;
  avgMBs: number | null;
  estPercent: number | null;
  idleLabel: string | null;
  status: TransferStatusKind;
}

const ESTIMATED_TOTAL_GIB = 20.0;

/**
 * Parses live volume telemetry strings emitted by `windows-engine::real_runner`:
 * - `W:\ 3.19 GiB written · 3.90 MB/s (avg 2.85 MB/s) · est. 16% (4m 12s elapsed)`
 * - `W:\ 3.19 GiB written · 3.90 MB/s · est. 16% (4m 12s elapsed)`
 * - `W:\ 0.47 GiB written · 0.00 MB/s (avg 0.30 MB/s) · slow USB 2.0 media — est. 2% (50m 43s elapsed)`
 * - `W:\ 0.47 GiB written (est. 2%) — waiting on disk/I/O (35s without new bytes, 2m 10s elapsed)`
 */
export function parseTransferMetrics(message: string): ParsedTransferSample | null {
  const driveMatch = /^([A-Z]):\\\s+([0-9]+(?:\.[0-9]+)?)\s+GiB\s+written/i.exec(
    message.trim()
  );
  if (!driveMatch || !driveMatch[1] || !driveMatch[2]) {
    return null;
  }

  const drive = driveMatch[1].toUpperCase();
  const writtenGiB = Number.parseFloat(driveMatch[2]);
  if (!Number.isFinite(writtenGiB)) {
    return null;
  }

  const rateMatch = /·\s*([0-9]+(?:\.[0-9]+)?)\s+MB\/s/i.exec(message);
  const avgMatch = /\(avg\s+([0-9]+(?:\.[0-9]+)?)\s+MB\/s\)/i.exec(message);
  const estMatch = /est\.\s*([0-9]+(?:\.[0-9]+)?)%/i.exec(message);
  const waitMatch = /waiting on disk\/I\/O\s*\(([^,)]+)/i.exec(message);
  const isSlow = /slow\s+USB/i.test(message);

  const rateMBs = rateMatch?.[1] ? Number.parseFloat(rateMatch[1]) : 0;
  const avgMBs = avgMatch?.[1] ? Number.parseFloat(avgMatch[1]) : null;
  const estPercent = estMatch?.[1] ? Number.parseFloat(estMatch[1]) : null;

  let status: TransferStatusKind = "writing";
  if (waitMatch) {
    status = "io-wait";
  } else if (isSlow) {
    status = "slow";
  }

  return {
    drive,
    writtenGiB,
    rateMBs: Number.isFinite(rateMBs) ? rateMBs : 0,
    avgMBs: avgMBs !== null && Number.isFinite(avgMBs) ? avgMBs : null,
    estPercent: estPercent !== null && Number.isFinite(estPercent) ? estPercent : null,
    idleLabel: waitMatch?.[1] ? waitMatch[1].trim() : null,
    status,
  };
}

export function formatEta(
  writtenGiB: number,
  rateMBs: number,
  estimatedTotalGiB = ESTIMATED_TOTAL_GIB
): string | null {
  if (!Number.isFinite(rateMBs) || rateMBs < 0.15) {
    return null;
  }
  const remainingGiB = Math.max(0, estimatedTotalGiB - writtenGiB);
  if (remainingGiB <= 0.05) {
    return "< 1m";
  }
  const remainingSecs = Math.round((remainingGiB * 1024) / rateMBs);
  if (!Number.isFinite(remainingSecs) || remainingSecs > 86_400 * 2) {
    return null;
  }
  const hrs = Math.floor(remainingSecs / 3600);
  const mins = Math.floor((remainingSecs % 3600) / 60);
  const secs = remainingSecs % 60;
  if (hrs > 0) return `~${hrs}h ${String(mins).padStart(2, "0")}m`;
  if (mins > 0) return `~${mins}m ${String(secs).padStart(2, "0")}s`;
  return `~${secs}s`;
}

export function formatTransferStatusLabel(status: TransferStatusKind): string {
  switch (status) {
    case "preparing":
      return "Preparing";
    case "writing":
      return "Transferring";
    case "slow":
      return "Slow Media";
    case "io-wait":
      return "I/O Wait";
    case "done":
      return "Completed";
    case "error":
      return "Stopped";
  }
}
