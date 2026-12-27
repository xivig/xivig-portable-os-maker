import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useRef, useState } from "react";
import Swal from "sweetalert2";
import { ActivityProgressBar } from "../../components/ActivityProgressBar";
import {
  showDeploySuccessAlert,
  showErrorAlert,
} from "../../lib/alerts";
import { formatBytesGiB, formatDiskSerial, isSelectableTarget } from "../../lib/format";
import {
  createDriveBackup,
  executePartitionAction,
  fastCloneDriveFiles,
  formatIpcError,
  inspectBackupZip,
  isPartitionUtilityRealEnabled,
  isTauriRuntime,
  issueDestructiveApproval,
  pickBackupSaveZip,
  pickRestoreImageOrZip,
  planPartitionAction,
  previewBackupRestoreConflicts,
  recoverRestoreTx,
  restoreDriveBackup,
  scanIncompleteRestoreTxs,
  scanMultibootDrive,
} from "../../lib/ipc";
import { playWarningSound } from "../../lib/sound";
import { useAppStore } from "../../stores/appStore";
import type {
  BackupArchiveSummary,
  BackupProgressEvent,
  DiskInfo,
  IncompleteRestoreTx,
  PartitionFs,
} from "../../types";

interface MountedDriveOption {
  root: string;
  letter: string;
  label: string;
  diskNumber: number;
  deviceId: string;
  model: string;
  serial: string | null;
  filesystem: string;
  sizeBytes: number;
  usedBytes: number;
  disk: DiskInfo;
}

function normalizeRoot(raw: string): string {
  const m = raw.trim().match(/^([a-zA-Z]):/);
  if (!m) return raw.trim();
  return `${m[1]!.toUpperCase()}:\\`;
}

function formatGb(bytes: number): string {
  return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
}

export function BackupRestoreView() {
  const disks = useAppStore((s) => s.disks);
  const jobHistory = useAppStore((s) => s.history);
  const refreshDisks = useAppStore((s) => s.refreshDisks);
  const refreshAuditData = useAppStore((s) => s.refreshAuditData);
  const setActiveSection = useAppStore((s) => s.setActiveSection);
  const backupSubTab = useAppStore((s) => s.backupSubTab);
  const setBackupSubTab = useAppStore((s) => s.setBackupSubTab);

  const saveCardRef = useRef<HTMLDivElement>(null);
  const restoreCardRef = useRef<HTMLDivElement>(null);
  const cloneCardRef = useRef<HTMLDivElement>(null);

  const mountedDrives = useMemo<MountedDriveOption[]>(() => {
    const out: MountedDriveOption[] = [];
    for (const d of disks) {
      if (!isSelectableTarget(d)) continue;
      for (const p of d.partitions) {
        if (!p.driveLetter) continue;
        const root = normalizeRoot(p.driveLetter);
        if (/^[ABC]:\\$/.test(root)) continue;
        out.push({
          root,
          letter: root.slice(0, 2),
          label: p.label || "Data Volume",
          diskNumber: d.fingerprint.diskNumber,
          deviceId: d.fingerprint.deviceId,
          model: d.fingerprint.model,
          serial: d.fingerprint.serial,
          filesystem: p.filesystem,
          sizeBytes: p.sizeBytes > 0 ? p.sizeBytes : d.fingerprint.capacityBytes,
          usedBytes: p.usedBytes,
          disk: d,
        });
      }
    }
    return out;
  }, [disks]);

  const [selectedRoot, setSelectedRoot] = useState("");
  const [driveIsXivig, setDriveIsXivig] = useState<boolean>(false);
  const [dryRun, setDryRun] = useState(false);

  // Card 1: Save a copy
  const [fastBackup, setFastBackup] = useState(true);
  const [verifyBackup, setVerifyBackup] = useState(true);

  // Card 2: Write / Restore
  const [verifyWrite, setVerifyWrite] = useState(true);
  const [newDiskId, setNewDiskId] = useState(false);
  const [lastArchive, setLastArchive] = useState<BackupArchiveSummary | null>(null);

  // Card 3: Copy drive to another drive
  const [fastClone, setFastClone] = useState(true);
  const [verifyClone, setVerifyClone] = useState(true);

  // Startup incomplete restore transaction recovery
  const [incompleteTxs, setIncompleteTxs] = useState<IncompleteRestoreTx[]>([]);
  const [recoveryScanState, setRecoveryScanState] = useState<
    "idle" | "scanning" | "clean" | "pending" | "error"
  >("idle");
  const [recoveryScanError, setRecoveryScanError] = useState<string | null>(null);
  const [recoveringTx, setRecoveringTx] = useState<string | null>(null);

  const refreshIncompleteTxs = async () => {
    if (!isTauriRuntime()) return;
    setRecoveryScanState("scanning");
    setRecoveryScanError(null);
    try {
      const list = await scanIncompleteRestoreTxs();
      setIncompleteTxs(list);
      setRecoveryScanState(list.length > 0 ? "pending" : "clean");
    } catch (err) {
      const msg = formatIpcError(err);
      setIncompleteTxs([]);
      setRecoveryScanError(msg);
      setRecoveryScanState("error");
      pushLog(`[RECOVERY-SCAN-FAILED] ${msg}`);
    }
  };

  useEffect(() => {
    void refreshIncompleteTxs();
  }, [disks.length]);

  const handleRecoverTx = async (tx: IncompleteRestoreTx) => {
    playWarningSound();
    const res = await Swal.fire({
      icon: tx.journalValid ? "warning" : "error",
      title: tx.journalValid
        ? "Recover Incomplete Restore?"
        : "Invalid WAL Journal Detected",
      text: tx.journalValid
        ? `Reconcile ${tx.txDirName} on ${tx.targetRoot} (${tx.statusSummary})?`
        : `${tx.statusSummary} Recovery will fail closed without deleting preserved backups.`,
      showCancelButton: true,
      confirmButtonText: tx.journalValid ? "Recover Original Files" : "Attempt Safe Check",
      cancelButtonText: "Cancel",
      reverseButtons: true,
    });
    if (!res.isConfirmed) return;
    if (!tx.metaSha256 || !tx.journalSha256) {
      await showErrorAlert(
        "Missing Transaction Digests",
        "This transaction is missing mandatory tx-meta.json or journal.jsonl SHA-256 digests from the scan (legacy or unreadable transaction). Manual inspection is required."
      );
      return;
    }
    setRecoveringTx(`${tx.targetRoot}:${tx.txDirName}`);
    try {
      const msg = await recoverRestoreTx(
        tx.targetRoot,
        tx.txDirName,
        tx.metaSha256,
        tx.journalSha256
      );
      pushLog(`[RECOVERED] ${msg}`);
      await showDeploySuccessAlert("Restore Transaction Recovered", msg);
      await refreshIncompleteTxs();
      void refreshDisks();
      void refreshAuditData();
    } catch (err) {
      const msg = formatIpcError(err);
      pushLog(`[RECOVERY-REQUIRED] ${msg}`);
      await showErrorAlert("Recovery Required", msg);
      await refreshIncompleteTxs();
    } finally {
      setRecoveringTx(null);
    }
  };

  // Activity footer state
  const [busy, setBusy] = useState(false);
  const setIsDeploying = useAppStore((s) => s.setIsDeploying);

  useEffect(() => {
    setIsDeploying(busy);
    return () => {
      setIsDeploying(false);
    };
  }, [busy, setIsDeploying]);
  const [activityState, setActivityState] = useState<"IDLE" | "RUNNING" | "DONE" | "ERROR">("IDLE");
  const [activityText, setActivityText] = useState("Idle");
  const [activityPercent, setActivityPercent] = useState(0);
  const [activitySpeed, setActivitySpeed] = useState<number | null>(null);
  const [activityEta, setActivityEta] = useState<number | null>(null);
  const [activityLog, setActivityLog] = useState<string[]>([]);

  const pushLog = (line: string) => {
    const ts = new Date().toISOString().replace(/\.\d+Z$/, "Z");
    setActivityLog((prev) => [`${ts}  ${line}`, ...prev].slice(0, 40));
  };

  useEffect(() => {
    if (!selectedRoot && mountedDrives.length > 0) {
      setSelectedRoot(mountedDrives[0]!.root);
    } else if (
      selectedRoot &&
      mountedDrives.length > 0 &&
      !mountedDrives.some((d) => d.root === selectedRoot)
    ) {
      setSelectedRoot(mountedDrives[0]!.root);
    }
  }, [mountedDrives, selectedRoot]);

  const selectedDrive = useMemo(
    () => mountedDrives.find((d) => d.root === selectedRoot) ?? null,
    [mountedDrives, selectedRoot]
  );

  // Detect XIVIG layout on selected drive (for accurate TARGET DRIVE badge)
  useEffect(() => {
    if (!selectedRoot || !isTauriRuntime()) {
      setDriveIsXivig(false);
      return;
    }
    let active = true;
    void scanMultibootDrive(selectedRoot)
      .then((s) => {
        if (active) setDriveIsXivig(s.hasXivigDir);
      })
      .catch(() => {
        if (active) setDriveIsXivig(false);
      });
    return () => {
      active = false;
    };
  }, [selectedRoot]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let unlisten: (() => void) | undefined;
    void listen<BackupProgressEvent>("backup-progress", (ev) => {
      const p = ev.payload;
      setActivityPercent(Math.max(0, Math.min(100, p.percent)));
      setActivityText(p.message);
      if (typeof p.speedMbps === "number" && p.speedMbps > 0) {
        setActivitySpeed(p.speedMbps);
      } else if (p.done || p.error) {
        setActivitySpeed(null);
      }
      setActivityEta(typeof p.etaSeconds === "number" ? p.etaSeconds : null);
      if (p.error) {
        setActivityState("ERROR");
        pushLog(`[ERROR] ${p.message}`);
      } else if (p.done) {
        setActivityState("DONE");
        pushLog(`[DONE] ${p.message}`);
      } else {
        setActivityState("RUNNING");
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  const ensureDriveReady = (): MountedDriveOption | null => {
    if (!isTauriRuntime()) {
      void showErrorAlert(
        "Desktop App Required",
        "Launch the Xivig OS Studio desktop executable to access physical drives."
      );
      return null;
    }
    if (!selectedDrive) {
      void showErrorAlert(
        "No Target Drive Selected",
        "Plug in a non-system USB/SSD/HDD with a mounted drive letter and select it at the top."
      );
      return null;
    }
    return selectedDrive;
  };

  // ==================== 1. Save a copy (.zip / .img) ====================
  const handleSaveCopy = async () => {
    const drive = ensureDriveReady();
    if (!drive) return;

    if (!fastBackup) {
      await Swal.fire({
        icon: "info",
        iconColor: "#3b82f6",
        title: "Full Raw .img Backup",
        html: `
          <div class="xv-swal-subtitle">
            Raw sector-by-sector <code>.img</code> imaging requires privileged raw disk access via the signed worker,
            which is not yet enabled in this build.
            <br/><br/>
            Keep <strong>Fast backup (.zip)</strong> checked to save a portable <code>xivig-file-backup-v1</code> archive
            (skips empty <strong>${formatGb(drive.sizeBytes)}</strong> space with SHA-256 verification), or use
            <strong>Clone &amp; Migrate</strong> for full OS disk cloning.
          </div>
        `,
        confirmButtonText: "Got it",
        buttonsStyling: false,
        customClass: {
          popup: "xv-swal-popup",
          title: "xv-swal-title",
          htmlContainer: "xv-swal-body",
          confirmButton: "xv-swal-confirm xv-swal-confirm--success",
        },
      });
      return;
    }

    try {
      const defaultName = `${(drive.label || "usb").replace(/\W+/g, "-")}-backup.zip`;
      const destZip = await pickBackupSaveZip(defaultName);
      if (!destZip) return;

      setBusy(true);
      setActivityState("RUNNING");
      setActivityPercent(2);
      setActivityText(`Starting ${dryRun ? "dry-run " : ""}backup of ${drive.letter}…`);
      pushLog(`[QUEUED] backup ${dryRun ? "(Dry Run)" : "(Safe Read-Only)"} ${drive.letter} → ${destZip}`);

      const report = await createDriveBackup({
        srcDriveRoot: drive.root,
        destZip,
        label: drive.label,
        fsName: drive.filesystem,
        verify: verifyBackup,
        dryRun,
      });

      setActivityState("DONE");
      setActivityPercent(100);
      setActivityText(report.summary);
      void refreshAuditData();
      await showDeploySuccessAlert(
        dryRun ? "Backup Dry-Run Complete" : "Backup Saved",
        report.summary
      );
    } catch (err) {
      const msg = formatIpcError(err);
      setActivityState("ERROR");
      setActivityText(msg);
      pushLog(`[FAILED] backup ${drive.letter}: ${msg}`);
      await showErrorAlert("Backup Failed", msg);
    } finally {
      setBusy(false);
    }
  };

  // ==================== 2. Write image or restore backup ====================
  const handleChooseImageRestore = async () => {
    const drive = ensureDriveReady();
    if (!drive) return;

    try {
      const filePath = await pickRestoreImageOrZip();
      if (!filePath) return;

      const lower = filePath.toLowerCase();
      if (lower.endsWith(".iso")) {
        const res = await Swal.fire({
          icon: "question",
          iconColor: "#3b82f6",
          title: "ISO Image Selected",
          html: `
            <div class="xv-swal-subtitle">
              To keep your drive contents and add <code>${filePath.split(/[/\\]/).pop()}</code> alongside other ISOs,
              use <strong>Multiboot USB</strong>. For clean UEFI/GPT OS installation, use <strong>Deploy OS</strong>.
            </div>
          `,
          showCancelButton: true,
          showDenyButton: true,
          confirmButtonText: "Go to Multiboot USB",
          denyButtonText: "Go to Deploy OS",
          cancelButtonText: "Cancel",
          buttonsStyling: false,
          customClass: {
            popup: "xv-swal-popup",
            title: "xv-swal-title",
            htmlContainer: "xv-swal-body",
            confirmButton: "xv-swal-confirm xv-swal-confirm--success",
            denyButton: "xv-swal-cancel me-2",
            cancelButton: "xv-swal-cancel",
            actions: "xv-swal-actions",
          },
        });
        if (res.isConfirmed) setActiveSection("multiboot");
        else if (res.isDenied) setActiveSection("deploy");
        return;
      }

      if (lower.endsWith(".img")) {
        await Swal.fire({
          icon: "info",
          iconColor: "#3b82f6",
          title: "Raw .img Sector Restore",
          html: `
            <div class="xv-swal-subtitle">
              Raw sector-by-sector <code>.img</code> flashing${newDiskId ? " (with new disk ID)" : ""} is not yet
              exposed through the signed privileged worker in this build.
              Use a <code>xivig-file-backup-v1</code> <strong>.zip</strong> backup above to restore files cleanly with SHA-256 verification.
            </div>
          `,
          confirmButtonText: "Got it",
          buttonsStyling: false,
          customClass: {
            popup: "xv-swal-popup",
            title: "xv-swal-title",
            htmlContainer: "xv-swal-body",
            confirmButton: "xv-swal-confirm xv-swal-confirm--success",
          },
        });
        return;
      }

      // .zip backup restore
      setActivityState("RUNNING");
      setActivityPercent(5);
      setActivityText("Inspecting backup archive entries…");
      const summary = await inspectBackupZip(filePath);
      setLastArchive(summary);

      if (!dryRun) {
        setActivityText("Checking destination for existing file conflicts…");
        const conflicts = await previewBackupRestoreConflicts(filePath, drive.root);
        const escapeHtml = (s: string) =>
          s
            .replace(/&/g, "&amp;")
            .replace(/</g, "&lt;")
            .replace(/>/g, "&gt;")
            .replace(/"/g, "&quot;");
        const conflictHtml =
          conflicts.conflictingCount > 0
            ? `<div class="mt-2 p-2 rounded text-start small" style="background:rgba(239,68,68,0.12);border:1px solid rgba(239,68,68,0.35);max-height:140px;overflow:auto;">
                 <div class="fw-semibold text-danger mb-1">
                   ${conflicts.conflictingCount} existing file(s) will be overwritten:
                 </div>
                 <ul class="mb-0 ps-3" style="font-family:monospace;font-size:0.75rem;">
                   ${conflicts.conflictingPaths.map((p) => `<li>${escapeHtml(p)}</li>`).join("")}
                   ${conflicts.truncated ? `<li>…and ${conflicts.conflictingCount - conflicts.conflictingPaths.length} more</li>` : ""}
                 </ul>
               </div>`
            : `<div class="mt-2 small text-success">No existing file conflicts detected on destination.</div>`;
        playWarningSound();
        const confirm = await Swal.fire({
          icon: "warning",
          iconColor: "#ef4444",
          title: `Restore Backup to ${drive.letter} (Disk ${drive.diskNumber})?`,
          html: `
            <div class="xv-swal-subtitle">
              Restores <strong>${summary.fileCount}</strong> file(s) (${formatBytesGiB(summary.totalBytes)})
              from <code>${escapeHtml(summary.format)}</code> onto <code>${escapeHtml(drive.root)}</code>.
              ${conflictHtml}
            </div>
          `,
          showCancelButton: true,
          reverseButtons: true,
          focusCancel: true,
          confirmButtonText: "Restore Backup",
          cancelButtonText: "Cancel",
          buttonsStyling: false,
          customClass: {
            popup: "xv-swal-popup",
            title: "xv-swal-title",
            htmlContainer: "xv-swal-body",
            confirmButton: "xv-swal-confirm xv-swal-confirm--danger",
            cancelButton: "xv-swal-cancel",
            actions: "xv-swal-actions",
          },
        });
        if (!confirm.isConfirmed) {
          setActivityState("IDLE");
          setActivityPercent(0);
          setActivityText("Restore cancelled.");
          return;
        }
      }

      setBusy(true);
      pushLog(`[QUEUED] restore ${dryRun ? "(Dry Run)" : "(Overwrite)"} ${filePath} → ${drive.letter}`);
      const report = await restoreDriveBackup({
        zipPath: filePath,
        dstDriveRoot: drive.root,
        verify: verifyWrite,
        dryRun,
      });

      setActivityState(report.mismatchedFiles.length === 0 ? "DONE" : "ERROR");
      setActivityPercent(100);
      setActivityText(report.summary);
      void refreshAuditData();
      if (report.mismatchedFiles.length === 0) {
        await showDeploySuccessAlert(
          dryRun ? "Restore Dry-Run Validated" : "Backup Restored",
          report.summary
        );
      } else {
        await showErrorAlert("Restore Checksum Mismatches", report.summary);
      }
    } catch (err) {
      const msg = formatIpcError(err);
      setActivityState("ERROR");
      setActivityText(msg);
      pushLog(`[FAILED] restore ${drive.letter}: ${msg}`);
      await showErrorAlert("Restore Failed", msg);
    } finally {
      setBusy(false);
    }
  };

  // ==================== 3. Copy this drive to another drive ====================
  const handleCloneDrive = async () => {
    const src = ensureDriveReady();
    if (!src) return;

    const others = mountedDrives.filter((d) => d.root !== src.root);
    if (!fastClone || others.length === 0) {
      if (!fastClone) {
        setActiveSection("clone");
        return;
      }
      const res = await Swal.fire({
        icon: "info",
        iconColor: "#3b82f6",
        title: "No Second Mounted Drive",
        text: "Connect a second non-system USB/SSD/HDD with a drive letter for fast file cloning, or open Clone & Migrate for full disk migration.",
        showCancelButton: true,
        confirmButtonText: "Open Clone & Migrate",
        cancelButtonText: "Close",
        buttonsStyling: false,
        customClass: {
          popup: "xv-swal-popup",
          title: "xv-swal-title",
          htmlContainer: "xv-swal-body",
          confirmButton: "xv-swal-confirm xv-swal-confirm--success",
          cancelButton: "xv-swal-cancel",
          actions: "xv-swal-actions",
        },
      });
      if (res.isConfirmed) setActiveSection("clone");
      return;
    }

    const inputOptions: Record<string, string> = {};
    for (const o of others) {
      inputOptions[o.root] = `${o.letter} (Disk ${o.diskNumber}) ${o.label} (${o.filesystem}, ${formatGb(o.sizeBytes)})`;
    }

    playWarningSound();
    const pick = await Swal.fire({
      icon: "warning",
      iconColor: "#ef4444",
      title: `Clone ${src.letter} to Another Drive`,
      input: "select",
      inputOptions,
      inputLabel: "Choose destination drive (matching files will be overwritten):",
      showCancelButton: true,
      reverseButtons: true,
      focusCancel: true,
      confirmButtonText: dryRun ? "Validate Clone" : "Start Fast Clone",
      cancelButtonText: "Cancel",
      buttonsStyling: false,
      customClass: {
        popup: "xv-swal-popup",
        title: "xv-swal-title",
        htmlContainer: "xv-swal-body",
        confirmButton: "xv-swal-confirm xv-swal-confirm--danger",
        cancelButton: "xv-swal-cancel",
        actions: "xv-swal-actions",
      },
    });
    if (!pick.isConfirmed || !pick.value) return;
    const dstRoot = String(pick.value);

    setBusy(true);
    setActivityState("RUNNING");
    setActivityPercent(2);
    setActivityText(`Cloning ${src.letter} → ${dstRoot}…`);
    pushLog(`[QUEUED] fast_clone ${dryRun ? "(Dry Run)" : "(Real)"} ${src.letter} → ${dstRoot}`);

    try {
      const rep = await fastCloneDriveFiles({
        srcDriveRoot: src.root,
        dstDriveRoot: dstRoot,
        verify: verifyClone,
        dryRun,
      });
      setActivityState(rep.mismatchedFiles.length === 0 ? "DONE" : "ERROR");
      setActivityPercent(100);
      setActivityText(rep.summary);
      void refreshAuditData();
      if (rep.mismatchedFiles.length === 0) {
        await showDeploySuccessAlert(
          dryRun ? "Fast Clone Dry-Run Validated" : "Drive Cloned",
          rep.summary
        );
      } else {
        await showErrorAlert("Clone Checksum Mismatches", rep.summary);
      }
    } catch (err) {
      const msg = formatIpcError(err);
      setActivityState("ERROR");
      setActivityText(msg);
      pushLog(`[FAILED] fast_clone ${src.letter} → ${dstRoot}: ${msg}`);
      await showErrorAlert("Clone Failed", msg);
    } finally {
      setBusy(false);
    }
  };

  // ==================== 4. Wipe & Format (via signed worker!) ====================
  const handleWipeAndFormat = async () => {
    const drive = ensureDriveReady();
    if (!drive) return;

    const realEnabled = await isPartitionUtilityRealEnabled().catch(() => false);
    const maxFat32 = drive.sizeBytes <= 32 * 1024 ** 3;

    playWarningSound();
    const choice = await Swal.fire({
      icon: "warning",
      iconColor: "#dc2626",
      title: `Wipe & Format Disk ${drive.diskNumber} (${drive.letter})?`,
      html: `
        <div class="xv-swal-subtitle mb-2">
          Erases <strong>ALL partitions and data</strong> on <strong>${drive.model}</strong>
          (${formatGb(drive.sizeBytes)}, serial <code>${formatDiskSerial(drive.serial)}</code>) and creates one clean volume.
          ${dryRun ? "<br/><strong style='color:#2563eb'>Dry Run Preview is ON — zero bytes will be written.</strong>" : ""}
        </div>
        <div class="text-start small d-flex flex-column gap-2 mt-2">
          <div>
            <label class="form-label mb-1 fw-semibold">Filesystem</label>
            <select id="xv-wipe-fs" class="form-select form-select-sm">
              <option value="exfat" selected>exFAT (recommended for USB &gt; 4 GB ISOs)</option>
              <option value="ntfs">NTFS</option>
              ${maxFat32 ? '<option value="fat32">FAT32</option>' : ""}
            </select>
          </div>
          <div>
            <label class="form-label mb-1 fw-semibold">Volume Label</label>
            <input id="xv-wipe-label" type="text" class="form-control form-control-sm" value="XIVIG_USB" maxlength="11" />
          </div>
        </div>
      `,
      showCancelButton: true,
      reverseButtons: true,
      focusCancel: true,
      confirmButtonText: dryRun ? "Validate Wipe Plan" : "Wipe & Format (UAC)",
      cancelButtonText: "Cancel",
      buttonsStyling: false,
      preConfirm: () => {
        const fsEl = document.getElementById("xv-wipe-fs") as HTMLSelectElement | null;
        const lblEl = document.getElementById("xv-wipe-label") as HTMLInputElement | null;
        return {
          fs: (fsEl?.value ?? "exfat") as PartitionFs,
          label: (lblEl?.value ?? "XIVIG_USB").trim() || "XIVIG_USB",
        };
      },
      customClass: {
        popup: "xv-swal-popup",
        title: "xv-swal-title",
        htmlContainer: "xv-swal-body",
        confirmButton: "xv-swal-confirm xv-swal-confirm--danger",
        cancelButton: "xv-swal-cancel",
        actions: "xv-swal-actions",
      },
    });
    if (!choice.isConfirmed || !choice.value) return;
    const { fs, label } = choice.value as { fs: PartitionFs; label: string };

    if (!dryRun && !realEnabled) {
      await showErrorAlert(
        "Real Partition Utility Disabled",
        "This build was compiled without `partition-utility-real`. Enable Dry Run Preview to validate the wipe plan safely."
      );
      return;
    }

    setBusy(true);
    setActivityState("RUNNING");
    setActivityPercent(15);
    setActivityText(`${dryRun ? "Validating" : "Executing"} wipe on Disk ${drive.diskNumber}…`);
    pushLog(`[QUEUED] wipe_and_format ${dryRun ? "(Dry Run)" : "(Irreversible)"} Disk ${drive.diskNumber} (${drive.letter})`);

    try {
      const cleanAction = { type: "clean-disk" as const };
      const cleanPlan = await planPartitionAction({
        deviceId: drive.deviceId,
        action: cleanAction,
      });

      if (dryRun) {
        const msg = `Dry-run OK: ${cleanPlan.summary} (then create primary ${fs.toUpperCase()} "${label}"). Zero bytes written.`;
        setActivityState("DONE");
        setActivityPercent(100);
        setActivityText(msg);
        pushLog(`[VALIDATED] ${msg}`);
        await showDeploySuccessAlert("Wipe & Format Dry-Run Passed", msg);
        return;
      }

      // Step 1: Clean disk via signed privileged worker
      const cleanApproval = await issueDestructiveApproval({
        planRequest: {
          kind: "partition-op",
          device_id: drive.deviceId,
          action: cleanAction,
        },
        typedConfirmation: cleanPlan.confirmationPhrase,
        externalCaveatAck: true,
      });
      await executePartitionAction({
        deviceId: drive.deviceId,
        action: cleanAction,
        dryRun: false,
        typedConfirmation: cleanPlan.confirmationPhrase,
        approvalId: cleanApproval.approvalId,
      });

      setActivityPercent(60);
      setActivityText(`Creating formatted ${fs.toUpperCase()} partition on Disk ${drive.diskNumber}…`);

      // Step 2: Create single primary formatted partition
      const createAction = {
        type: "create-partition" as const,
        kind: "primary" as const,
        size_mb: null,
        filesystem: fs,
        label: fs === "ntfs" ? label.slice(0, 32) : label.slice(0, 11),
        drive_letter: drive.letter.slice(0, 1).toUpperCase(),
      };
      const createPlan = await planPartitionAction({
        deviceId: drive.deviceId,
        action: createAction,
      });
      const createApproval = await issueDestructiveApproval({
        planRequest: {
          kind: "partition-op",
          device_id: drive.deviceId,
          action: createAction,
        },
        typedConfirmation: createPlan.confirmationPhrase,
        externalCaveatAck: true,
      });
      await executePartitionAction({
        deviceId: drive.deviceId,
        action: createAction,
        dryRun: false,
        typedConfirmation: createPlan.confirmationPhrase,
        approvalId: createApproval.approvalId,
      });

      void refreshDisks();
      void refreshAuditData();
      const doneMsg = `Wiped Disk ${drive.diskNumber} and created ${fs.toUpperCase()} volume "${label}" (${drive.letter}).`;
      setActivityState("DONE");
      setActivityPercent(100);
      setActivityText(doneMsg);
      pushLog(`[DONE] ${doneMsg}`);
      await showDeploySuccessAlert("Drive Wiped & Formatted", doneMsg);
    } catch (err) {
      const msg = formatIpcError(err);
      setActivityState("ERROR");
      setActivityText(msg);
      pushLog(`[FAILED] wipe Disk ${drive.diskNumber}: ${msg}`);
      await showErrorAlert("Wipe & Format Failed", msg);
    } finally {
      setBusy(false);
    }
  };

  const recentAuditLines = useMemo(() => {
    const rows = jobHistory.slice(-5).reverse();
    if (rows.length === 0) return [];
    return rows.map((r) => {
      const tag = r.dryRun ? "Dry-Run" : r.status === "completed" ? "Recorded" : "Irreversible";
      return `• ${r.timestampUtc}  [${r.status.toUpperCase()}]  ${r.editionName} (${tag})  ${r.targetDeviceId}`;
    });
  }, [jobHistory]);

  return (
    <div className="d-flex flex-column gap-2 pb-1">
      {/* Page Title */}
      <div className="d-flex align-items-center justify-content-between">
        <h2 className="h5 mb-0 fw-bold xv-text-primary">Drive Tools</h2>
      </div>

      {/* TARGET DRIVE banner (blue left accent bar) */}
      <div className="xv-dt-target">
        <div className="d-flex flex-wrap align-items-center justify-content-between gap-3">
          <div className="min-w-0">
            <div className="xv-dt-target-kicker mb-1">TARGET DRIVE</div>
            {selectedDrive ? (
              <>
                <div className="h6 mb-0 fw-bold xv-text-primary">
                  {selectedDrive.letter} (Disk {selectedDrive.diskNumber}) &nbsp;{selectedDrive.label}{" "}
                  <span className="fw-semibold xv-text-secondary">
                    ({selectedDrive.filesystem}, {formatGb(selectedDrive.sizeBytes)})
                  </span>
                </div>
                <div className="small xv-text-secondary mt-1">
                  {formatGb(selectedDrive.sizeBytes)} ·{" "}
                  {driveIsXivig ? "XIVIG multiboot drive" : selectedDrive.model} ·{" "}
                  {formatDiskSerial(selectedDrive.serial, "no serial reported")}
                </div>
              </>
            ) : (
              <>
                <div className="h6 mb-0 fw-bold text-warning">No drive selected</div>
                <div className="small xv-text-secondary mt-1">
                  Connect a non-system USB, SSD, or HDD with a mounted drive letter.
                </div>
              </>
            )}
          </div>

          <div style={{ minWidth: 250 }}>
            <select
              className="form-select form-select-sm xv-select"
              value={selectedRoot}
              onChange={(e) => setSelectedRoot(e.target.value)}
              disabled={busy || mountedDrives.length === 0}
              aria-label="Select target drive"
            >
              {mountedDrives.length === 0 && (
                <option value="">No mounted non-system drives</option>
              )}
              {mountedDrives.map((d) => (
                <option key={d.root} value={d.root}>
                  {d.letter} (Disk {d.diskNumber}) {d.label} · {formatGb(d.sizeBytes)}
                </option>
              ))}
            </select>
          </div>
        </div>
      </div>

      {/* Incomplete Restore WAL Recovery Scan Error (never silently hide scan failures) */}
      {recoveryScanState === "error" && (
        <div
          className="xv-card p-2 px-3 d-flex flex-wrap align-items-center justify-content-between gap-2"
          style={{
            borderColor: "rgba(239, 68, 68, 0.5)",
            background: "rgba(239, 68, 68, 0.08)",
          }}
        >
          <div className="min-w-0">
            <div className="small fw-bold text-danger">
              RECOVERY SCAN FAILED — Cannot confirm drives are free of interrupted restores
            </div>
            <div className="small xv-text-secondary">
              {recoveryScanError ?? "Unknown scan error."}
            </div>
          </div>
          <button
            type="button"
            className="btn btn-sm btn-outline-danger text-nowrap"
            onClick={() => void refreshIncompleteTxs()}
            disabled={Boolean(recoveringTx)}
          >
            Retry Scan
          </button>
        </div>
      )}

      {/* Incomplete Restore WAL Recovery Alert (discovered automatically on mount) */}
      {incompleteTxs.length > 0 && (
        <div
          className="xv-card p-3"
          style={{
            borderColor: "rgba(245, 158, 11, 0.55)",
            background: "rgba(245, 158, 11, 0.08)",
          }}
        >
          <div className="d-flex align-items-center justify-content-between gap-2 mb-2">
            <div>
              <div className="small fw-bold text-warning">
                RECOVERY REQUIRED — {incompleteTxs.length} Incomplete Restore Transaction
                {incompleteTxs.length === 1 ? "" : "s"} Found
              </div>
              <div className="small xv-text-secondary">
                A previous restore was interrupted before cleanup. Reconcile the write-ahead
                journal to restore preserved original files safely.
              </div>
            </div>
            <button
              type="button"
              className="btn btn-sm btn-outline-secondary text-nowrap"
              onClick={() => void refreshIncompleteTxs()}
              disabled={Boolean(recoveringTx)}
            >
              Rescan
            </button>
          </div>
          <div className="d-flex flex-column gap-2">
            {incompleteTxs.map((tx) => {
              const key = `${tx.targetRoot}:${tx.txDirName}`;
              const isRunning = recoveringTx === key;
              return (
                <div
                  key={key}
                  className="d-flex flex-wrap align-items-center justify-content-between gap-2 p-2 rounded border"
                  style={{ borderColor: "rgba(245, 158, 11, 0.3)" }}
                >
                  <div className="min-w-0">
                    <div className="small fw-semibold xv-text-primary">
                      {tx.targetRoot}
                      {tx.diskNumber !== null ? ` (Disk ${tx.diskNumber})` : ""} ·{" "}
                      <code>{tx.txDirName}</code>
                    </div>
                    <div className="small xv-text-secondary">{tx.statusSummary}</div>
                  </div>
                  <button
                    type="button"
                    className="btn btn-sm btn-warning text-nowrap"
                    onClick={() => void handleRecoverTx(tx)}
                    disabled={Boolean(recoveringTx)}
                  >
                    {isRunning
                      ? "Recovering…"
                      : tx.txCompleted
                        ? "Clean Up Transaction"
                        : "Recover Original Files"}
                  </button>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* Synced Submenu Stepper (mirrors Sidebar collapsible submenu) */}
      <div className="d-flex flex-wrap align-items-center justify-content-between gap-2">
        <div className="xv-segmented" role="tablist" aria-label="Backup and Restore sections">
          {(
            [
              {
                id: "overview" as const,
                label: "Quick Operations",
                done: Boolean(selectedRoot && driveIsXivig),
                count: null as number | null,
              },
              {
                id: "backup" as const,
                label: "Backup Drive (.zip)",
                done: Boolean(lastArchive),
                count: null as number | null,
              },
              {
                id: "restore" as const,
                label: "Restore / Write",
                done: false,
                count: incompleteTxs.length > 0 ? incompleteTxs.length : null,
              },
              {
                id: "tools" as const,
                label: "Clone, Format & Audit",
                done: false,
                count: null as number | null,
              },
            ]
          ).map((step, idx, arr) => {
            const active = backupSubTab === step.id;
            return (
              <div key={step.id} className="d-inline-flex align-items-center">
                <button
                  type="button"
                  role="tab"
                  aria-selected={active}
                  className={`xv-segmented-btn ${active ? "xv-segmented-btn--active-safe" : ""}`}
                  onClick={() => setBackupSubTab(step.id)}
                >
                  <span
                    className={`xv-seg-step ${step.done ? "xv-seg-step--done" : ""}`}
                    aria-hidden="true"
                  >
                    {step.done ? (
                      <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
                        <path d="M2.2 6.3 4.8 8.9 9.8 3.3" />
                      </svg>
                    ) : (
                      idx + 1
                    )}
                  </span>
                  <span>{step.label}</span>
                  {step.count !== null && (
                    <span className="xv-seg-count">{step.count}</span>
                  )}
                </button>
                {idx < arr.length - 1 && (
                  <span
                    className={`xv-seg-arrow ${step.done ? "xv-seg-arrow--done" : ""}`}
                    aria-hidden="true"
                  >
                    <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                      <path d="M4.5 2.5 8 6l-3.5 3.5" />
                    </svg>
                  </span>
                )}
              </div>
            );
          })}
        </div>
      </div>

      {/* Quick Operations (2x2 grid) + Dry Run Preview */}
      {backupSubTab === "overview" && (
      <div className="xv-card p-2 px-3">
        <div className="d-flex flex-wrap align-items-center justify-content-between gap-2 mb-2">
          <h3 className="h6 mb-0 fw-bold xv-text-primary">Quick Operations</h3>
          <label className="form-check d-flex align-items-center gap-2 mb-0 small fw-bold" style={{ color: "var(--xv-accent-bright)", cursor: "pointer" }}>
            <input
              type="checkbox"
              className="form-check-input mt-0"
              checked={dryRun}
              onChange={(e) => setDryRun(e.target.checked)}
              disabled={busy}
            />
            <span>Dry Run Preview (validate plan only, zero disk writes)</span>
          </label>
        </div>

        <div className="row g-2">
          <div className="col-12 col-md-6">
            <div className="xv-dt-tile">
              <div>
                <div className="d-flex align-items-center justify-content-between gap-2 mb-1">
                  <span className="fw-bold small xv-text-primary">Backup drive</span>
                  <span className="xv-dt-pill xv-dt-pill--safe">SAFE</span>
                </div>
                <div className="small xv-text-secondary">
                  Save fast .zip or raw .img copy with SHA-256 verify
                </div>
              </div>
              <div>
                <button
                  type="button"
                  className="xv-dt-btn-primary"
                  onClick={() => setBackupSubTab("backup")}
                  disabled={busy}
                >
                  <span>↓</span> Backup
                </button>
              </div>
            </div>
          </div>

          <div className="col-12 col-md-6">
            <div className="xv-dt-tile">
              <div>
                <div className="d-flex align-items-center justify-content-between gap-2 mb-1">
                  <span className="fw-bold small xv-text-primary">Restore / Write</span>
                  <span className="xv-dt-pill xv-dt-pill--danger">ERASES DISK</span>
                </div>
                <div className="small xv-text-secondary">
                  Restore saved backup or flash .iso/.img to USB
                </div>
              </div>
              <div>
                <button
                  type="button"
                  className="xv-dt-btn-danger"
                  onClick={() => setBackupSubTab("restore")}
                  disabled={busy}
                >
                  <span>↑</span> Restore...
                </button>
              </div>
            </div>
          </div>

          <div className="col-12 col-md-6">
            <div className="xv-dt-tile">
              <div>
                <div className="d-flex align-items-center justify-content-between gap-2 mb-1">
                  <span className="fw-bold small xv-text-primary">Clone drive</span>
                  <span className="xv-dt-pill xv-dt-pill--danger">ERASES OTHER</span>
                </div>
                <div className="small xv-text-secondary">
                  Duplicate selected drive directly onto second disk
                </div>
              </div>
              <div>
                <button
                  type="button"
                  className="xv-dt-btn-danger"
                  onClick={() => setBackupSubTab("tools")}
                  disabled={busy}
                >
                  <span>⧉</span> Clone...
                </button>
              </div>
            </div>
          </div>

          <div className="col-12 col-md-6">
            <div className="xv-dt-tile">
              <div>
                <div className="d-flex align-items-center justify-content-between gap-2 mb-1">
                  <span className="fw-bold small xv-text-primary">Diagnostics &amp; Recovery</span>
                  <span className="xv-dt-pill xv-dt-pill--info">REPORTS</span>
                </div>
                <div className="small xv-text-secondary">
                  Search logs, error recovery hints &amp; audit history
                </div>
              </div>
              <div>
                <button
                  type="button"
                  className="xv-dt-btn-outline"
                  onClick={() => setActiveSection("recovery")}
                >
                  <span>∿</span> Diagnostics...
                </button>
              </div>
            </div>
          </div>
        </div>
      </div>
      )}

      {/* Card 1: Save a copy of this drive */}
      {backupSubTab === "backup" && (
      <div ref={saveCardRef} className="xv-card p-2 px-3">
        <div className="d-flex align-items-center justify-content-between gap-2 mb-1">
          <h3 className="h6 mb-0 fw-bold xv-text-primary">Save a copy of this drive</h3>
          <span className="xv-dt-pill xv-dt-pill--safe">SAFE · READ-ONLY</span>
        </div>
        <div className="d-flex flex-wrap align-items-end justify-content-between gap-3">
          <div className="min-w-0 flex-grow-1">
            <p className="small xv-text-secondary mb-1">
              {selectedDrive
                ? fastBackup
                  ? `Fast Backup (.zip): files & folders only (skips empty ${formatGb(selectedDrive.sizeBytes)} space).`
                  : `Full raw image (.img): ~${formatGb(selectedDrive.sizeBytes)} whole drive.`
                : "Saves files as compact .zip (fast) or full sector-by-sector .img."}
            </p>
            <div className="d-flex flex-column gap-1">
              <label className="form-check small xv-text-primary mb-0">
                <input
                  type="checkbox"
                  className="form-check-input"
                  checked={fastBackup}
                  onChange={(e) => setFastBackup(e.target.checked)}
                  disabled={busy}
                />
                <span className="form-check-label">
                  Fast backup — files &amp; folders only as .zip (skips empty space)
                </span>
              </label>
              <label className="form-check small xv-text-primary mb-0">
                <input
                  type="checkbox"
                  className="form-check-input"
                  checked={verifyBackup}
                  onChange={(e) => setVerifyBackup(e.target.checked)}
                  disabled={busy}
                />
                <span className="form-check-label">
                  Verify SHA-256 payload after saving
                </span>
              </label>
            </div>
          </div>
          <button
            type="button"
            className="xv-dt-btn-primary text-nowrap"
            onClick={handleSaveCopy}
            disabled={busy || !selectedDrive}
          >
            <span>↓</span> {dryRun ? "Preview Backup..." : "Save Copy..."}
          </button>
        </div>
      </div>
      )}

      {/* Card 2: Write an image or restore backup */}
      {backupSubTab === "restore" && (
      <div ref={restoreCardRef} className="xv-card p-2 px-3">
        <div className="d-flex align-items-center justify-content-between gap-2 mb-1">
          <h3 className="h6 mb-0 fw-bold xv-text-primary">Write an image or restore backup</h3>
          <span className="xv-dt-pill xv-dt-pill--danger">ERASES THE WHOLE DISK</span>
        </div>
        <div className="d-flex flex-wrap align-items-end justify-content-between gap-3">
          <div className="min-w-0 flex-grow-1">
            <div className="d-flex flex-wrap align-items-center gap-2 mb-1">
              <span className="small xv-text-secondary">
                Restores .zip backups or writes .iso/.img images.
              </span>
              <button
                type="button"
                className="xv-dt-btn-soft py-0 px-2"
                style={{ fontSize: "0.72rem" }}
                onClick={() => setActiveSection("multiboot")}
              >
                → Add ISO in Create instead
              </button>
            </div>
            <div className="d-flex flex-column gap-1">
              <label className="form-check small xv-text-primary mb-0">
                <input
                  type="checkbox"
                  className="form-check-input"
                  checked={verifyWrite}
                  onChange={(e) => setVerifyWrite(e.target.checked)}
                  disabled={busy}
                />
                <span className="form-check-label">Verify SHA-256 checksums before commit (recommended)</span>
              </label>
              <label className="form-check small xv-text-primary mb-0">
                <input
                  type="checkbox"
                  className="form-check-input"
                  checked={newDiskId}
                  onChange={(e) => setNewDiskId(e.target.checked)}
                  disabled={busy}
                />
                <span className="form-check-label">
                  Assign new disk ID afterwards (when original drive stays plugged in)
                </span>
              </label>
            </div>
            {lastArchive && (
              <div className="small xv-text-secondary font-monospace mt-1">
                Last: {lastArchive.format} · {lastArchive.fileCount} files (
                {formatBytesGiB(lastArchive.totalBytes)})
                {lastArchive.hasXivig ? " · XIVIG" : ""}
                {lastArchive.hasVentoy ? " · Ventoy" : ""}
              </div>
            )}
          </div>
          <button
            type="button"
            className="xv-dt-btn-outline text-nowrap"
            onClick={handleChooseImageRestore}
            disabled={busy || !selectedDrive}
          >
            <span>↑</span> Choose Image...
          </button>
        </div>
      </div>
      )}

      {/* Card 3: Copy this drive to another drive */}
      {backupSubTab === "tools" && (
      <>
      <div ref={cloneCardRef} className="xv-card p-2 px-3">
        <div className="d-flex align-items-center justify-content-between gap-2 mb-1">
          <h3 className="h6 mb-0 fw-bold xv-text-primary">Copy this drive to another drive</h3>
          <span className="xv-dt-pill xv-dt-pill--danger">ERASES THE OTHER DISK</span>
        </div>
        <div className="d-flex flex-wrap align-items-end justify-content-between gap-3">
          <div className="min-w-0 flex-grow-1">
            <div className="d-flex flex-column gap-1">
              <label className="form-check small xv-text-primary mb-0">
                <input
                  type="checkbox"
                  className="form-check-input"
                  checked={fastClone}
                  onChange={(e) => setFastClone(e.target.checked)}
                  disabled={busy}
                />
                <span className="form-check-label">
                  Fast clone — copy used files only (skips empty space)
                </span>
              </label>
              <label className="form-check small xv-text-primary mb-0">
                <input
                  type="checkbox"
                  className="form-check-input"
                  checked={verifyClone}
                  onChange={(e) => setVerifyClone(e.target.checked)}
                  disabled={busy}
                />
                <span className="form-check-label">
                  Verify copy afterwards (SHA-256)
                </span>
              </label>
            </div>
          </div>
          <button
            type="button"
            className="xv-dt-btn-outline text-nowrap"
            onClick={handleCloneDrive}
            disabled={busy || !selectedDrive}
          >
            <span>⧉</span> Choose Other Drive...
          </button>
        </div>
      </div>

      {/* Card 4: Wipe and reformat this drive */}
      <div className="xv-card p-2 px-3">
        <div className="d-flex align-items-center justify-content-between gap-2 mb-1">
          <h3 className="h6 mb-0 fw-bold xv-text-primary">Wipe and reformat this drive</h3>
          <span className="xv-dt-pill xv-dt-pill--danger">ERASES THE WHOLE DISK</span>
        </div>
        <div className="d-flex flex-wrap align-items-center justify-content-between gap-3">
          <p className="small xv-text-secondary mb-0 flex-grow-1 min-w-0">
            Erases all volumes on this disk and formats it as one clean plain drive (no XIVIG).
          </p>
          <button
            type="button"
            className="xv-dt-btn-danger text-nowrap"
            onClick={handleWipeAndFormat}
            disabled={busy || !selectedDrive}
          >
            <span>🗑</span> {dryRun ? "Preview Wipe & Format" : "Wipe & Format"}
          </button>
        </div>
      </div>

      {/* Card 5: Backup & Operation Audit History */}
      <div className="xv-card p-2 px-3">
        <div className="d-flex flex-wrap align-items-center justify-content-between gap-2 mb-1">
          <div className="d-flex align-items-center gap-2">
            <h3 className="h6 mb-0 fw-bold xv-text-primary">Backup &amp; Operation Audit History</h3>
            <span className="xv-dt-pill xv-dt-pill--info">AUDIT TRAIL</span>
          </div>
          <div className="d-flex align-items-center gap-2">
            <button
              type="button"
              className="xv-dt-btn-outline py-1 px-2"
              style={{ fontSize: "0.75rem" }}
              onClick={() => void refreshAuditData()}
            >
              <span>↻</span> Refresh
            </button>
            <button
              type="button"
              className="xv-dt-btn-primary py-1 px-3"
              style={{ fontSize: "0.75rem" }}
              onClick={() => setActiveSection("history")}
            >
              <span>∿</span> Diagnostics Explorer
            </button>
          </div>
        </div>
        <div className="xv-dt-audit-log">
          {recentAuditLines.length > 0
            ? recentAuditLines.join("\n")
            : "No recorded disk operations yet."}
        </div>
      </div>
      </>
      )}

      {/* Real-Time Activity & Progress Bar */}
      <ActivityProgressBar
        state={activityState}
        text={activityText}
        percent={activityPercent}
        speedMbps={activitySpeed}
        etaSeconds={activityEta}
        logLines={[...activityLog, ...recentAuditLines]}
        onDiagnostics={() => setActiveSection("recovery")}
      />
    </div>
  );
}
