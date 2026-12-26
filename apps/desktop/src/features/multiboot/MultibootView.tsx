import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useState } from "react";
import Swal from "sweetalert2";
import distroCatalogJson from "../../data/distros.json";
import {
  showDeploySuccessAlert,
  showErrorAlert,
} from "../../lib/alerts";
import { formatBytesGiB, isSelectableTarget } from "../../lib/format";
import {
  addMultibootImages,
  formatIpcError,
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
  MultibootDriveStatus,
  MultibootProgressEvent,
} from "../../types";

interface CatalogCategoryMeta {
  label: string;
  icon: string;
  color: string;
}

interface CatalogDistro {
  name: string;
  pattern: string;
  dl: string;
  persist: string;
  cat: string;
  hp: string;
  official: string;
  section: string;
  description: string;
}

interface DistroCatalog {
  version: string;
  categories: Record<string, CatalogCategoryMeta>;
  distros: CatalogDistro[];
}

const CATALOG = distroCatalogJson as DistroCatalog;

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
  distroName: string | null;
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

  const categoryEntries = useMemo(
    () =>
      Object.entries(CATALOG.categories).map(([id, meta]) => ({
        id,
        label: meta.label,
        color: meta.color,
      })),
    []
  );

  const [selectedRoot, setSelectedRoot] = useState<string>("");
  const [status, setStatus] = useState<MultibootDriveStatus | null>(null);

  // Distribution browser state (matches screenshot)
  const [searchQuery, setSearchQuery] = useState("");
  const [activeCat, setActiveCat] = useState<string>("ALL");
  const [selectedDistro, setSelectedDistro] = useState<CatalogDistro | null>(null);
  const [dragActive, setDragActive] = useState(false);

  // Queue & operation state
  const [queue, setQueue] = useState<QueuedImage[]>([]);
  const [dryRun, setDryRun] = useState(false);
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<MultibootProgressEvent | null>(null);
  const [lastReport, setLastReport] = useState<MultibootAddReport | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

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

  const filteredDistros = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return CATALOG.distros.filter((d) => {
      if (activeCat !== "ALL" && d.cat !== activeCat) return false;
      if (!q) return true;
      const catLabel = CATALOG.categories[d.cat]?.label.toLowerCase() ?? "";
      return (
        d.name.toLowerCase().includes(q) ||
        d.section.toLowerCase().includes(q) ||
        catLabel.includes(q) ||
        d.description.toLowerCase().includes(q)
      );
    });
  }, [searchQuery, activeCat]);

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

  const handlePickImages = async (distro?: CatalogDistro | null) => {
    setErrorMsg(null);
    if (!isTauriRuntime()) {
      await showErrorAlert(
        "Desktop App Required",
        "Launch the Xivig OS Studio desktop executable to select local ISO/IMG/VHD(x) files."
      );
      return;
    }
    try {
      const picked = await pickMultibootImages();
      if (!picked.length) return;
      const targetCat = distro?.cat ?? "";
      setQueue((prev) => {
        const seen = new Set(prev.map((q) => q.sourcePath.toLowerCase()));
        const next = [...prev];
        for (const p of picked) {
          if (seen.has(p.toLowerCase())) continue;
          seen.add(p.toLowerCase());
          next.push({
            sourcePath: p,
            fileName: baseName(p),
            distroName: distro?.name ?? null,
            category: targetCat,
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

  const handleSecureBootHelp = async () => {
    await Swal.fire({
      icon: "info",
      iconColor: "#3b82f6",
      title: "Fix Secure Boot (0x1A) Security Violation",
      html: `
        <div class="xv-swal-subtitle text-start">
          <strong>Option 1 — Enroll Ventoy MOK Key (Keep Secure Boot ON):</strong>
          <ol class="mt-1 mb-2 ps-3">
            <li>Press <strong>OK</strong> on the blue <code>(0x1A) Security Violation</code> screen to open <strong>MokManager</strong> (if it reboots, press any key at the blue screen).</li>
            <li>Select <strong>Enroll key from disk</strong> → <strong>VTOYEFI</strong>.</li>
            <li>Select <code>ENROLL_THIS_KEY_IN_MOKMANAGER.cer</code> → <strong>Continue</strong> → <strong>Yes</strong>.</li>
            <li>Select <strong>Reboot</strong> — this is a one-time step per PC.</li>
          </ol>
          <strong>Option 2 — Disable Secure Boot in BIOS/UEFI:</strong>
          <div class="mt-1 mb-2">Enter BIOS (<code>F2</code>/<code>F10</code>/<code>Del</code>/<code>Esc</code>) → <em>Security / Boot</em> → set <strong>Secure Boot</strong> to <strong>Disabled</strong>, save &amp; reboot.</div>
          <strong>Still failing?</strong>
          <div class="mt-1">Microsoft's 2024+ UEFI/SBAT updates block older <code>shim</code>/<code>grub</code> binaries. Update Ventoy on the USB to the latest release (and check that the USB boots with Secure Boot enabled).</div>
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
  };

  const handlePrepareSelectedDrive = async () => {
    if (!selectedRoot) {
      await showErrorAlert(
        "No Drive Selected",
        "Connect a non-system USB, SSD, or HDD with a drive letter and select it in Step 1 first."
      );
      return;
    }
    const drive = mountedDrives.find((d) => d.root === selectedRoot);
    const label = drive
      ? `Disk ${drive.diskNumber} (${drive.root.slice(0, 2)}) · ${drive.label}`
      : selectedRoot;

    const confirm = await Swal.fire({
      icon: "question",
      iconColor: "#0d6efd",
      title: `Prepare ${label}?`,
      html: `
        <div class="xv-swal-subtitle text-start">
          Creates the Xivig / YUMI multiboot structure (<code>YUMI/&lt;Category&gt;/</code>,
          <code>YUMI/Installed.txt</code>, and <code>ventoy/ventoy.json</code>) on <code>${selectedRoot}</code>.
          Existing files and any Ventoy bootloader are kept intact.
          <div class="form-check mt-3 p-2 rounded border">
            <input id="xv-mb-sb-opt" type="checkbox" class="form-check-input ms-0 me-2" />
            <label class="form-check-label small" for="xv-mb-sb-opt">
              <strong>Support Secure Boot</strong> (OFF by default to avoid <code>0x1A</code> MOK errors —
              keep OFF when using Ventoy <code>/NOSB</code> with BIOS Secure Boot disabled)
            </label>
          </div>
          <div class="small mt-2 text-muted">
            Note: Xivig OS Studio prepares the YUMI/Ventoy folder &amp; config layout. To install or
            update the Ventoy EFI boot binary itself with <code>/NOSB</code>, run Ventoy2Disk or YUMI Prepare.
          </div>
        </div>
      `,
      showCancelButton: true,
      reverseButtons: true,
      confirmButtonText: "Prepare Drive",
      cancelButtonText: "Cancel",
      buttonsStyling: false,
      preConfirm: () => {
        const cb = document.getElementById("xv-mb-sb-opt") as HTMLInputElement | null;
        return { supportSecureBoot: Boolean(cb?.checked) };
      },
      customClass: {
        popup: "xv-swal-popup",
        title: "xv-swal-title",
        htmlContainer: "xv-swal-body",
        confirmButton: "xv-swal-confirm xv-swal-confirm--success",
        cancelButton: "xv-swal-cancel",
        actions: "xv-swal-actions",
      },
    });
    if (!confirm.isConfirmed) return;
    await handleInitLayout();
  };

  const selectedDriveInfo = mountedDrives.find((d) => d.root === selectedRoot) ?? null;
  const needsSetup = !status?.hasYumiDir;

  return (
    <div
      className="d-flex flex-column gap-3"
      onDragOver={(e) => {
        e.preventDefault();
        setDragActive(true);
      }}
      onDragLeave={() => setDragActive(false)}
      onDrop={(e) => {
        e.preventDefault();
        setDragActive(false);
        void handlePickImages(selectedDistro);
      }}
    >
      {/* GET STARTED onboarding card (matches YUMI screenshot when drive isn't prepared yet) */}
      {needsSetup && (
        <div className="xv-mb-onboard">
          <span className="xv-dt-pill xv-dt-pill--info mb-2">GET STARTED</span>
          <h2 className="h5 fw-bold xv-text-primary mb-1">
            {selectedDriveInfo
              ? "This drive isn't currently set up for Xivig Multiboot"
              : "Choose a USB drive to get started"}
          </h2>
          <p className="small xv-text-secondary mb-3">
            Follow the steps below to set it up. If this isn&apos;t the drive you want to use,
            choose another one in Step 1.
          </p>

          <div className="d-flex flex-column gap-2 mb-3">
            {/* Step 1 */}
            <div className="xv-mb-step">
              <div
                className={`xv-mb-step-num ${
                  selectedDriveInfo ? "xv-mb-step-num--done" : "xv-mb-step-num--active"
                }`}
              >
                {selectedDriveInfo ? "✓" : "1"}
              </div>
              <div className="flex-grow-1 min-w-0">
                <div className="fw-bold small xv-text-primary">Choose a drive</div>
                <div className="small xv-text-secondary mb-2">
                  Pick your USB drive (system drives A–C are hard-blocked).
                </div>
                <select
                  className="form-select form-select-sm xv-select"
                  style={{ maxWidth: 460 }}
                  value={selectedRoot}
                  onChange={(e) => setSelectedRoot(e.target.value)}
                  disabled={busy}
                >
                  {mountedDrives.length === 0 && (
                    <option value="">No mounted non-system volumes detected</option>
                  )}
                  {mountedDrives.map((d) => (
                    <option key={d.root} value={d.root}>
                      Disk {d.diskNumber} ({d.root.slice(0, 2)}) — {d.label} (
                      {formatBytesGiB(d.sizeBytes)}, {d.filesystem})
                    </option>
                  ))}
                </select>
              </div>
            </div>

            {/* Step 2 */}
            <div className="xv-mb-step">
              <div
                className={`xv-mb-step-num ${
                  selectedDriveInfo ? "xv-mb-step-num--active" : ""
                }`}
              >
                2
              </div>
              <div>
                <div className="fw-bold small xv-text-primary">Prepare it</div>
                <div className="small xv-text-secondary">
                  Click <strong>Prepare Selected Drive…</strong> below. It sets up the
                  Xivig / YUMI multiboot folders &amp; config (Secure Boot support defaults to OFF
                  to avoid <code>0x1A</code> MOK errors) — you&apos;ll confirm first.
                </div>
              </div>
            </div>

            {/* Step 3 */}
            <div className="xv-mb-step">
              <div className="xv-mb-step-num">3</div>
              <div>
                <div className="fw-bold small xv-text-primary">Add distros</div>
                <div className="small xv-text-secondary">
                  Pick one from the 132-distro list below and browse for its ISO, drag &amp; drop
                  ISO files, or queue several at once.
                </div>
              </div>
            </div>
          </div>

          <div className="xv-mb-warn-bar mb-3">
            {selectedDriveInfo ? (
              <>
                Preparing sets up <code>YUMI/</code> folders, <code>Installed.txt</code>, and{" "}
                <code>ventoy/ventoy.json</code> on{" "}
                <strong>
                  Disk {selectedDriveInfo.diskNumber} ({selectedDriveInfo.root.slice(0, 2)})
                </strong>
                . Existing files and Ventoy bootloaders are preserved — nothing changes until you
                confirm.
              </>
            ) : (
              <>
                Plug in a USB flash drive or external SSD/HDD with a drive letter to enable{" "}
                <strong>Prepare Selected Drive…</strong>. Nothing changes until you confirm.
              </>
            )}
          </div>

          <div className="d-flex flex-wrap align-items-center gap-2">
            <button
              type="button"
              className="xv-dt-btn-primary px-4 py-2"
              onClick={() => void handlePrepareSelectedDrive()}
              disabled={busy || !selectedDriveInfo || !isTauriRuntime()}
            >
              Prepare Selected Drive...
            </button>
            <button
              type="button"
              className="xv-dt-btn-soft"
              onClick={() => void handleSecureBootHelp()}
            >
              Secure Boot (0x1A) Help
            </button>
          </div>
        </div>
      )}

      {/* Header matching screenshot: Choose a Distribution */}
      <div className="d-flex flex-wrap align-items-start justify-content-between gap-2">
        <div>
          <h2 className="h5 mb-1 fw-bold xv-text-primary">Choose a Distribution</h2>
          <p className="mb-0 small xv-text-secondary">
            Pick one from the list below, then add its ISO — or drag and drop ISO files onto this
            window.
          </p>
        </div>

        <div className="d-flex flex-column align-items-end gap-2">
          <span className="xv-dt-pill xv-dt-pill--idle">
            {CATALOG.distros.length} distros
          </span>
          <button
            type="button"
            className={`xv-mb-drop-pill ${dragActive ? "xv-mb-drop-pill--active" : ""}`}
            onClick={() => void handlePickImages(selectedDistro)}
            disabled={busy}
          >
            <span>↓</span> Drop ISO files here
          </button>
        </div>
      </div>

      {/* Search bar */}
      <div className="position-relative">
        <input
          type="search"
          className="form-control xv-select ps-4"
          placeholder="Search distros..."
          value={searchQuery}
          onChange={(e) => setSearchQuery(e.target.value)}
          aria-label="Search distributions"
        />
      </div>

      {/* Color-coded Category Filter Pills */}
      <div className="d-flex flex-wrap gap-2">
        <button
          type="button"
          className={`xv-mb-cat-pill ${activeCat === "ALL" ? "xv-mb-cat-pill--active" : ""}`}
          onClick={() => setActiveCat("ALL")}
        >
          All Distros
        </button>
        {categoryEntries.map((cat) => {
          const isActive = activeCat === cat.id;
          return (
            <button
              key={cat.id}
              type="button"
              className={`xv-mb-cat-pill ${isActive ? "xv-mb-cat-pill--active" : ""}`}
              onClick={() => setActiveCat(cat.id)}
            >
              <span
                className="xv-mb-cat-dot"
                style={{ backgroundColor: isActive ? "#ffffff" : cat.color }}
              />
              {cat.label}
            </button>
          );
        })}
      </div>

      {/* Scrollable Distribution Table */}
      <div className="xv-mb-list-wrap">
        <div className="xv-mb-list-head">
          <span>Distribution</span>
          <span>Persistence</span>
          <span className="text-end">Category</span>
        </div>
        <div className="xv-mb-list-scroll" role="listbox" aria-label="Supported distributions">
          {filteredDistros.length === 0 ? (
            <div className="p-4 text-center small xv-text-secondary">
              No distributions match &ldquo;{searchQuery}&rdquo;.
            </div>
          ) : (
            filteredDistros.map((d) => {
              const catMeta = CATALOG.categories[d.cat];
              const isSelected = selectedDistro?.name === d.name && selectedDistro?.cat === d.cat;
              const supportsPersist = d.persist && d.persist !== "NULL";
              return (
                <button
                  key={`${d.cat}-${d.name}`}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  className={`xv-mb-row ${isSelected ? "xv-mb-row--selected" : ""}`}
                  onClick={() => setSelectedDistro(d)}
                >
                  <span className="d-flex align-items-center gap-2 min-w-0">
                    <span
                      className="xv-mb-cat-dot"
                      style={{ backgroundColor: "var(--xv-text-primary)" }}
                    />
                    <span className="text-truncate fw-medium">{d.name}</span>
                  </span>
                  <span className="small xv-text-secondary d-flex align-items-center gap-1">
                    {supportsPersist ? (
                      <>
                        <svg
                          width="13"
                          height="13"
                          viewBox="0 0 24 24"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="2"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                          aria-hidden="true"
                        >
                          <path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2z" />
                          <polyline points="17 21 17 13 7 13 7 21" />
                          <polyline points="7 3 7 8 15 8" />
                        </svg>
                        <span>Persistence</span>
                      </>
                    ) : null}
                  </span>
                  <span className="text-end small fw-medium xv-text-primary">
                    {catMeta?.label ?? d.cat}
                  </span>
                </button>
              );
            })
          )}
        </div>
      </div>

      {/* Bottom Selected Distro Detail Card */}
      <div className={`xv-mb-detail ${selectedDistro ? "xv-mb-detail--active" : ""}`}>
        {selectedDistro ? (
          <div className="d-flex flex-column gap-2">
            <div className="d-flex flex-wrap align-items-center justify-content-between gap-2">
              <div className="d-flex flex-wrap align-items-center gap-2">
                <h3 className="h6 mb-0 fw-bold xv-text-primary">{selectedDistro.name}</h3>
                <span
                  className="xv-dt-pill"
                  style={{
                    backgroundColor: `${CATALOG.categories[selectedDistro.cat]?.color ?? "#64748b"}26`,
                    color: CATALOG.categories[selectedDistro.cat]?.color ?? "#64748b",
                    borderColor: `${CATALOG.categories[selectedDistro.cat]?.color ?? "#64748b"}66`,
                  }}
                >
                  {selectedDistro.cat}
                </span>
                {selectedDistro.persist && selectedDistro.persist !== "NULL" && (
                  <span className="xv-dt-pill xv-dt-pill--info">
                    Persistence ({selectedDistro.persist})
                  </span>
                )}
              </div>
              <button
                type="button"
                className="xv-dt-btn-primary"
                onClick={() => void handlePickImages(selectedDistro)}
                disabled={busy}
              >
                + Select ISO for {selectedDistro.official || selectedDistro.name}
              </button>
            </div>

            <p className="mb-0 small xv-text-secondary">{selectedDistro.description}</p>

            <div className="d-flex flex-wrap align-items-center justify-content-between gap-2 pt-1 border-top">
              <span className="small xv-text-secondary font-monospace">
                Pattern: {selectedDistro.pattern || "*.iso"} · Section: {selectedDistro.section}
              </span>
              <div className="d-flex flex-wrap gap-3 small">
                {selectedDistro.dl && selectedDistro.dl !== "NONE" && (
                  <a
                    href={selectedDistro.dl}
                    target="_blank"
                    rel="noreferrer"
                    className="fw-semibold text-decoration-none"
                  >
                    Official Download ↗
                  </a>
                )}
                {selectedDistro.hp && (
                  <a
                    href={selectedDistro.hp}
                    target="_blank"
                    rel="noreferrer"
                    className="fw-semibold text-decoration-none"
                  >
                    Homepage ↗
                  </a>
                )}
              </div>
            </div>
          </div>
        ) : (
          <div>
            <div className="h6 fw-bold xv-text-primary mb-2">Select a distro above</div>
            <div
              className="rounded"
              style={{
                height: 20,
                backgroundColor: "var(--xv-surface-subtle)",
              }}
            />
          </div>
        )}
      </div>

      {/* Target USB Drive, Queue & Execution Bar */}
      <div className="xv-card p-3">
        <div className="row g-3 align-items-end">
          <div className="col-12 col-md-6">
            <label className="form-label small fw-semibold xv-text-secondary mb-1">
              Target Multiboot Drive (System Drives A–C Blocked)
            </label>
            <div className="d-flex gap-2">
              <select
                className="form-select form-select-sm xv-select"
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
                    {d.diskNumber}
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

          <div className="col-12 col-md-6 d-flex flex-wrap gap-2 justify-content-md-end align-items-center">
            {status && (
              <>
                <span
                  className={`xv-dt-pill ${status.hasYumiDir ? "xv-dt-pill--safe" : "xv-dt-pill--idle"}`}
                >
                  YUMI: {status.hasYumiDir ? "Ready" : "Missing"}
                </span>
                <span
                  className={`xv-dt-pill ${status.hasVentoyJson ? "xv-dt-pill--safe" : "xv-dt-pill--info"}`}
                >
                  ventoy.json: {status.hasVentoyJson ? "OK" : "None"}
                </span>
              </>
            )}
            <button
              type="button"
              className="xv-dt-btn-outline"
              onClick={handleInitLayout}
              disabled={busy || !selectedRoot || !isTauriRuntime()}
            >
              Initialize YUMI Layout
            </button>
            <button
              type="button"
              className="xv-dt-btn-soft"
              onClick={() => void handleSecureBootHelp()}
              title="How to fix UEFI Verification failed: (0x1A) Security Violation"
            >
              Secure Boot (0x1A) Help
            </button>
            <div className="form-check form-switch mb-0">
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
          </div>
        </div>

        <p className="small xv-text-secondary mt-2 mb-0">
          Preserves any existing Ventoy bootloader on the drive and writes{" "}
          <code>YUMI/&lt;Category&gt;/</code>, <code>YUMI/Installed.txt</code>, and{" "}
          <code>ventoy/ventoy.json</code> (interoperable with <code>yumi-py-studio</code>).
        </p>

        {errorMsg && (
          <div className="alert alert-danger py-2 px-3 small mt-3 mb-0">{errorMsg}</div>
        )}

        {/* Queued Images */}
        {queue.length > 0 && (
          <div className="mt-3 pt-3 border-top">
            <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-2">
              <span className="small fw-bold xv-text-primary">
                Queued Images ({queue.length})
              </span>
              <button
                type="button"
                className="xv-dt-btn-primary"
                onClick={handleAddAll}
                disabled={busy || !selectedRoot || !isTauriRuntime()}
              >
                {dryRun ? "Validate Queue" : `Add ${queue.length} to Drive`}
              </button>
            </div>
            <div className="table-responsive">
              <table className="table table-sm align-middle mb-0">
                <tbody>
                  {queue.map((item, idx) => (
                    <tr key={item.sourcePath}>
                      <td className="small">
                        <div className="fw-semibold xv-text-primary">{item.fileName}</div>
                        <div className="xv-text-secondary font-monospace" style={{ fontSize: "0.7rem" }}>
                          {item.distroName ? `${item.distroName} · ` : ""}
                          {item.sourcePath}
                        </div>
                      </td>
                      <td style={{ width: 205 }}>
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
                          {categoryEntries.map((c) => (
                            <option key={c.id} value={c.id}>
                              {c.id} ({c.label})
                            </option>
                          ))}
                        </select>
                      </td>
                      <td className="text-end" style={{ width: 70 }}>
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
          </div>
        )}

        {progress && (
          <div className="mt-3 p-2 rounded border">
            <div className="d-flex justify-content-between small mb-1">
              <span className="fw-semibold xv-text-primary">
                {progress.error
                  ? "Failed"
                  : progress.done
                    ? "Completed"
                    : `File ${progress.fileIndex}/${progress.totalFiles}`}
              </span>
              <span className="font-monospace">{progress.percent.toFixed(0)}%</span>
            </div>
            <div className="progress" style={{ height: 6 }}>
              <div
                className={`progress-bar ${
                  progress.error
                    ? "bg-danger"
                    : progress.done
                      ? "bg-success"
                      : "progress-bar-striped progress-bar-animated"
                }`}
                style={{ width: `${Math.max(2, Math.min(100, progress.percent))}%` }}
              />
            </div>
            <div className="small xv-text-secondary mt-1 font-monospace">{progress.message}</div>
          </div>
        )}

        {lastReport && (
          <div className="mt-3 small">
            <div className="fw-semibold xv-text-primary mb-1">
              Last Batch ({lastReport.dryRun ? "Dry-Run" : "Real"}): {lastReport.addedCount} added,{" "}
              {lastReport.skippedCount} skipped, {lastReport.failedCount} failed
            </div>
            {lastReport.outcomes.map((o) => (
              <div key={`${o.category}-${o.fileName}`} className="d-flex gap-2 align-items-center">
                <span className="font-monospace">{o.fileName}</span>
                <span
                  className={`badge ${
                    !o.ok
                      ? "text-bg-danger"
                      : o.skipped
                        ? "text-bg-secondary"
                        : "text-bg-success"
                  }`}
                >
                  {!o.ok ? "FAILED" : o.skipped ? "SKIPPED" : "OK"}
                </span>
                <span className="xv-text-secondary">{o.message}</span>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* Installed Images Table */}
      <div className="xv-card p-3">
        <div className="d-flex justify-content-between align-items-center mb-2">
          <h3 className="h6 mb-0 fw-bold xv-text-primary">
            Installed Images on {selectedRoot || "Drive"}
          </h3>
          <span className="small xv-text-secondary">
            {status ? `${status.installedCount} images · ${formatBytesGiB(status.totalImageBytes)}` : "Synced with YUMI/Installed.txt"}
          </span>
        </div>

        {!status || status.items.length === 0 ? (
          <div className="small xv-text-secondary text-center py-2">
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
                  <th className="text-end" style={{ width: 90 }}>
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
                          backgroundColor: CATALOG.categories[item.category]?.color ?? "#64748b",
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
                        onClick={() => void handleRemove(item.category, item.fileName)}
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
