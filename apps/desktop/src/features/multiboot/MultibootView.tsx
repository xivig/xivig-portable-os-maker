import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useState } from "react";
import Swal from "sweetalert2";
import {
  showDeploySuccessAlert,
  showErrorAlert,
} from "../../lib/alerts";
import { formatBytesGiB, isSelectableTarget } from "../../lib/format";
import {
  addMultibootImages,
  formatIpcError,
  getMultibootCategories,
  initMultibootLayout,
  isTauriRuntime,
  pickMultibootImages,
  removeMultibootImage,
  scanMultibootDrive,
} from "../../lib/ipc";
import { playWarningSound } from "../../lib/sound";
import { useAppStore } from "../../stores/appStore";
import type {
  MultibootAddReport,
  MultibootCategoryInfo,
  MultibootDriveStatus,
  MultibootProgressEvent,
} from "../../types";

interface MountedDriveOption {
  root: string;
  label: string;
  diskNumber: number;
  model: string;
  filesystem: string;
  sizeBytes: number;
}

interface QueuedImage {
  sourcePath: string;
  fileName: string;
  category: string; // "" means auto-detect
}

function baseName(path: string): string {
  const parts = path.split(/[/\\]/);
  return parts[parts.length - 1] ?? path;
}

function normalizeRoot(raw: string): string {
  const m = raw.trim().match(/^([a-zA-Z]):/);
  if (!m) return raw.trim();
  return `${m[1]!.toUpperCase()}:\\`;
}

export function MultibootView() {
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
          label: p.label || "Data Volume",
          diskNumber: d.fingerprint.diskNumber,
          model: d.fingerprint.model,
          filesystem: p.filesystem,
          sizeBytes: p.sizeBytes,
        });
      }
    }
    return out;
  }, [disks]);

  const [selectedRoot, setSelectedRoot] = useState<string>("");
  const [categories, setCategories] = useState<MultibootCategoryInfo[]>([]);
  const [status, setStatus] = useState<MultibootDriveStatus | null>(null);
  const [queue, setQueue] = useState<QueuedImage[]>([]);
  const [dryRun, setDryRun] = useState(false);
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<MultibootProgressEvent | null>(null);
  const [lastReport, setLastReport] = useState<MultibootAddReport | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  useEffect(() => {
    void getMultibootCategories().then(setCategories).catch(() => {});
  }, []);

  useEffect(() => {
    if (!selectedRoot && mountedDrives.length > 0) {
      setSelectedRoot(mountedDrives[0]!.root);
    }
  }, [mountedDrives, selectedRoot]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let unlisten: (() => void) | undefined;
    void listen<MultibootProgressEvent>("multiboot-progress", (ev) => {
      setProgress(ev.payload);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (!selectedRoot || !isTauriRuntime()) {
      setStatus(null);
      return;
    }
    let active = true;
    setErrorMsg(null);
    void scanMultibootDrive(selectedRoot)
      .then((res) => {
        if (active) setStatus(res);
      })
      .catch((err) => {
        if (active) {
          setStatus(null);
          setErrorMsg(formatIpcError(err));
        }
      });
    return () => {
      active = false;
    };
  }, [selectedRoot]);

  const catColorMap = useMemo(() => {
    const m = new Map<string, string>();
    for (const c of categories) m.set(c.id, c.color);
    return m;
  }, [categories]);

  const handleScan = async () => {
    if (!selectedRoot) return;
    setErrorMsg(null);
    try {
      const res = await scanMultibootDrive(selectedRoot);
      setStatus(res);
    } catch (err) {
      const msg = formatIpcError(err);
      setErrorMsg(msg);
      await showErrorAlert("Multiboot Scan Failed", msg);
    }
  };

  const handleInitLayout = async () => {
    if (!selectedRoot) return;
    setBusy(true);
    setErrorMsg(null);
    try {
      const res = await initMultibootLayout(selectedRoot);
      setStatus(res);
      void refreshAuditData();
      await showDeploySuccessAlert(
        "YUMI Multiboot Layout Ready",
        `Prepared YUMI category folders, ventoy/ventoy.json (existing file preserved), and Installed.txt on ${res.driveRoot}.`
      );
    } catch (err) {
      const msg = formatIpcError(err);
      setErrorMsg(msg);
      await showErrorAlert("Layout Initialization Failed", msg);
    } finally {
      setBusy(false);
    }
  };

  const handlePickImages = async () => {
    setErrorMsg(null);
    try {
      const picked = await pickMultibootImages();
      if (!picked.length) return;
      setQueue((prev) => {
        const seen = new Set(prev.map((q) => q.sourcePath.toLowerCase()));
        const next = [...prev];
        for (const p of picked) {
          if (seen.has(p.toLowerCase())) continue;
          seen.add(p.toLowerCase());
          next.push({
            sourcePath: p,
            fileName: baseName(p),
            category: "",
          });
        }
        return next;
      });
    } catch (err) {
      const msg = formatIpcError(err);
      setErrorMsg(msg);
      await showErrorAlert("File Picker Failed", msg);
    }
  };

  const handleAddAll = async () => {
    if (!selectedRoot || queue.length === 0) return;
    setBusy(true);
    setErrorMsg(null);
    setLastReport(null);
    setProgress({
      fileName: queue[0]!.fileName,
      fileIndex: 1,
      totalFiles: queue.length,
      percent: 0,
      message: dryRun ? "Validating queued images…" : "Preparing multiboot USB copy…",
      done: false,
      error: null,
    });
    try {
      const report = await addMultibootImages({
        driveRoot: selectedRoot,
        requests: queue.map((q) => ({
          sourcePath: q.sourcePath,
          category: q.category || null,
        })),
        dryRun,
      });
      setLastReport(report);
      setStatus(report.driveStatus);
      void refreshAuditData();
      if (report.failedCount === 0) {
        if (!dryRun) setQueue([]);
        await showDeploySuccessAlert(
          dryRun ? "Multiboot Dry-Run Passed" : "Multiboot Images Added",
          `${report.addedCount} added, ${report.skippedCount} skipped on ${report.driveRoot}.`
        );
      } else {
        await showErrorAlert(
          "Some Multiboot Copies Failed",
          `${report.addedCount} added, ${report.skippedCount} skipped, ${report.failedCount} failed. Check the results table below.`
        );
      }
    } catch (err) {
      const msg = formatIpcError(err);
      setErrorMsg(msg);
      await showErrorAlert("Multiboot Copy Failed", msg);
    } finally {
      setBusy(false);
    }
  };

  const handleRemove = async (category: string, fileName: string) => {
    if (!selectedRoot) return;
    playWarningSound();
    const res = await Swal.fire({
      icon: "warning",
      iconColor: "#ef4444",
      title: `Remove ${fileName}?`,
      text: `Deletes YUMI\\${category}\\${fileName} from ${selectedRoot} and updates Installed.txt.`,
      showCancelButton: true,
      reverseButtons: true,
      focusCancel: true,
      confirmButtonText: "Remove Image",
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
    if (!res.isConfirmed) return;

    setBusy(true);
    setErrorMsg(null);
    try {
      const updated = await removeMultibootImage({
        driveRoot: selectedRoot,
        category,
        fileName,
      });
      setStatus(updated);
      void refreshAuditData();
      await showDeploySuccessAlert(
        "Image Removed",
        `Removed YUMI\\${category}\\${fileName} and updated Installed.txt.`
      );
    } catch (err) {
      const msg = formatIpcError(err);
      setErrorMsg(msg);
      await showErrorAlert("Remove Failed", msg);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="d-flex flex-column gap-3">
      {/* Info banner */}
      <div className="xv-card p-3">
        <div className="d-flex flex-wrap align-items-center justify-content-between gap-2">
          <div>
            <h2 className="h6 mb-1 fw-bold xv-text-primary">
              Create &amp; Manage Multiboot USB (YUMI / Ventoy Layout)
            </h2>
            <p className="mb-0 small xv-text-secondary">
              Manages <code>YUMI/&lt;Category&gt;/</code>, <code>YUMI/Installed.txt</code>, and{" "}
              <code>ventoy/ventoy.json</code> (interoperable with <code>yumi-py-studio</code>).
              Existing Ventoy bootloaders on the USB are preserved untouched — this tool does not
              flash Ventoy firmware binaries.
            </p>
          </div>
          <span className="xv-badge xv-badge--safe">System Drives A–C Blocked</span>
        </div>
      </div>

      {/* Drive selection & status */}
      <div className="xv-card p-3">
        <div className="row g-3 align-items-end">
          <div className="col-12 col-md-6">
            <label className="form-label small fw-semibold xv-text-secondary mb-1">
              Target Mounted Drive (Non-System)
            </label>
            <div className="d-flex gap-2">
              <select
                className="form-select form-select-sm"
                value={selectedRoot}
                onChange={(e) => setSelectedRoot(e.target.value)}
                disabled={busy}
              >
                {mountedDrives.length === 0 && (
                  <option value="">No mounted non-system volumes detected</option>
                )}
                {mountedDrives.map((d) => (
                  <option key={d.root} value={d.root}>
                    {d.root} — {d.label} ({formatBytesGiB(d.sizeBytes)}, {d.filesystem}) · Disk{" "}
                    {d.diskNumber} {d.model}
                  </option>
                ))}
              </select>
              <button
                type="button"
                className="btn btn-sm btn-outline-secondary"
                onClick={handleScan}
                disabled={busy || !selectedRoot || !isTauriRuntime()}
              >
                Rescan
              </button>
            </div>
          </div>

          <div className="col-12 col-md-6 d-flex flex-wrap gap-2 justify-content-md-end">
            {status && (
              <>
                <span
                  className={`xv-badge ${status.hasYumiDir ? "xv-badge--safe" : "xv-badge--warn"}`}
                >
                  YUMI Folder: {status.hasYumiDir ? "Present" : "Missing"}
                </span>
                <span
                  className={`xv-badge ${status.hasVentoyJson ? "xv-badge--safe" : "xv-badge--info"}`}
                >
                  ventoy.json: {status.hasVentoyJson ? "Present" : "Not Created"}
                </span>
                <span className="xv-badge xv-badge--info">
                  {status.installedCount} image{status.installedCount === 1 ? "" : "s"} ·{" "}
                  {formatBytesGiB(status.totalImageBytes)}
                </span>
              </>
            )}
            <button
              type="button"
              className="btn btn-sm btn-primary"
              onClick={handleInitLayout}
              disabled={busy || !selectedRoot || !isTauriRuntime()}
            >
              Initialize YUMI Layout
            </button>
          </div>
        </div>

        {errorMsg && (
          <div className="alert alert-danger py-2 px-3 small mt-3 mb-0">{errorMsg}</div>
        )}
      </div>

      {/* Add images queue */}
      <div className="xv-card p-3">
        <div className="d-flex flex-wrap align-items-center justify-content-between gap-2 mb-3">
          <div>
            <h3 className="h6 mb-0 fw-bold xv-text-primary">Add Bootable Images</h3>
            <span className="small xv-text-secondary">
              Queue multiple <code>.iso</code>, <code>.img</code>, <code>.vhd</code>, or{" "}
              <code>.vhdx</code> files. Copied atomically via <code>.copying</code> staging.
            </span>
          </div>
          <div className="d-flex flex-wrap align-items-center gap-2">
            <div className="form-check form-switch mb-0 me-2">
              <input
                id="mb-dry-run"
                type="checkbox"
                className="form-check-input"
                checked={dryRun}
                onChange={(e) => setDryRun(e.target.checked)}
                disabled={busy}
              />
              <label className="form-check-label small xv-text-secondary" htmlFor="mb-dry-run">
                Dry-Run
              </label>
            </div>
            <button
              type="button"
              className="btn btn-sm btn-outline-primary"
              onClick={handlePickImages}
              disabled={busy || !isTauriRuntime()}
            >
              + Select ISO / IMG / VHD(x)
            </button>
            <button
              type="button"
              className="btn btn-sm btn-success"
              onClick={handleAddAll}
              disabled={busy || !selectedRoot || queue.length === 0 || !isTauriRuntime()}
            >
              {dryRun ? "Validate Queue" : `Add ${queue.length || ""} to Drive`}
            </button>
          </div>
        </div>

        {queue.length > 0 ? (
          <div className="table-responsive">
            <table className="table table-sm align-middle mb-0">
              <thead>
                <tr className="small xv-text-secondary">
                  <th>File</th>
                  <th style={{ width: 220 }}>Category Folder</th>
                  <th className="text-end" style={{ width: 80 }}>
                    Action
                  </th>
                </tr>
              </thead>
              <tbody>
                {queue.map((item, idx) => (
                  <tr key={item.sourcePath}>
                    <td className="small">
                      <div className="fw-semibold xv-text-primary">{item.fileName}</div>
                      <div className="xv-text-secondary font-monospace" style={{ fontSize: "0.72rem" }}>
                        {item.sourcePath}
                      </div>
                    </td>
                    <td>
                      <select
                        className="form-select form-select-sm"
                        value={item.category}
                        disabled={busy}
                        onChange={(e) =>
                          setQueue((prev) =>
                            prev.map((q, i) =>
                              i === idx ? { ...q, category: e.target.value } : q
                            )
                          )
                        }
                      >
                        <option value="">Auto-detect category</option>
                        {categories.map((c) => (
                          <option key={c.id} value={c.id}>
                            {c.id} ({c.label})
                          </option>
                        ))}
                      </select>
                    </td>
                    <td className="text-end">
                      <button
                        type="button"
                        className="btn btn-sm btn-outline-danger py-0 px-2"
                        disabled={busy}
                        onClick={() =>
                          setQueue((prev) => prev.filter((_, i) => i !== idx))
                        }
                      >
                        Drop
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <div className="small xv-text-secondary text-center py-3 border rounded border-dashed">
            No images queued yet. Click <strong>+ Select ISO / IMG / VHD(x)</strong> to add files.
          </div>
        )}

        {progress && (
          <div className="mt-3 p-2 rounded border">
            <div className="d-flex justify-content-between small mb-1">
              <span className="fw-semibold xv-text-primary">
                {progress.error ? "Failed" : progress.done ? "Completed" : `File ${progress.fileIndex}/${progress.totalFiles}`}
              </span>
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

        {lastReport && (
          <div className="mt-3">
            <div className="small fw-semibold mb-1 xv-text-primary">
              Last Batch Result ({lastReport.dryRun ? "Dry-Run" : "Real"}):{" "}
              {lastReport.addedCount} added, {lastReport.skippedCount} skipped,{" "}
              {lastReport.failedCount} failed
            </div>
            <div className="table-responsive">
              <table className="table table-sm mb-0 small">
                <tbody>
                  {lastReport.outcomes.map((o) => (
                    <tr key={`${o.category}-${o.fileName}`}>
                      <td className="font-monospace">{o.fileName}</td>
                      <td>{o.category || "—"}</td>
                      <td>
                        <span
                          className={`badge ${!o.ok ? "text-bg-danger" : o.skipped ? "text-bg-secondary" : "text-bg-success"}`}
                        >
                          {!o.ok ? "FAILED" : o.skipped ? "SKIPPED" : "OK"}
                        </span>
                      </td>
                      <td className="xv-text-secondary">{o.message}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        )}
      </div>

      {/* Installed images */}
      <div className="xv-card p-3">
        <div className="d-flex justify-content-between align-items-center mb-2">
          <h3 className="h6 mb-0 fw-bold xv-text-primary">
            Installed Images on {selectedRoot || "Drive"}
          </h3>
          <span className="small xv-text-secondary">
            Synced with <code>YUMI/Installed.txt</code>
          </span>
        </div>

        {!status || status.items.length === 0 ? (
          <div className="small xv-text-secondary text-center py-3">
            {isTauriRuntime()
              ? "No bootable images found in YUMI/<Category>/ on the selected drive."
              : "Launch the desktop app to scan mounted USB drives."}
          </div>
        ) : (
          <div className="table-responsive">
            <table className="table table-sm align-middle mb-0">
              <thead>
                <tr className="small xv-text-secondary">
                  <th>Category</th>
                  <th>Image File</th>
                  <th className="text-end">Size</th>
                  <th className="text-end" style={{ width: 95 }}>
                    Action
                  </th>
                </tr>
              </thead>
              <tbody>
                {status.items.map((item) => (
                  <tr key={item.relativePath}>
                    <td>
                      <span
                        className="badge"
                        style={{
                          backgroundColor: catColorMap.get(item.category) ?? "#64748b",
                          color: "#0f172a",
                        }}
                      >
                        {item.category}
                      </span>
                    </td>
                    <td className="small font-monospace xv-text-primary">{item.fileName}</td>
                    <td className="small text-end font-monospace">
                      {formatBytesGiB(item.sizeBytes)}
                    </td>
                    <td className="text-end">
                      <button
                        type="button"
                        className="btn btn-sm btn-outline-danger py-0 px-2"
                        disabled={busy}
                        onClick={() => handleRemove(item.category, item.fileName)}
                      >
                        Remove
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
}
