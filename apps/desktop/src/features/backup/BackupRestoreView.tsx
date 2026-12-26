import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useState } from "react";
import Swal from "sweetalert2";
import {
  showDeploySuccessAlert,
  showErrorAlert,
} from "../../lib/alerts";
import { formatBytesGiB, isSelectableTarget } from "../../lib/format";
import {
  createDriveBackup,
  formatIpcError,
  inspectBackupZip,
  isTauriRuntime,
  pickBackupOpenZip,
  pickBackupSaveZip,
  restoreDriveBackup,
} from "../../lib/ipc";
import { playWarningSound } from "../../lib/sound";
import { useAppStore } from "../../stores/appStore";
import type {
  BackupArchiveSummary,
  BackupCreateReport,
  BackupProgressEvent,
  BackupRestoreReport,
} from "../../types";

interface MountedDriveOption {
  root: string;
  label: string;
  diskNumber: number;
  model: string;
  filesystem: string;
  sizeBytes: number;
}

function normalizeRoot(raw: string): string {
  const m = raw.trim().match(/^([a-zA-Z]):/);
  if (!m) return raw.trim();
  return `${m[1]!.toUpperCase()}:\\`;
}

export function BackupRestoreView() {
  const disks = useAppStore((s) => s.disks);
  const refreshAuditData = useAppStore((s) => s.refreshAuditData);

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
          label: p.label || "USB",
          diskNumber: d.fingerprint.diskNumber,
          model: d.fingerprint.model,
          filesystem: p.filesystem,
          sizeBytes: p.sizeBytes,
        });
      }
    }
    return out;
  }, [disks]);

  const [tab, setTab] = useState<"backup" | "restore">("backup");
  const [srcRoot, setSrcRoot] = useState("");
  const [destZip, setDestZip] = useState("");
  const [verifyBackup, setVerifyBackup] = useState(true);
  const [dryRunBackup, setDryRunBackup] = useState(false);
  const [backupReport, setBackupReport] = useState<BackupCreateReport | null>(null);

  const [restoreZip, setRestoreZip] = useState("");
  const [dstRoot, setDstRoot] = useState("");
  const [archiveInfo, setArchiveInfo] = useState<BackupArchiveSummary | null>(null);
  const [verifyRestore, setVerifyRestore] = useState(true);
  const [dryRunRestore, setDryRunRestore] = useState(false);
  const [restoreReport, setRestoreReport] = useState<BackupRestoreReport | null>(null);

  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<BackupProgressEvent | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  useEffect(() => {
    if (mountedDrives.length > 0) {
      if (!srcRoot) setSrcRoot(mountedDrives[0]!.root);
      if (!dstRoot) setDstRoot(mountedDrives[0]!.root);
    }
  }, [mountedDrives, srcRoot, dstRoot]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let unlisten: (() => void) | undefined;
    void listen<BackupProgressEvent>("backup-progress", (ev) => {
      setProgress(ev.payload);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  const selectedSrcMeta = mountedDrives.find((d) => d.root === srcRoot);

  const handleBrowseSave = async () => {
    try {
      const defName = selectedSrcMeta
        ? `${selectedSrcMeta.label.replace(/\W+/g, "-") || "usb"}-backup.zip`
        : "xivig-usb-backup.zip";
      const path = await pickBackupSaveZip(defName);
      if (path) setDestZip(path);
    } catch (err) {
      await showErrorAlert("Save Dialog Failed", formatIpcError(err));
    }
  };

  const handleBrowseOpen = async () => {
    setErrorMsg(null);
    setArchiveInfo(null);
    setRestoreReport(null);
    try {
      const path = await pickBackupOpenZip();
      if (!path) return;
      setRestoreZip(path);
      const summary = await inspectBackupZip(path);
      setArchiveInfo(summary);
    } catch (err) {
      const msg = formatIpcError(err);
      setErrorMsg(msg);
      await showErrorAlert("Archive Inspection Failed", msg);
    }
  };

  const handleCreateBackup = async () => {
    if (!srcRoot || !destZip.trim()) return;
    setBusy(true);
    setErrorMsg(null);
    setBackupReport(null);
    setProgress({
      stage: "scan",
      percent: 2,
      message: "Starting backup scan…",
      done: false,
      error: null,
    });
    try {
      const report = await createDriveBackup({
        srcDriveRoot: srcRoot,
        destZip: destZip.trim(),
        label: selectedSrcMeta?.label ?? "USB",
        fsName: selectedSrcMeta?.filesystem ?? "EXFAT",
        verify: verifyBackup,
        dryRun: dryRunBackup,
      });
      setBackupReport(report);
      void refreshAuditData();
      await showDeploySuccessAlert(
        dryRunBackup ? "Backup Dry-Run Complete" : "Backup Created",
        report.summary
      );
    } catch (err) {
      const msg = formatIpcError(err);
      setErrorMsg(msg);
      await showErrorAlert("Backup Failed", msg);
    } finally {
      setBusy(false);
    }
  };

  const handleRestore = async () => {
    if (!restoreZip.trim() || !dstRoot) return;
    if (!dryRunRestore) {
      playWarningSound();
      const confirm = await Swal.fire({
        icon: "warning",
        iconColor: "#f59e0b",
        title: `Restore Backup to ${dstRoot}?`,
        html: `Extracts <strong>${archiveInfo?.fileCount ?? "all"}</strong> file(s) from the archive onto <code>${dstRoot}</code>. Matching files will be overwritten.`,
        showCancelButton: true,
        reverseButtons: true,
        focusCancel: true,
        confirmButtonText: "Start Restore",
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
      if (!confirm.isConfirmed) return;
    }

    setBusy(true);
    setErrorMsg(null);
    setRestoreReport(null);
    setProgress({
      stage: "inspect",
      percent: 5,
      message: "Inspecting archive entries before extraction…",
      done: false,
      error: null,
    });
    try {
      const report = await restoreDriveBackup({
        zipPath: restoreZip.trim(),
        dstDriveRoot: dstRoot,
        verify: verifyRestore,
        dryRun: dryRunRestore,
      });
      setRestoreReport(report);
      void refreshAuditData();
      if (report.mismatchedFiles.length === 0) {
        await showDeploySuccessAlert(
          dryRunRestore ? "Restore Dry-Run Complete" : "Restore Completed",
          report.summary
        );
      } else {
        await showErrorAlert("Restore Checksum Mismatches", report.summary);
      }
    } catch (err) {
      const msg = formatIpcError(err);
      setErrorMsg(msg);
      await showErrorAlert("Restore Failed", msg);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="d-flex flex-column gap-3">
      {/* Header card */}
      <div className="xv-card p-3">
        <div className="d-flex flex-wrap align-items-center justify-content-between gap-2">
          <div>
            <h2 className="h6 mb-1 fw-bold xv-text-primary">
              Fast USB Backup &amp; Restore (<code>yumi-file-backup-v1</code>)
            </h2>
            <p className="mb-0 small xv-text-secondary">
              Creates and restores portable <code>.zip</code> backups using Windows built-in{" "}
              <code>tar.exe</code> (<code>bsdtar</code>) with{" "}
              <code>__yumi_backup_manifest__.json</code> and optional per-file SHA-256 verification.
              Every archive entry is checked against path traversal before extraction.
            </p>
          </div>
          <div className="btn-group btn-group-sm" role="group">
            <button
              type="button"
              className={`btn ${tab === "backup" ? "btn-primary" : "btn-outline-secondary"}`}
              onClick={() => {
                setTab("backup");
                setErrorMsg(null);
              }}
              disabled={busy}
            >
              Create Backup
            </button>
            <button
              type="button"
              className={`btn ${tab === "restore" ? "btn-primary" : "btn-outline-secondary"}`}
              onClick={() => {
                setTab("restore");
                setErrorMsg(null);
              }}
              disabled={busy}
            >
              Inspect &amp; Restore
            </button>
          </div>
        </div>
      </div>

      {errorMsg && (
        <div className="alert alert-danger py-2 px-3 small mb-0">{errorMsg}</div>
      )}

      {tab === "backup" ? (
        <div className="xv-card p-3">
          <div className="row g-3">
            <div className="col-12 col-md-6">
              <label className="form-label small fw-semibold xv-text-secondary mb-1">
                Source Drive (Non-System)
              </label>
              <select
                className="form-select form-select-sm"
                value={srcRoot}
                onChange={(e) => setSrcRoot(e.target.value)}
                disabled={busy}
              >
                {mountedDrives.length === 0 && (
                  <option value="">No mounted non-system volumes detected</option>
                )}
                {mountedDrives.map((d) => (
                  <option key={d.root} value={d.root}>
                    {d.root} — {d.label} ({formatBytesGiB(d.sizeBytes)}, {d.filesystem}) · Disk{" "}
                    {d.diskNumber}
                  </option>
                ))}
              </select>
            </div>

            <div className="col-12 col-md-6">
              <label className="form-label small fw-semibold xv-text-secondary mb-1">
                Destination Backup Archive (<code>.zip</code>)
              </label>
              <div className="input-group input-group-sm">
                <input
                  type="text"
                  className="form-control font-monospace"
                  placeholder="D:\Backups\usb-backup.zip"
                  value={destZip}
                  onChange={(e) => setDestZip(e.target.value)}
                  disabled={busy}
                />
                <button
                  type="button"
                  className="btn btn-outline-primary"
                  onClick={handleBrowseSave}
                  disabled={busy || !isTauriRuntime()}
                >
                  Browse…
                </button>
              </div>
            </div>

            <div className="col-12 d-flex flex-wrap align-items-center justify-content-between gap-2">
              <div className="d-flex flex-wrap gap-3">
                <div className="form-check form-switch mb-0">
                  <input
                    id="bk-verify"
                    type="checkbox"
                    className="form-check-input"
                    checked={verifyBackup}
                    onChange={(e) => setVerifyBackup(e.target.checked)}
                    disabled={busy}
                  />
                  <label className="form-check-label small xv-text-secondary" htmlFor="bk-verify">
                    Compute &amp; verify SHA-256 checksums
                  </label>
                </div>
                <div className="form-check form-switch mb-0">
                  <input
                    id="bk-dryrun"
                    type="checkbox"
                    className="form-check-input"
                    checked={dryRunBackup}
                    onChange={(e) => setDryRunBackup(e.target.checked)}
                    disabled={busy}
                  />
                  <label className="form-check-label small xv-text-secondary" htmlFor="bk-dryrun">
                    Dry-Run (scan only)
                  </label>
                </div>
              </div>

              <button
                type="button"
                className="btn btn-sm btn-success"
                onClick={handleCreateBackup}
                disabled={busy || !srcRoot || !destZip.trim() || !isTauriRuntime()}
              >
                {dryRunBackup ? "Scan & Preview Backup" : "Create Backup (.zip)"}
              </button>
            </div>
          </div>

          {backupReport && (
            <div className="mt-3 p-3 rounded border">
              <div className="d-flex flex-wrap gap-2 mb-2">
                <span className="xv-badge xv-badge--safe">
                  {backupReport.dryRun ? "DRY-RUN" : "SAVED"}
                </span>
                <span className="xv-badge xv-badge--info">
                  {backupReport.fileCount} file{backupReport.fileCount === 1 ? "" : "s"}
                </span>
                <span className="xv-badge xv-badge--info">
                  Data: {formatBytesGiB(backupReport.totalBytes)}
                </span>
                {backupReport.archiveSizeBytes > 0 && (
                  <span className="xv-badge xv-badge--info">
                    ZIP: {formatBytesGiB(backupReport.archiveSizeBytes)}
                  </span>
                )}
                {backupReport.verified && (
                  <span className="xv-badge xv-badge--safe">SHA-256 Verified</span>
                )}
              </div>
              <div className="small xv-text-primary">{backupReport.summary}</div>
            </div>
          )}
        </div>
      ) : (
        <div className="xv-card p-3">
          <div className="row g-3">
            <div className="col-12 col-md-6">
              <label className="form-label small fw-semibold xv-text-secondary mb-1">
                Backup Archive (<code>.zip</code>)
              </label>
              <div className="input-group input-group-sm">
                <input
                  type="text"
                  className="form-control font-monospace"
                  placeholder="Select a yumi-file-backup-v1 or plain .zip"
                  value={restoreZip}
                  onChange={(e) => setRestoreZip(e.target.value)}
                  disabled={busy}
                />
                <button
                  type="button"
                  className="btn btn-outline-primary"
                  onClick={handleBrowseOpen}
                  disabled={busy || !isTauriRuntime()}
                >
                  Browse &amp; Inspect…
                </button>
              </div>
            </div>

            <div className="col-12 col-md-6">
              <label className="form-label small fw-semibold xv-text-secondary mb-1">
                Target Restore Drive (Non-System)
              </label>
              <select
                className="form-select form-select-sm"
                value={dstRoot}
                onChange={(e) => setDstRoot(e.target.value)}
                disabled={busy}
              >
                {mountedDrives.length === 0 && (
                  <option value="">No mounted non-system volumes detected</option>
                )}
                {mountedDrives.map((d) => (
                  <option key={d.root} value={d.root}>
                    {d.root} — {d.label} ({formatBytesGiB(d.sizeBytes)}, {d.filesystem}) · Disk{" "}
                    {d.diskNumber}
                  </option>
                ))}
              </select>
            </div>

            {archiveInfo && (
              <div className="col-12">
                <div className="p-3 rounded border">
                  <div className="d-flex flex-wrap align-items-center justify-content-between gap-2 mb-2">
                    <span className="small fw-bold xv-text-primary">Archive Inspector</span>
                    <div className="d-flex flex-wrap gap-2">
                      <span className="xv-badge xv-badge--info">{archiveInfo.format}</span>
                      {archiveInfo.hasYumi && (
                        <span className="xv-badge xv-badge--safe">YUMI Layout</span>
                      )}
                      {archiveInfo.hasVentoy && (
                        <span className="xv-badge xv-badge--safe">Ventoy Config</span>
                      )}
                    </div>
                  </div>
                  <div className="row g-2 small">
                    <div className="col-6 col-md-3">
                      <div className="xv-text-secondary">Files</div>
                      <div className="fw-semibold font-monospace">{archiveInfo.fileCount}</div>
                    </div>
                    <div className="col-6 col-md-3">
                      <div className="xv-text-secondary">Uncompressed</div>
                      <div className="fw-semibold font-monospace">
                        {formatBytesGiB(archiveInfo.totalBytes)}
                      </div>
                    </div>
                    <div className="col-6 col-md-3">
                      <div className="xv-text-secondary">Archive Size</div>
                      <div className="fw-semibold font-monospace">
                        {formatBytesGiB(archiveInfo.archiveSizeBytes)}
                      </div>
                    </div>
                    <div className="col-6 col-md-3">
                      <div className="xv-text-secondary">Manifest SHA-256</div>
                      <div className="fw-semibold font-monospace">
                        {archiveInfo.manifestEntries} entries
                      </div>
                    </div>
                  </div>
                </div>
              </div>
            )}

            <div className="col-12 d-flex flex-wrap align-items-center justify-content-between gap-2">
              <div className="d-flex flex-wrap gap-3">
                <div className="form-check form-switch mb-0">
                  <input
                    id="rst-verify"
                    type="checkbox"
                    className="form-check-input"
                    checked={verifyRestore}
                    onChange={(e) => setVerifyRestore(e.target.checked)}
                    disabled={busy}
                  />
                  <label className="form-check-label small xv-text-secondary" htmlFor="rst-verify">
                    Verify SHA-256 after restore
                  </label>
                </div>
                <div className="form-check form-switch mb-0">
                  <input
                    id="rst-dryrun"
                    type="checkbox"
                    className="form-check-input"
                    checked={dryRunRestore}
                    onChange={(e) => setDryRunRestore(e.target.checked)}
                    disabled={busy}
                  />
                  <label className="form-check-label small xv-text-secondary" htmlFor="rst-dryrun">
                    Dry-Run (validate entries only)
                  </label>
                </div>
              </div>

              <button
                type="button"
                className="btn btn-sm btn-primary"
                onClick={handleRestore}
                disabled={busy || !restoreZip.trim() || !dstRoot || !isTauriRuntime()}
              >
                {dryRunRestore ? "Validate Restore" : "Restore to Drive"}
              </button>
            </div>
          </div>

          {restoreReport && (
            <div className="mt-3 p-3 rounded border">
              <div className="small fw-semibold xv-text-primary mb-1">{restoreReport.summary}</div>
              {restoreReport.mismatchedFiles.length > 0 && (
                <ul className="small text-danger mb-0 mt-1 font-monospace">
                  {restoreReport.mismatchedFiles.map((f) => (
                    <li key={f}>{f}</li>
                  ))}
                </ul>
              )}
            </div>
          )}
        </div>
      )}

      {progress && (
        <div className="xv-card p-3">
          <div className="d-flex justify-content-between small mb-1">
            <span className="fw-semibold xv-text-primary text-uppercase">{progress.stage}</span>
            <span className="font-monospace">{progress.percent.toFixed(0)}%</span>
          </div>
          <div className="progress" style={{ height: 8 }}>
            <div
              className={`progress-bar ${progress.error ? "bg-danger" : progress.done ? "bg-success" : "progress-bar-striped progress-bar-animated"}`}
              style={{ width: `${Math.max(2, Math.min(100, progress.percent))}%` }}
            />
          </div>
          <div className="small xv-text-secondary mt-1 font-monospace">{progress.message}</div>
        </div>
      )}
    </div>
  );
}
