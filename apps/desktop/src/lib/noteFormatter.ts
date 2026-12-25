export type NoteSeverity = "pass" | "warn" | "info";

export interface FormattedExecutionNote {
  stage: string;
  title: string;
  severity: NoteSeverity;
  summary: string;
  bullets: string[];
  raw: string;
}

const STAGE_TITLES: Record<string, string> = {
  "partition-layout": "Partition Layout (DiskPart)",
  "apply-image": "Image Application (DISM)",
  "configure-bootloader": "UEFI Bootloader (BCDBoot)",
  "configure-recovery": "WinRE Recovery (ReAgentC)",
};

function summarizeDiskPart(raw: string): {
  summary: string;
  bullets: string[];
} {
  const bullets: string[] = [];
  const lower = raw.toLowerCase();
  if (lower.includes("is now the selected disk")) {
    const match = /disk\s+(\d+)\s+is now the selected disk/i.exec(raw);
    bullets.push(match?.[1] ? `Selected Disk ${match[1]}` : "Selected target disk");
  }
  if (lower.includes("succeeded in cleaning")) {
    bullets.push("Cleaned existing partition table");
  }
  if (lower.includes("successfully converted") && lower.includes("gpt")) {
    bullets.push("Converted disk to GPT (with auto 16 MiB MSR)");
  }
  if (lower.includes("successfully formatted")) {
    const count = (lower.match(/successfully formatted/g) ?? []).length;
    bullets.push(
      `Formatted ${count} volume${count === 1 ? "" : "s"} (EFI, Windows, Recovery)`
    );
  }
  if (lower.includes("shrunk the volume")) {
    const match = /shrunk the volume by:\s*([0-9]+\s*(?:mb|gb))/i.exec(raw);
    bullets.push(match?.[1] ? `Reserved ${match[1]} for Recovery` : "Shrank OS volume for Recovery");
  }
  if (lower.includes("successfully set the partition id")) {
    bullets.push("Applied WinRE recovery partition GUID & attributes");
  }
  return {
    summary:
      bullets.length > 0
        ? "GPT layout created and formatted successfully."
        : "DiskPart step completed.",
    bullets,
  };
}

function summarizeDism(raw: string): {
  summary: string;
  bullets: string[];
  cleanedRaw: string;
} {
  const pctMatches = [...raw.matchAll(/([0-9]+(?:\.[0-9]+)?)%/g)];
  const lastPct = pctMatches.at(-1)?.[1];
  const bullets: string[] = [];
  if (/completed successfully/i.test(raw)) {
    bullets.push("DISM completed successfully");
  }
  if (lastPct) {
    bullets.push(`Final reported progress: ${lastPct}%`);
  }
  const nonBarLines = raw
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.length > 0 && !/^\[=*\s*[0-9.]*%?\s*=*\]?$/.test(l) && l !== "]");
  return {
    summary: /completed successfully/i.test(raw)
      ? "Windows image applied successfully."
      : "DISM finished image application.",
    bullets,
    cleanedRaw: nonBarLines.join("\n") || raw.trim(),
  };
}

export function formatExecutionNote(note: string): FormattedExecutionNote {
  const trimmed = note.trim();
  const headerMatch = /^([a-z][a-z0-9-]*(?:\s*\([^)]*\))?):\s*([\s\S]*)$/i.exec(trimmed);
  const colonIdx = trimmed.indexOf(":");
  const prefix = headerMatch?.[1]
    ? headerMatch[1].trim()
    : colonIdx > 0
      ? trimmed.slice(0, colonIdx).trim()
      : "";
  const body = headerMatch?.[2] !== undefined
    ? headerMatch[2].trim()
    : colonIdx > 0
      ? trimmed.slice(colonIdx + 1).trim()
      : trimmed;

  const isWarn =
    /skipped\/warning|staging warning|warning/i.test(prefix) ||
    /failed\s*\(exit/i.test(body);
  const baseStage = prefix.replace(/\s*\(.*\)$/, "").trim();
  const title = STAGE_TITLES[baseStage] ?? (prefix || "Note");

  if (baseStage === "partition-layout") {
    const dp = summarizeDiskPart(body);
    return {
      stage: baseStage,
      title,
      severity: isWarn ? "warn" : "pass",
      summary: dp.summary,
      bullets: dp.bullets,
      raw: body,
    };
  }

  if (baseStage === "apply-image") {
    const dm = summarizeDism(body);
    return {
      stage: baseStage,
      title,
      severity: isWarn ? "warn" : "pass",
      summary: dm.summary,
      bullets: dm.bullets,
      raw: dm.cleanedRaw,
    };
  }

  if (baseStage === "configure-bootloader") {
    return {
      stage: baseStage,
      title,
      severity: isWarn ? "warn" : "pass",
      summary: isWarn
        ? "Bootloader step returned a warning."
        : "UEFI boot files configured successfully.",
      bullets: [],
      raw: body,
    };
  }

  if (baseStage === "configure-recovery") {
    return {
      stage: baseStage,
      title,
      severity: isWarn ? "warn" : "pass",
      summary: isWarn
        ? "WinRE remains inside Windows\\System32\\Recovery (non-fatal warning)."
        : "WinRE registered on the Recovery partition.",
      bullets: [],
      raw: body,
    };
  }

  return {
    stage: baseStage || "info",
    title,
    severity: isWarn ? "warn" : "info",
    summary: body.length > 140 ? `${body.slice(0, 140)}…` : body,
    bullets: [],
    raw: body,
  };
}
