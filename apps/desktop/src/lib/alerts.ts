import Swal from "sweetalert2";
import type { DiskInfo, ImageMetadata, PartitionOperationPlan } from "../types";
import { formatErrorDetails, type ErrorStatPill } from "./errorFormatter";
import { formatBusLabel, formatBytesGiB, formatDiskSerial } from "./format";
import { playErrorSound, playSuccessSound, playWarningSound } from "./sound";

function escapeHtml(raw: string): string {
  return raw
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function getBaseClasses() {
  return {
    popup: "xv-swal-popup",
    title: "xv-swal-title",
    htmlContainer: "xv-swal-body",
    confirmButton: "xv-swal-confirm",
    cancelButton: "xv-swal-cancel",
    actions: "xv-swal-actions",
  };
}

export async function confirmPartitionActionAlert(params: {
  disk: DiskInfo;
  plan: PartitionOperationPlan;
}): Promise<boolean> {
  const { disk, plan } = params;
  if (plan.destructive) {
    playWarningSound();
  }
  const result = await Swal.fire({
    icon: plan.destructive ? "warning" : "question",
    iconColor: plan.destructive ? "#ef4444" : "#3b82f6",
    title: plan.destructive
      ? `Execute Destructive Partition Change?`
      : `Execute Partition Change?`,
    html: `
      <div class="xv-swal-subtitle">
        ${
          plan.destructive
            ? "This operation can <strong>permanently erase data</strong> on the selected target disk or partition."
            : "This operation modifies partition metadata or drive-letter assignments on the selected disk."
        }
        UAC will launch the signed privileged worker for final confirmation.
      </div>
      <div class="xv-swal-grid">
        <div class="xv-swal-row"><span>ACTION</span><code>${escapeHtml(plan.summary)}</code></div>
        <div class="xv-swal-row"><span>TARGET</span><code>Disk ${disk.fingerprint.diskNumber} · ${escapeHtml(disk.fingerprint.model)}</code></div>
        <div class="xv-swal-row"><span>SERIAL</span><code>${escapeHtml(formatDiskSerial(disk.fingerprint.serial))}</code></div>
        <div class="xv-swal-row"><span>CAPACITY</span><code>${escapeHtml(formatBytesGiB(disk.fingerprint.capacityBytes))} · ${escapeHtml(formatBusLabel(disk.fingerprint.busType))}</code></div>
        <div class="xv-swal-row"><span>CONFIRM</span><code>${escapeHtml(plan.confirmationPhrase)}</code></div>
      </div>
    `,
    showCancelButton: true,
    reverseButtons: true,
    focusCancel: true,
    confirmButtonText: "Continue to UAC",
    cancelButtonText: "Cancel",
    buttonsStyling: false,
    allowOutsideClick: false,
    customClass: {
      ...getBaseClasses(),
      confirmButton: plan.destructive
        ? "xv-swal-confirm xv-swal-confirm--danger"
        : "xv-swal-confirm xv-swal-confirm--success",
    },
  });

  return result.isConfirmed;
}

export async function confirmRealDeployAlert(params: {
  disk: DiskInfo;
  image: ImageMetadata;
  editionName: string;
  sourcePath: string;
  expectedSha256: string;
}): Promise<boolean> {
  const { disk, image, editionName, sourcePath, expectedSha256 } = params;
  playWarningSound();
  const sha = expectedSha256.trim();
  const shaHtml = sha
    ? `<span class="xv-swal-pill xv-swal-pill--warn">CHECKED PRE-DISM (${escapeHtml(sha.slice(0, 12))}…)</span>`
    : `<span class="xv-swal-pill xv-swal-pill--warn">NOT CHECKED — origin/integrity unverified</span>`;

  const result = await Swal.fire({
    icon: "warning",
    iconColor: "#ef4444",
    title: `Erase Disk ${disk.fingerprint.diskNumber} & Deploy Windows?`,
    html: `
      <div class="xv-swal-subtitle">
        All partitions and data on this physical drive will be <strong>permanently erased</strong>.
        UAC will launch the signed privileged worker for final confirmation.
      </div>
      <div class="xv-swal-grid">
        <div class="xv-swal-row"><span>TARGET</span><code>Disk ${disk.fingerprint.diskNumber} · ${escapeHtml(disk.fingerprint.model)}</code></div>
        <div class="xv-swal-row"><span>SERIAL</span><code>${escapeHtml(formatDiskSerial(disk.fingerprint.serial))}</code></div>
        <div class="xv-swal-row"><span>CAPACITY</span><code>${escapeHtml(formatBytesGiB(disk.fingerprint.capacityBytes))} · ${escapeHtml(formatBusLabel(disk.fingerprint.busType))}</code></div>
        <div class="xv-swal-row"><span>EDITION</span><code>${escapeHtml(editionName)}</code></div>
        <div class="xv-swal-row"><span>IMAGE</span><code>${escapeHtml(image.fileName)}</code></div>
        <div class="xv-swal-row"><span>SOURCE</span><code>${escapeHtml(sourcePath)}</code></div>
        <div class="xv-swal-row"><span>SHA-256</span>${shaHtml}</div>
      </div>
    `,
    showCancelButton: true,
    reverseButtons: true,
    focusCancel: true,
    confirmButtonText: "Continue to UAC",
    cancelButtonText: "Cancel",
    buttonsStyling: false,
    allowOutsideClick: false,
    customClass: {
      ...getBaseClasses(),
      confirmButton: "xv-swal-confirm xv-swal-confirm--danger",
    },
  });

  return result.isConfirmed;
}

export async function showDeploySuccessAlert(
  title: string,
  message: string
): Promise<void> {
  playSuccessSound();
  await Swal.fire({
    icon: "success",
    iconColor: "#10b981",
    title,
    text: message,
    confirmButtonText: "Done",
    buttonsStyling: false,
    customClass: {
      ...getBaseClasses(),
      confirmButton: "xv-swal-confirm xv-swal-confirm--success",
    },
  });
}

function errPillToneClass(tone: ErrorStatPill["tone"]): string {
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

export async function showErrorAlert(
  title: string,
  message: string
): Promise<void> {
  playErrorSound();
  const parsed = formatErrorDetails(message);
  const showTechnical =
    parsed.details.length > 100 ||
    parsed.details.includes("\n") ||
    parsed.pills.length > 0;
  const pillsHtml = parsed.pills.length
    ? `<div class="xv-err-pills">${parsed.pills
        .map(
          (p) =>
            `<span class="${errPillToneClass(p.tone)}">${escapeHtml(p.label)}</span>`
        )
        .join("")}</div>`
    : "";
  const tipHtml = parsed.recommendation
    ? `<div class="xv-err-tip"><span class="xv-err-tip-label">Next step</span><span>${escapeHtml(parsed.recommendation)}</span></div>`
    : "";
  const detailsHtml = showTechnical
    ? `<details class="xv-err-details"><summary class="xv-err-details-summary"><span>Technical details</span></summary><pre class="xv-err-pre">${escapeHtml(parsed.details)}</pre></details>`
    : "";

  await Swal.fire({
    icon: "error",
    iconColor: "#ef4444",
    title,
    html: `<div class="xv-err-card">${pillsHtml}<div class="xv-err-summary">${escapeHtml(parsed.summary)}</div>${tipHtml}${detailsHtml}</div>`,
    confirmButtonText: "Close",
    buttonsStyling: false,
    customClass: {
      ...getBaseClasses(),
      confirmButton: "xv-swal-confirm xv-swal-confirm--danger",
    },
  });
}
