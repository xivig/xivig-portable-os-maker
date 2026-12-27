export interface ErrorStatPill {
  label: string;
  tone: "danger" | "warn" | "info" | "neutral";
}

export interface FormattedError {
  title: string;
  summary: string;
  recommendation: string | null;
  pills: ErrorStatPill[];
  details: string;
}

function cleanPrefix(raw: string): { recoveryRequired: boolean; body: string } {
  let body = raw.trim();
  let recoveryRequired = false;
  if (/^RecoveryRequired:\s*/i.test(body)) {
    recoveryRequired = true;
    body = body.replace(/^RecoveryRequired:\s*/i, "").trim();
  }
  body = body
    .replace(/^Operation blocked by safety policy:\s*/i, "")
    .replace(/^Failed to read storage metadata:\s*/i, "")
    .replace(/^storage-read-error:\s*/i, "")
    .replace(/^safety-violation:\s*/i, "")
    .trim();
  return { recoveryRequired, body };
}

function extractRobocopyStats(body: string): {
  filesCopied?: string;
  filesTotal?: string;
  filesFailed?: string;
  bytesCopied?: string;
  speed?: string;
} {
  const stats: {
    filesCopied?: string;
    filesTotal?: string;
    filesFailed?: string;
    bytesCopied?: string;
    speed?: string;
  } = {};
  const filesMatch = /Files\s*:\s*([\d,]+)\s+([\d,]+)\s+([\d,]+)\s+([\d,]+)\s+([\d,]+)/i.exec(body);
  if (filesMatch) {
    stats.filesTotal = filesMatch[1];
    stats.filesCopied = filesMatch[2];
    stats.filesFailed = filesMatch[5];
  }
  const bytesMatch =
    /Bytes\s*:\s*([\d.]+\s*[tgmk]?b?)\s+([\d.]+\s*[tgmk]?b?)/i.exec(body);
  if (bytesMatch) {
    stats.bytesCopied = bytesMatch[2]?.trim();
  }
  const speedMatch = /Speed\s*:\s*([\d.]+\s*MegaBytes\/min)/i.exec(body);
  if (speedMatch) {
    stats.speed = speedMatch[1]?.trim();
  }
  return stats;
}

export function formatErrorDetails(raw: string): FormattedError {
  const trimmed = raw.trim();
  const { recoveryRequired, body } = cleanPrefix(trimmed);
  const pills: ErrorStatPill[] = [];

  if (recoveryRequired) {
    pills.push({ label: "Recovery Required", tone: "danger" });
  }

  // 1. Critical Windows Registry hive verification failure
  const hiveMatch = /critical Windows Registry hive[^:]*:\s*([^.]+)\./i.exec(body);
  if (hiveMatch || /missing or empty critical Windows Registry hive/i.test(body)) {
    const driveMatch = /\bon\s+([A-Z]:\\)/i.exec(body);
    const listText = hiveMatch?.[1]?.trim() ?? "SYSTEM, SOFTWARE, SAM, SECURITY, DEFAULT";
    const hiveCount = listText.split(",").filter((s) => s.trim().length > 0).length;
    pills.push({ label: `${hiveCount} hive${hiveCount === 1 ? "" : "s"}`, tone: "danger" });
    if (driveMatch?.[1]) {
      pills.push({ label: driveMatch[1], tone: "neutral" });
    }
    const hasAccessDenied = /access denied/i.test(body);
    return {
      title: "Registry Hive Verification Failed",
      summary: driveMatch?.[1]
        ? `Could not verify ${hiveCount} required Windows Registry hive(s) on ${driveMatch[1]}: ${listText}.`
        : `Could not verify required Windows Registry hive(s): ${listText}.`,
      recommendation: hasAccessDenied
        ? "Ensure the privileged worker is elevated (v1.3.15+ probes SYSTEM-ACL hives via read-only backup listing)."
        : "Update to the latest Xivig OS Studio release and re-run OS Migration, or verify the target disk is healthy and connected.",
      pills,
      details: trimmed,
    };
  }

  // 2. Robocopy file mirror failure
  const roboMatch = /`?robocopy\.exe`?\s+failed\s*\(exit\s*(-?\d+)\)/i.exec(body);
  if (roboMatch) {
    const exitCode = roboMatch[1] ?? "?";
    pills.push({ label: `Exit ${exitCode}`, tone: "danger" });
    const stats = extractRobocopyStats(body);
    if (stats.filesFailed && stats.filesFailed !== "0") {
      pills.push({ label: `${stats.filesFailed} failed`, tone: "warn" });
    }
    if (stats.bytesCopied) {
      pills.push({ label: `${stats.bytesCopied} copied`, tone: "info" });
    }
    const has1920 = /ERROR\s+1920|0x00000780/i.test(body);
    const has32 = /ERROR\s+32|being used by another process/i.test(body);
    const isWinApps = /WindowsApps/i.test(body);

    if (has1920 && isWinApps) {
      pills.push({ label: "ERROR 1920", tone: "warn" });
      return {
        title: "WindowsApps Access Error (ERROR 1920)",
        summary:
          stats.filesCopied && stats.filesTotal && stats.filesFailed
            ? `${stats.filesCopied} of ${stats.filesTotal} files copied, and ${stats.filesFailed} item(s) inside WindowsApps returned ERROR 1920 (not classified as harmless without reparse-tag verification).`
            : "Windows returned ERROR 1920 for one or more paths referencing WindowsApps (reparse-tag identity was not confirmed as benign).",
        recommendation:
          "Inspect Technical Details below to check whether the failing paths are IO_REPARSE_TAG_APPEXEC_LINK stubs or real files/permissions requiring attention.",
        pills,
        details: trimmed,
      };
    }

    if (has32) {
      pills.push({ label: "ERROR 32", tone: "warn" });
      return {
        title: "Locked Live-OS Files Interrupted Copy",
        summary:
          stats.filesCopied && stats.filesTotal && stats.filesFailed
            ? `${stats.filesCopied} of ${stats.filesTotal} files copied, but ${stats.filesFailed} file(s) were locked by running processes.`
            : "One or more source files were exclusively locked by Windows or a running app.",
        recommendation:
          "Verify the Volume Shadow Copy (VSS) service is enabled, close apps holding locks, or run OS Migration from WinPE.",
        pills,
        details: trimmed,
      };
    }

    return {
      title: `File Mirror Stopped (Exit ${exitCode})`,
      summary:
        stats.filesCopied && stats.filesTotal
          ? `Copied ${stats.filesCopied} of ${stats.filesTotal} files before Robocopy exited with code ${exitCode}.`
          : `Robocopy exited with code ${exitCode} before completing the OS file mirror.`,
      recommendation:
        "Inspect Technical Details below for the exact first failing path, check target disk health/space, and retry.",
      pills,
      details: trimmed,
    };
  }

  // 3. Disk identity / plan digest mismatch
  if (/identity mismatch|drifted since approval|does not match approved/i.test(body)) {
    pills.push({ label: "Safety Guard", tone: "warn" });
    return {
      title: "Disk Identity Verification Stopped",
      summary: body.length > 200 ? `${body.slice(0, 200)}…` : body,
      recommendation:
        "Click Refresh Disks, review the updated target plan, and re-confirm before executing.",
      pills,
      details: trimmed,
    };
  }

  // 3.5. DiskPart stale Virtual Disk Service (VDS) cache (0x80042556 / -2147211946)
  if (
    /-2147211946|0x80042556|cache has become corrupt|object which is not up-to-date/i.test(
      body
    )
  ) {
    pills.push({ label: "Exit -2147211946", tone: "danger" });
    pills.push({ label: "VDS 0x80042556", tone: "warn" });
    return {
      title: "Virtual Disk Service Cache Out of Date",
      summary:
        "Windows DiskPart reported a stale Virtual Disk Service cache (VDS_E_OBJECT_OUT_OF_DATE). Target disk state was not independently re-verified.",
      recommendation:
        "Inspect the disk state, click Refresh Disks, and retry. Automatic recovery requires post-RESCAN disk-identity revalidation and an explicitly approved retry policy; if it persists, reboot and re-check the disk.",
      pills,
      details: trimmed,
    };
  }

  // 3.6. DiskPart non-empty removable disk (0x8004255B / -2147211941)
  if (/-2147211941|0x8004255b|non-empty removable disk/i.test(body)) {
    pills.push({ label: "Exit -2147211941", tone: "danger" });
    pills.push({ label: "VDS 0x8004255B", tone: "warn" });
    return {
      title: "Removable Disk Must Be Cleaned First",
      summary:
        "Windows Virtual Disk Service cannot run this operation on a removable drive that still contains partitions.",
      recommendation:
        "Run Clean Disk on that removable drive first (erases all data on the drive), click Refresh Disks, and then retry the convert or partition action.",
      pills,
      details: trimmed,
    };
  }

  // 4. Generic BCDBoot / DiskPart / worker errors
  const toolMatch = /`?([a-z0-9_-]+\.exe)`?\s+failed\s*\(exit\s*(-?\d+)\)/i.exec(body);
  if (toolMatch) {
    const tool = toolMatch[1] ?? "Process";
    const exitCode = toolMatch[2] ?? "?";
    pills.push({ label: `Exit ${exitCode}`, tone: "danger" });
    const afterColon = body.slice(toolMatch.index + toolMatch[0].length).replace(/^:\s*/, "").trim();
    let firstSentence = afterColon.split(/\r?\n/)[0]?.trim() || afterColon;
    if (tool.toLowerCase() === "diskpart.exe") {
      const meaningful = afterColon
        .split(/\r?\n/)
        .map((l) => l.trim())
        .filter(
          (l) =>
            l.length > 0 &&
            !/^Microsoft DiskPart version/i.test(l) &&
            !/^Copyright \(C\) Microsoft/i.test(l) &&
            !/^On computer:/i.test(l) &&
            !/^Disk \d+ is now the selected disk\.?$/i.test(l) &&
            !/^Virtual Disk Service error:?$/i.test(l)
        );
      if (meaningful.length > 0) {
        firstSentence = meaningful[0]!;
      }
    }
    return {
      title: `${tool} Failed (Exit ${exitCode})`,
      summary:
        firstSentence.length > 180
          ? `${firstSentence.slice(0, 180)}…`
          : firstSentence || "Command returned a non-zero exit code.",
      recommendation: "Expand Technical Details for the exact command output and retry after resolving the cause.",
      pills,
      details: trimmed,
    };
  }

  // 5. Fallback — clean, readable, never raw monospace wall
  const cleanSummary = body.split(/\r?\n/)[0]?.trim() || body;
  return {
    title: recoveryRequired ? "Operation Requires Recovery" : "Operation Stopped",
    summary: cleanSummary.length > 200 ? `${cleanSummary.slice(0, 200)}…` : cleanSummary,
    recommendation: body.length > 200 || body.includes("\n")
      ? "Expand Technical Details below to inspect the full diagnostic message."
      : null,
    pills,
    details: trimmed,
  };
}
