import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useState } from "react";
import Swal from "sweetalert2";
import {
  ActivityProgressBar,
  type ActivityBarState,
} from "../../components/ActivityProgressBar";
import { TargetDriveSelect } from "../../components/TargetDriveSelect";
import { WindowsOobeOptionsCard } from "../../components/WindowsOobeOptionsCard";
import {
  DEFAULT_WINDOWS_OOBE_STATE,
  toWindowsOobePayload,
  type WindowsOobeFormState,
} from "../../lib/windowsOobe";
import distroCatalogJson from "../../data/distros.json";
import {
  showDeploySuccessAlert,
  showErrorAlert,
} from "../../lib/alerts";
import { formatBusLabel, formatBytesGiB, formatDiskSerial, isSelectableTarget } from "../../lib/format";
import {
  addMultibootImages,
  checkVentoyStatus,
  formatIpcError,
  initMultibootLayout,
  isTauriRuntime,
  pickAndSaveVentoyExe,
  pickMultibootImages,
  prepareMultibootDrive,
  removeMultibootImage,
  scanMultibootDrive,
} from "../../lib/ipc";
import { playWarningSound } from "../../lib/sound";
import { useAppStore } from "../../stores/appStore";
import type {
  MultibootAddReport,
  MultibootDriveStatus,
  MultibootProgressEvent,
  VentoyBootloaderStatus,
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
  deviceId: string;
  model: string;
  filesystem: string;
  sizeBytes: number;
  usedBytes: number;
  busLabel: string;
  busType: string;
  mediaType: string;
  partitionStyle: string;
  serial: string;
  isReadOnly: boolean;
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

function categoryPillClass(category: string): string {
  const key = category.toLowerCase();
  if (key.includes("system")) return "xv-cat-pill--system";
  if (key.includes("pen") || key.includes("security")) return "xv-cat-pill--pentest";
  if (key.includes("linux") || key.includes("tiny")) return "xv-cat-pill--linux";
  if (key.includes("winpe") || key.includes("pe") || key.includes("vhd")) return "xv-cat-pill--winpe";
  if (key.includes("windows")) return "xv-cat-pill--windows";
  if (key.includes("anti") || key.includes("virus")) return "xv-cat-pill--antivirus";
  return "xv-cat-pill--slate";
}

function normalizeRoot(raw: string): string {
  const m = raw.trim().match(/^([a-zA-Z]):/);
  if (!m) return raw.trim();
  return `${m[1]!.toUpperCase()}:\\`;
}

export function MultibootView() {
  const disks = useAppStore((s) => s.disks);
  const refreshAuditData = useAppStore((s) => s.refreshAuditData);
  const setActiveSection = useAppStore((s) => s.setActiveSection);
  const multibootSubTab = useAppStore((s) => s.multibootSubTab);
  const setMultibootSubTab = useAppStore((s) => s.setMultibootSubTab);

  const mountedDrives = useMemo<MountedDriveOption[]>(() => {
    const out: MountedDriveOption[] = [];
    for (const d of disks) {
      if (!isSelectableTarget(d)) continue;
      for (const p of d.partitions) {
        if (!p.driveLetter) continue;
        // Skip the 32 MiB Ventoy/Xivig EFI boot partition even if a drive letter is assigned.
        const upperLbl = p.label.trim().toUpperCase();
        if (upperLbl.includes("VTOYEFI") || upperLbl.includes("EFI_XIVIG")) continue;
        const root = normalizeRoot(p.driveLetter);
        if (/^[ABC]:\\$/.test(root)) continue;
        const busKind = d.isRemovable ? "Removable" : "Fixed";
        const busLoc = d.isExternal || d.fingerprint.busType === "usb" ? "External" : "Internal";
        out.push({
          root,
          label: p.label || root.slice(0, 2),
          diskNumber: d.fingerprint.diskNumber,
          deviceId: d.fingerprint.deviceId,
          model: d.fingerprint.model,
          filesystem: p.filesystem,
          sizeBytes: p.sizeBytes,
          usedBytes: p.usedBytes ?? 0,
          busLabel: `${busKind} / ${busLoc}`,
          busType: formatBusLabel(d.fingerprint.busType),
          mediaType: d.mediaType.toUpperCase(),
          partitionStyle: d.partitionStyle,
          serial: formatDiskSerial(d.fingerprint.serial),
          isReadOnly: d.isReadOnly,
        });
      }
    }
    return out;
  }, [disks]);

  const categoryEntries = useMemo(() => {
    const list = Object.entries(CATALOG.categories).map(([id, meta]) => ({
      id,
      label: meta.label,
      color: meta.color,
    }));
    const winIdx = list.findIndex((c) => c.id === "Windows-Installers");
    if (winIdx > 0) {
      const [win] = list.splice(winIdx, 1);
      list.unshift(win!);
    }
    const tinyIdx = list.findIndex((c) => c.id === "Tiny-Distros");
    if (tinyIdx > 1) {
      const [tiny] = list.splice(tinyIdx, 1);
      list.splice(1, 0, tiny!);
    }
    return list;
  }, []);

  const [selectedRoot, setSelectedRoot] = useState<string>("");
  const [status, setStatus] = useState<MultibootDriveStatus | null>(null);
  const [ventoyStatus, setVentoyStatus] = useState<VentoyBootloaderStatus | null>(null);
  const refreshDisks = useAppStore((s) => s.refreshDisks);
  const [activityState, setActivityState] = useState<ActivityBarState>("IDLE");
  const [activityText, setActivityText] = useState("Idle");
  const [activityPercent, setActivityPercent] = useState(0);
  const [activitySpeed, setActivitySpeed] = useState<number | null>(null);
  const [activityEta, setActivityEta] = useState<number | null>(null);
  const [activityLog, setActivityLog] = useState<string[]>([]);

  const pushLog = (line: string) => {
    const ts = new Date().toISOString().replace(/\.\d+Z$/, "Z");
    setActivityLog((prev) => [`${ts}  ${line}`, ...prev].slice(0, 60));
  };

  // Distribution browser state (matches screenshot)
  const [searchQuery, setSearchQuery] = useState("");
  const [activeCat, setActiveCat] = useState<string>("Windows-Installers");
  const [selectedDistro, setSelectedDistro] = useState<CatalogDistro | null>(null);
  const [dragActive, setDragActive] = useState(false);

  // Queue & operation state
  const [queue, setQueue] = useState<QueuedImage[]>([]);
  const [dryRun, setDryRun] = useState(false);
  const [oobeState, setOobeState] = useState<WindowsOobeFormState>(
    DEFAULT_WINDOWS_OOBE_STATE
  );
  const [busy, setBusy] = useState(false);
  const setIsDeploying = useAppStore((s) => s.setIsDeploying);

  useEffect(() => {
    setIsDeploying(busy);
    return () => {
      setIsDeploying(false);
    };
  }, [busy, setIsDeploying]);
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
      const p = ev.payload;
      setProgress(p);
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
        pushLog(`[${p.percent.toFixed(0)}%] ${p.message}`);
      }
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
    const drv = mountedDrives.find((d) => d.root === selectedRoot);
    if (drv) {
      void checkVentoyStatus(drv.deviceId)
        .then((vs) => {
          if (active) setVentoyStatus(vs);
        })
        .catch(() => {
          if (active) setVentoyStatus(null);
        });
    } else {
      setVentoyStatus(null);
    }
    return () => {
      active = false;
    };
  }, [selectedRoot, mountedDrives]);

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
    setActivityState("RUNNING");
    setActivityPercent(15);
    setActivityText(`Initializing XIVIG layout on ${selectedRoot}…`);
    pushLog(`[START] init_xivig_layout ${selectedRoot}`);
    try {
      const res = await initMultibootLayout(selectedRoot);
      setStatus(res);
      setActivityState("DONE");
      setActivityPercent(100);
      setActivityText(`XIVIG layout ready on ${res.driveRoot}.`);
      pushLog(`[DONE] XIVIG layout ready on ${res.driveRoot}`);
      void refreshAuditData();
      await showDeploySuccessAlert(
        "XIVIG Multiboot Layout Ready",
        `Prepared XIVIG category folders, ventoy/ventoy.json (existing file preserved), and Installed.txt on ${res.driveRoot}.`
      );
    } catch (err) {
      const msg = formatIpcError(err);
      setErrorMsg(msg);
      setActivityState("ERROR");
      setActivityText(msg);
      pushLog(`[ERROR] init_xivig_layout: ${msg}`);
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
        oobeOptions: toWindowsOobePayload(oobeState),
      });
      setLastReport(report);
      setStatus(report.driveStatus);
      void refreshAuditData();
      if (report.failedCount === 0) {
        if (!dryRun) {
          setQueue([]);
          setOobeState((prev) =>
            prev.localAccountPassword ? { ...prev, localAccountPassword: "" } : prev
          );
        }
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
      text: `Deletes XIVIG\\${category}\\${fileName} from ${selectedRoot} and updates Installed.txt.`,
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
        `Removed XIVIG\\${category}\\${fileName} and updated Installed.txt.`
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
      title: "Fix UEFI Secure Boot Errors",
      html: `
        <div class="xv-swal-subtitle text-start">
          <div class="mb-2 p-2 rounded border" style="background:rgba(239,68,68,0.1);border-color:rgba(239,68,68,0.35)!important;">
            <strong>Red Screen — "Secure Boot Violation / unauthorized changes"</strong>
            <div class="mt-1 small">This happens when the USB uses <code>/NOSB</code> (Secure Boot OFF) while your PC's UEFI BIOS still has Secure Boot <strong>ON</strong>.</div>
            <ul class="mt-1 mb-0 ps-3 small">
              <li><strong>Keep BIOS Secure Boot ON:</strong> Click <strong>Enable Secure Boot (MOK)</strong> in Xivig, then follow the blue-screen enrollment steps below.</li>
              <li><strong>Or keep /NOSB USB:</strong> Enter BIOS (<code>Del</code>/<code>F2</code>/<code>F10</code>) → <em>Boot → Secure Boot</em> → set <strong>OS Type</strong> to <code>Other OS</code> (ASUS) or <code>Disabled</code> (Dell/HP/Lenovo).</li>
            </ul>
          </div>
          <div class="mb-2 p-2 rounded border" style="background:rgba(59,130,246,0.1);border-color:rgba(59,130,246,0.35)!important;">
            <strong>Blue Screen — "(0x1A) Security Violation"</strong>
            <ol class="mt-1 mb-0 ps-3 small">
              <li>Press <strong>OK</strong> to open <strong>MokManager</strong>.</li>
              <li>Select <strong>Enroll key from disk</strong> → <strong>VTOYEFI</strong>.</li>
              <li>Select <code>ENROLL_THIS_KEY_IN_MOKMANAGER.cer</code> → <strong>Continue</strong> → <strong>Yes</strong>.</li>
              <li>Select <strong>Reboot</strong> — one-time step per PC.</li>
            </ol>
          </div>
          <div class="small xv-text-secondary">
            Software on a USB cannot bypass motherboard Secure Boot. Always match the USB mode (<code>/SB</code> vs <code>/NOSB</code>) to your PC's BIOS setting.
          </div>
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

  const handleLocateVentoy = async () => {
    try {
      const picked = await pickAndSaveVentoyExe();
      if (!picked) return;
      const drv = mountedDrives.find((d) => d.root === selectedRoot);
      if (drv) {
        setVentoyStatus(await checkVentoyStatus(drv.deviceId));
      }
      await showDeploySuccessAlert(
        "Ventoy2Disk.exe Linked",
        `Saved bootloader installer path: ${picked}`
      );
    } catch (err) {
      await showErrorAlert("Ventoy Selection Failed", formatIpcError(err));
    }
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
    if (!drive) return;

    const liveVentoy = await checkVentoyStatus(drive.deviceId).catch(() => ventoyStatus);
    if (liveVentoy) setVentoyStatus(liveVentoy);

    if (!liveVentoy?.ventoyExePath) {
      const pick = await Swal.fire({
        icon: "warning",
        iconColor: "#f59e0b",
        title: "Locate Ventoy2Disk.exe to Install Bootloader",
        html: `
          <div class="xv-swal-subtitle text-start">
            Creating folders alone (<code>XIVIG/</code>) does <strong>not</strong> make a USB bootable.
            To install the real <strong>MBR/EFI bootloader &amp; 32 MB boot partition</strong>,
            Xivig invokes the official <code>Ventoy2Disk.exe</code> binary:
            <ol class="mt-2 mb-2 ps-3">
              <li>Download official Ventoy from <a href="https://www.ventoy.net/en/download.html" target="_blank" rel="noreferrer">ventoy.net</a> and extract the zip.</li>
              <li>Click <strong>Locate Ventoy2Disk.exe…</strong> below (saved once for future builds).</li>
            </ol>
          </div>
        `,
        showCancelButton: true,
        confirmButtonText: "Locate Ventoy2Disk.exe…",
        cancelButtonText: "Cancel",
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
      if (pick.isConfirmed) {
        await handleLocateVentoy();
      }
      return;
    }

    const label = `Disk ${drive.diskNumber} (${drive.root.slice(0, 2)}) · ${drive.label}`;
    const alreadyHasBootloader = Boolean(liveVentoy.hasVtoyEfiPartition);

    playWarningSound();
    const confirm = await Swal.fire({
      icon: alreadyHasBootloader ? "question" : "warning",
      iconColor: alreadyHasBootloader ? "#0d6efd" : "#ef4444",
      title: alreadyHasBootloader
        ? `Update Bootloader on ${label}?`
        : `Install Bootloader & Prepare ${label}?`,
      html: `
        <div class="xv-swal-subtitle text-start">
          ${
            alreadyHasBootloader
              ? "Updates the 32 MB boot partition (keeping your ISOs &amp; <code>XIVIG</code> volume label intact) and syncs the <code>XIVIG/</code> layout."
              : "<strong>ERASES ALL DATA on Disk " +
                drive.diskNumber +
                "</strong>, installs the real Ventoy MBR/EFI bootloader, labels the main data partition <code>XIVIG</code> (instead of <code>Ventoy</code>), keeps the 32 MB boot partition as <code>VTOYEFI</code> (required by Ventoy 1.1.19 for UEFI/Secure Boot/updates), and creates the <code>XIVIG/</code> layout."
          }
          <div class="mt-2">
            <label class="form-label small fw-semibold mb-1">Data Partition Filesystem</label>
            <select id="xv-mb-fs-opt" class="form-select form-select-sm" ${alreadyHasBootloader ? "disabled" : ""}>
              <option value="EXFAT" selected>exFAT (recommended for &gt;4 GB ISOs)</option>
              <option value="NTFS">NTFS</option>
              <option value="FAT32">FAT32</option>
            </select>
          </div>
          <div class="form-check mt-2 p-2 rounded border">
            <input id="xv-mb-sb-opt" type="checkbox" class="form-check-input ms-0 me-2" />
            <label class="form-check-label small" for="xv-mb-sb-opt">
              <strong>Support Secure Boot</strong> (OFF by default → passes <code>/NOSB</code> to avoid <code>0x1A</code> MOK errors)
            </label>
          </div>
          <div class="small mt-2 font-monospace text-muted">
            Bootloader: ${liveVentoy.ventoyExePath}
          </div>
        </div>
      `,
      showCancelButton: true,
      reverseButtons: true,
      focusCancel: !alreadyHasBootloader,
      confirmButtonText: alreadyHasBootloader
        ? "Update Bootloader (UAC)"
        : "Erase & Install Bootloader (UAC)",
      cancelButtonText: "Cancel",
      buttonsStyling: false,
      preConfirm: () => {
        const fsEl = document.getElementById("xv-mb-fs-opt") as HTMLSelectElement | null;
        const sbEl = document.getElementById("xv-mb-sb-opt") as HTMLInputElement | null;
        return {
          fsName: fsEl?.value ?? "EXFAT",
          supportSecureBoot: Boolean(sbEl?.checked),
        };
      },
      customClass: {
        popup: "xv-swal-popup",
        title: "xv-swal-title",
        htmlContainer: "xv-swal-body",
        confirmButton: alreadyHasBootloader
          ? "xv-swal-confirm xv-swal-confirm--success"
          : "xv-swal-confirm xv-swal-confirm--danger",
        cancelButton: "xv-swal-cancel",
        actions: "xv-swal-actions",
      },
    });
    if (!confirm.isConfirmed || !confirm.value) return;

    const { fsName, supportSecureBoot } = confirm.value as {
      fsName: string;
      supportSecureBoot: boolean;
    };
    setBusy(true);
    setErrorMsg(null);
    setActivityState("RUNNING");
    setActivityPercent(4);
    setActivityText(`Starting Ventoy bootloader ${alreadyHasBootloader ? "update" : "install"} on Disk ${drive.diskNumber}…`);
    pushLog(`[QUEUED] prepare_multiboot Disk ${drive.diskNumber} (${drive.root}) mode=${alreadyHasBootloader ? "update" : "install"} secureBoot=${supportSecureBoot}`);
    try {
      const report = await prepareMultibootDrive({
        deviceId: drive.deviceId,
        driveRoot: drive.root,
        fsName,
        supportSecureBoot,
        updateOnly: alreadyHasBootloader,
      });
      setStatus(report.driveStatus);
      setVentoyStatus(await checkVentoyStatus(drive.deviceId).catch(() => null));
      setActivityState("DONE");
      setActivityPercent(100);
      setActivityText(report.summary);
      pushLog(`[VERIFIED] ${report.summary}`);
      void refreshDisks();
      void refreshAuditData();
      await showDeploySuccessAlert("Bootloader Installed & Verified", report.summary);
    } catch (err) {
      const msg = formatIpcError(err);
      setErrorMsg(msg);
      setActivityState("ERROR");
      setActivityText(msg);
      pushLog(`[FAILED] prepare_multiboot: ${msg}`);
      await showErrorAlert("Bootloader Installation Failed", msg);
    } finally {
      setBusy(false);
    }
  };

  const handleSetSecureBoot = async (enable: boolean) => {
    const drive = selectedDriveInfo;
    if (!drive) return;
    if (!isTauriRuntime()) {
      await showErrorAlert(
        "Desktop Runtime Required",
        "Updating Secure Boot support requires the Xivig OS Studio desktop app."
      );
      return;
    }

    const liveVentoy = await checkVentoyStatus(drive.deviceId).catch(() => null);
    if (!liveVentoy?.ventoyExePath) {
      const pick = await Swal.fire({
        icon: "info",
        title: "Locate Ventoy2Disk.exe",
        html: `<div class="xv-swal-subtitle">Select the official Ventoy 1.1.19 <code>Ventoy2Disk.exe</code> so Xivig can update the 32 MB boot partition.</div>`,
        showCancelButton: true,
        confirmButtonText: "Locate Ventoy2Disk.exe…",
        cancelButtonText: "Cancel",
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
      if (pick.isConfirmed) {
        await handleLocateVentoy();
      }
      return;
    }

    if (!liveVentoy.hasVtoyEfiPartition) {
      await showErrorAlert(
        "No Ventoy Bootloader Detected",
        `Disk ${drive.diskNumber} (${drive.root.slice(0, 2)}) has no 32 MB multiboot boot partition to update.`
      );
      return;
    }

    const label = `Disk ${drive.diskNumber} (${drive.root.slice(0, 2)}) · ${drive.label}`;
    playWarningSound();
    const confirm = await Swal.fire({
      icon: "question",
      title: enable
        ? `Enable Secure Boot (MOK) on ${label}?`
        : `Remove Secure Boot (/NOSB) on ${label}?`,
      html: `
        <div class="xv-swal-subtitle text-start">
          Runs a non-destructive <strong>Ventoy Update (<code>/U${enable ? "" : " /NOSB"}</code>)</strong> through the verified privileged worker:
          <ul class="mt-2 mb-2 ps-3 small">
            <li>${
              enable
                ? "Installs Ventoy's Microsoft-signed UEFI Shim on the 32 MB boot partition (fixes the <strong>red</strong> ASUS Secure Boot Violation screen)."
                : "Replaces the Secure Boot shim on the 32 MB boot partition with the non-Secure-Boot bootloader."
            }</li>
            <li><strong>Keeps all ISOs, <code>XIVIG/</code> folders, and <code>ventoy.json</code> intact.</strong></li>
            <li>${
              enable
                ? "On first boot with BIOS Secure Boot ON, press OK → <strong>Enroll key from disk</strong> → <code>VTOYEFI</code> → <code>ENROLL_THIS_KEY_IN_MOKMANAGER.cer</code> → Reboot."
                : "<strong>Important:</strong> You MUST turn Secure Boot OFF (<code>Other OS</code> / <code>Disabled</code>) in your PC's UEFI BIOS, or you will get a <strong>red Secure Boot Violation</strong> screen."
            }</li>
          </ul>
        </div>
      `,
      showCancelButton: true,
      reverseButtons: true,
      confirmButtonText: enable ? "Enable Secure Boot (UAC)" : "Remove Secure Boot (UAC)",
      cancelButtonText: "Cancel",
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
    if (!confirm.isConfirmed) return;

    setBusy(true);
    setErrorMsg(null);
    setActivityState("RUNNING");
    setActivityPercent(6);
    setActivityText(
      `${enable ? "Enabling" : "Removing"} Secure Boot (/U${enable ? "" : " /NOSB"}) on Disk ${drive.diskNumber}…`
    );
    pushLog(
      `[QUEUED] set_secure_boot=${enable} Disk ${drive.diskNumber} (${drive.root}) mode=update${enable ? "" : " /NOSB"}`
    );
    try {
      const report = await prepareMultibootDrive({
        deviceId: drive.deviceId,
        driveRoot: drive.root,
        fsName: "EXFAT",
        supportSecureBoot: enable,
        updateOnly: true,
      });
      setStatus(report.driveStatus);
      setVentoyStatus(await checkVentoyStatus(drive.deviceId).catch(() => null));
      setActivityState("DONE");
      setActivityPercent(100);
      setActivityText(
        `Secure Boot ${enable ? "enabled (MOK)" : "removed (/NOSB)"} on Disk ${drive.diskNumber} — ISOs preserved.`
      );
      pushLog(`[VERIFIED] ${report.summary}`);
      void refreshDisks();
      void refreshAuditData();
      await showDeploySuccessAlert(
        enable ? "Secure Boot Support Enabled" : "Secure Boot Support Removed",
        enable
          ? `Updated the 32 MB boot partition on Disk ${drive.diskNumber} with the signed UEFI Shim. All ISOs preserved. Enroll \`ENROLL_THIS_KEY_IN_MOKMANAGER.cer\` once on first boot if prompted.`
          : `Updated the 32 MB boot partition on Disk ${drive.diskNumber} with \`/NOSB\` (Secure Boot OFF). All ISOs preserved. Disable Secure Boot (\`Other OS\` / \`Disabled\`) in your PC BIOS before booting.`
      );
    } catch (err) {
      const msg = formatIpcError(err);
      setErrorMsg(msg);
      setActivityState("ERROR");
      setActivityText(msg);
      pushLog(`[FAILED] set_secure_boot: ${msg}`);
      await showErrorAlert("Failed to Update Secure Boot", msg);
    } finally {
      setBusy(false);
    }
  };

  const selectedDriveInfo = mountedDrives.find((d) => d.root === selectedRoot) ?? null;
  const hasBootloader = Boolean(ventoyStatus?.hasVtoyEfiPartition);
  const needsSetup = !status?.hasXivigDir || !hasBootloader;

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
      {/* Synced Submenu Stepper (mirrors Sidebar collapsible submenu) */}
      <div className="d-flex flex-wrap align-items-center justify-content-between gap-2">
        <div className="xv-segmented" role="tablist" aria-label="Multiboot sections">
          {(
            [
              {
                id: "bootloader" as const,
                label: "Bootloader & Layout",
                done: hasBootloader && Boolean(status?.hasXivigDir),
                count: null as number | null,
              },
              {
                id: "distros" as const,
                label: "Choose a Distribution",
                done: Boolean(selectedDistro || queue.length > 0 || (status?.installedCount ?? 0) > 0),
                count: null as number | null,
              },
              {
                id: "browse" as const,
                label: "Queue & Add ISOs",
                done: Boolean(lastReport && lastReport.addedCount > 0 && queue.length === 0),
                count: queue.length,
              },
              {
                id: "installed" as const,
                label: "Installed ISOs",
                done: (status?.installedCount ?? 0) > 0,
                count: status?.installedCount ?? 0,
              },
            ]
          ).map((step, idx, arr) => {
            const active = multibootSubTab === step.id;
            return (
              <div key={step.id} className="d-inline-flex align-items-center">
                <button
                  type="button"
                  role="tab"
                  aria-selected={active}
                  className={`xv-segmented-btn ${active ? "xv-segmented-btn--active-safe" : ""}`}
                  onClick={() => setMultibootSubTab(step.id)}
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

      {/* Drive Details Spec Card (left) + GET STARTED Onboarding Card (right) */}
      {multibootSubTab === "bootloader" && (selectedDriveInfo || needsSetup) && (
        <div className="row g-3 align-items-start">
          {selectedDriveInfo && (() => {
            const usedGb = selectedDriveInfo.usedBytes / 1024 ** 3;
            const totalGb = selectedDriveInfo.sizeBytes / 1024 ** 3;
            const usedPct =
              selectedDriveInfo.sizeBytes > 0
                ? Math.min(100, Math.max(0, (selectedDriveInfo.usedBytes / selectedDriveInfo.sizeBytes) * 100))
                : 0;
            const preparedStatus =
              hasBootloader && status?.hasXivigDir
                ? { label: "Prepared (XIVIG Multiboot)", tone: "var(--xv-success-bright)" }
                : hasBootloader
                  ? { label: "Bootloader ready", tone: "var(--xv-accent-bright)" }
                  : { label: "Not prepared", tone: "var(--xv-text-primary)" };
            return (
              <div className={needsSetup ? "col-12 col-lg-5" : "col-12"}>
                <div className="xv-drive-spec-card h-100 d-flex flex-column">
                  <div className="d-flex flex-column gap-2 pb-2 mb-1" style={{ borderBottom: "1px solid var(--xv-border-subtle)" }}>
                    <div className="d-flex align-items-center justify-content-between gap-2">
                      <span className="xv-section-label mb-0 text-nowrap">Drive Summary</span>
                      <span className="small font-monospace xv-text-muted text-nowrap">
                        {selectedDriveInfo.root.slice(0, 2)} · Disk {selectedDriveInfo.diskNumber}
                      </span>
                    </div>
                    <div className="d-flex flex-wrap align-items-center gap-1">
                      <span className={`xv-dt-pill ${hasBootloader ? "xv-dt-pill--safe" : "xv-dt-pill--danger"}`}>
                        Boot: {hasBootloader ? "Ready" : "Missing"}
                      </span>
                      <span className={`xv-dt-pill ${status?.hasXivigDir ? "xv-dt-pill--safe" : "xv-dt-pill--idle"}`}>
                        XIVIG: {status?.hasXivigDir ? "Ready" : "None"}
                      </span>
                      <span className={`xv-dt-pill ${status?.hasVentoyJson ? "xv-dt-pill--safe" : "xv-dt-pill--idle"}`}>
                        Config: {status?.hasVentoyJson ? "OK" : "None"}
                      </span>
                    </div>
                  </div>
                  <div className={needsSetup ? "d-flex flex-column gap-1" : "row g-2"}>
                    <div className={needsSetup ? "d-flex flex-column gap-1" : "col-12 col-md-6 d-flex flex-column gap-1"}>
                      <div className="xv-drive-spec-row">
                        <span className="xv-drive-spec-key">Model</span>
                        <span className="xv-drive-spec-val fw-semibold">{selectedDriveInfo.model}</span>
                      </div>
                      <div className="xv-drive-spec-row">
                        <span className="xv-drive-spec-key">Bus</span>
                        <span className="xv-drive-spec-val">{selectedDriveInfo.busLabel}</span>
                      </div>
                      <div className="xv-drive-spec-row">
                        <span className="xv-drive-spec-key">Label</span>
                        <span className="xv-drive-spec-val">
                          {selectedDriveInfo.label} ({selectedDriveInfo.root.slice(0, 2)})
                        </span>
                      </div>
                      <div className="xv-drive-spec-row">
                        <span className="xv-drive-spec-key">Filesystem</span>
                        <span className="xv-drive-spec-val fw-bold" style={{ color: "var(--xv-success-bright)" }}>
                          {selectedDriveInfo.filesystem}
                        </span>
                      </div>
                    </div>
                    <div className={needsSetup ? "d-flex flex-column gap-1" : "col-12 col-md-6 d-flex flex-column gap-1"}>
                      <div className="xv-drive-spec-row">
                        <span className="xv-drive-spec-key">Size</span>
                        <span className="xv-drive-spec-val font-monospace">
                          {usedGb.toFixed(1)} / {totalGb.toFixed(1)} GB
                        </span>
                      </div>
                      <div className="xv-drive-spec-row">
                        <span className="xv-drive-spec-key">Protection</span>
                        <span
                          className="xv-drive-spec-val fw-bold"
                          style={{
                            color: selectedDriveInfo.isReadOnly ? "var(--xv-danger)" : "var(--xv-success-bright)",
                          }}
                        >
                          {selectedDriveInfo.isReadOnly ? "Read-Only" : "Writable (guarded)"}
                        </span>
                      </div>
                      <div className="xv-drive-spec-row">
                        <span className="xv-drive-spec-key">Status</span>
                        <span className="xv-drive-spec-val fw-bold" style={{ color: preparedStatus.tone }}>
                          {preparedStatus.label}
                        </span>
                      </div>
                    </div>
                  </div>

                  <div className="mt-2 pt-2" style={{ borderTop: "1px solid var(--xv-border-subtle)" }}>
                    <div className="d-flex justify-content-between align-items-center small mb-1">
                      <span className="xv-text-secondary">Space used</span>
                      <span className="font-monospace fw-semibold xv-text-primary">
                        {usedPct.toFixed(1)}%
                      </span>
                    </div>
                    <div className="xv-meter" style={{ height: 7 }}>
                      <div
                        className="xv-meter-fill"
                        style={{
                          width: `${usedPct}%`,
                          background: "linear-gradient(90deg, var(--xv-accent), var(--xv-cyan))",
                        }}
                      />
                    </div>
                  </div>
                </div>
              </div>
            );
          })()}

          {needsSetup && (
            <div className={selectedDriveInfo ? "col-12 col-lg-7" : "col-12"}>
              <div className="xv-mb-onboard h-100 d-flex flex-column">
                <div className="d-flex flex-wrap align-items-center gap-2 mb-2">
                  <span className="xv-dt-pill xv-dt-pill--info">GET STARTED</span>
                  <h2 className="h6 fw-bold xv-text-primary mb-0">
                    {selectedDriveInfo
                      ? "Drive not set up for XIVIG MULTIBOOT"
                      : "Choose a USB drive to get started"}
                  </h2>
                </div>

                <div className="d-flex flex-column gap-1 mb-2">
                  {/* Step 1 */}
                  <div className="xv-mb-step">
                    <div
                      className={`xv-mb-step-num ${
                        selectedDriveInfo ? "xv-mb-step-num--done" : "xv-mb-step-num--active"
                      }`}
                    >
                      {selectedDriveInfo ? "✓" : "1"}
                    </div>
                    <div className="flex-grow-1 min-w-0 d-flex flex-wrap align-items-center gap-2">
                      <span className="fw-bold small xv-text-primary text-nowrap">
                        Choose drive
                      </span>
                      <select
                        className="form-select form-select-sm xv-select flex-grow-1"
                        style={{ minWidth: 200, maxWidth: 420 }}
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
                    <div className="small xv-text-secondary">
                      <strong className="xv-text-primary">Prepare it:</strong> Click{" "}
                      <strong>Prepare Selected Drive…</strong> to install Ventoy (<code>/NOSB</code>{" "}
                      default) &amp; XIVIG folders after confirmation.
                    </div>
                  </div>

                  {/* Step 3 */}
                  <div className="xv-mb-step">
                    <div className="xv-mb-step-num">3</div>
                    <div className="small xv-text-secondary">
                      <strong className="xv-text-primary">Add distros:</strong> Pick from the
                      132-distro list or drag &amp; drop ISO files onto the drive.
                    </div>
                  </div>
                </div>

                <div className="xv-mb-warn-bar mb-2">
                  {selectedDriveInfo ? (
                    hasBootloader ? (
                      <>
                        Bootloader ready on{" "}
                        <strong>
                          Disk {selectedDriveInfo.diskNumber} ({selectedDriveInfo.root.slice(0, 2)})
                        </strong>
                        . Click <strong>Prepare Selected Drive…</strong> to add <code>XIVIG/</code>{" "}
                        folders (ISOs preserved).
                      </>
                    ) : (
                      <>
                        <strong>Multiboot bootloader missing</strong> on{" "}
                        <strong>
                          Disk {selectedDriveInfo.diskNumber} ({selectedDriveInfo.root.slice(0, 2)})
                        </strong>
                        . Installs the verified bootloader, labels the drive <strong>XIVIG</strong>, and{" "}
                        <strong>erases all data</strong> — back up first.
                      </>
                    )
                  ) : (
                    <>
                      Plug in a USB drive with a drive letter to enable{" "}
                      <strong>Prepare Selected Drive…</strong> (system drives A–C blocked).
                    </>
            )}
          </div>

          <div className="d-flex flex-wrap align-items-center justify-content-center gap-2">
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
              className="xv-dt-btn-outline"
              onClick={() => void handleLocateVentoy()}
              disabled={busy || !isTauriRuntime()}
            >
              {ventoyStatus?.ventoyExePath ? "Change Ventoy2Disk.exe…" : "Locate Ventoy2Disk.exe…"}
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
            </div>
          )}
        </div>
      )}

      {/* Header matching screenshot: Choose a Distribution */}
      {multibootSubTab === "distros" && (
      <>
      <div className="d-flex flex-wrap align-items-start justify-content-between gap-2">
        <div>
          <div
            className="fw-bold font-monospace mb-1"
            style={{
              fontSize: "0.72rem",
              letterSpacing: "0.1em",
              color: "var(--xv-accent-bright)",
            }}
          >
            XIVIG MULTIBOOT INSTALLER
          </div>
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

      {/* Color-coded Category Filter Pills (Windows first, All Distros last) */}
      <div className="d-flex flex-wrap gap-2">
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
        <button
          type="button"
          className={`xv-mb-cat-pill ${activeCat === "ALL" ? "xv-mb-cat-pill--active" : ""}`}
          onClick={() => setActiveCat("ALL")}
        >
          All Distros
        </button>
      </div>

      {/* Scrollable Distribution Table */}
      <div className="xv-mb-list-wrap">
        <div className="xv-mb-list-head">
          <span>Distribution</span>
          <span className="text-center">Persistence</span>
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
              const catColor = catMeta?.color ?? "#64748b";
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
                      style={{
                        backgroundColor: catColor,
                        boxShadow: `0 0 0 3px color-mix(in srgb, ${catColor} 20%, transparent)`,
                      }}
                    />
                    <span className="text-truncate fw-semibold">{d.name}</span>
                  </span>
                  <span className="xv-mb-persist-cell">
                    {supportsPersist ? (
                      <span className="xv-mb-persist-pill">
                        <svg
                          width="12"
                          height="12"
                          viewBox="0 0 24 24"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="2.1"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                          aria-hidden="true"
                        >
                          <path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2z" />
                          <polyline points="17 21 17 13 7 13 7 21" />
                          <polyline points="7 3 7 8 15 8" />
                        </svg>
                        <span>Supported</span>
                      </span>
                    ) : (
                      <span className="xv-mb-persist-none">—</span>
                    )}
                  </span>
                  <span className="text-end">
                    <span className={`xv-cat-pill ${categoryPillClass(d.cat)}`}>
                      <span className="xv-cat-pill-dot" />
                      {catMeta?.label ?? d.cat}
                    </span>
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
      </>
      )}

      {/* Target USB Drive, Queue & Execution Bar */}
      {(multibootSubTab === "browse" || multibootSubTab === "bootloader") && (
      <div className="xv-card p-2 px-3">
        <div className="row g-2 align-items-end">
          <div className="col-12">
            <label className="form-label small fw-semibold xv-text-secondary mb-1">
              Target Multiboot Drive (System Drives A–C Blocked)
            </label>
            <div className="d-flex flex-wrap align-items-center gap-2">
              <TargetDriveSelect
                options={mountedDrives.map((d) => ({
                  value: d.root,
                  root: d.root,
                  label: d.label,
                  sizeText: formatBytesGiB(d.sizeBytes),
                  freeText:
                    d.usedBytes > 0 && d.usedBytes <= d.sizeBytes
                      ? formatBytesGiB(d.sizeBytes - d.usedBytes)
                      : undefined,
                  freePercent:
                    d.sizeBytes > 0 && d.usedBytes >= 0 && d.usedBytes <= d.sizeBytes
                      ? Math.round(((d.sizeBytes - d.usedBytes) / d.sizeBytes) * 100)
                      : undefined,
                  filesystem: d.filesystem,
                  diskNumber: d.diskNumber,
                  model: d.model,
                  busText: d.busType,
                  mediaText: d.mediaType,
                  partitionStyle: d.partitionStyle,
                  serial: d.serial,
                  isReadOnly: d.isReadOnly,
                }))}
                value={selectedRoot}
                onChange={setSelectedRoot}
                disabled={busy}
                ariaLabel="Target Multiboot Drive"
              />
              <button
                type="button"
                className="btn btn-sm btn-outline-secondary xv-dp-rescan-btn"
                onClick={handleScan}
                disabled={busy || !selectedRoot || !isTauriRuntime()}
              >
                <svg
                  width="13"
                  height="13"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2.1"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  aria-hidden="true"
                >
                  <path d="M21 12a9 9 0 1 1-2.64-6.36L21 8" />
                  <path d="M21 3v5h-5" />
                </svg>
                <span>Rescan</span>
              </button>
            </div>
          </div>

          <div className="col-12 d-flex flex-wrap align-items-center justify-content-between gap-2 pt-1">
            <div className="d-flex flex-wrap align-items-center gap-2">
              <button
                type="button"
                className="xv-dt-btn-outline text-nowrap"
                onClick={handleInitLayout}
                disabled={busy || !selectedRoot || !isTauriRuntime()}
              >
                Init XIVIG Folders Only
              </button>
              {ventoyStatus?.hasVtoyEfiPartition && (
                <>
                  <button
                    type="button"
                    className="xv-dt-btn-outline text-nowrap"
                    onClick={() => void handleSetSecureBoot(true)}
                    disabled={busy || !selectedDriveInfo || !isTauriRuntime()}
                    title="Re-enables Ventoy's signed UEFI Shim (fixes red Secure Boot Violation when BIOS Secure Boot is ON)"
                  >
                    Enable Secure Boot (MOK)
                  </button>
                  <button
                    type="button"
                    className="xv-dt-btn-outline text-nowrap"
                    onClick={() => void handleSetSecureBoot(false)}
                    disabled={busy || !selectedDriveInfo || !isTauriRuntime()}
                    title="Updates the 32 MB boot partition with /NOSB (requires disabling Secure Boot in PC BIOS)"
                  >
                    Remove Secure Boot (/NOSB)
                  </button>
                </>
              )}
              <button
                type="button"
                className="xv-dt-btn-soft text-nowrap"
                onClick={() => void handleSecureBootHelp()}
                title="How to fix UEFI Verification failed: (0x1A) Security Violation"
              >
                Secure Boot (0x1A) Help
              </button>
            </div>
            <div className="form-check form-switch mb-0 text-nowrap">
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
          <code>XIVIG/&lt;Category&gt;/</code>, <code>XIVIG/Installed.txt</code>, and{" "}
          <code>ventoy/ventoy.json</code>.
        </p>

        {errorMsg && (
          <div className="alert alert-danger py-2 px-3 small mt-3 mb-0">{errorMsg}</div>
        )}

        {/* Queued Images */}
        {queue.length > 0 && (
          <div className="mt-3 pt-3 border-top">
            <div className="mb-2">
              <WindowsOobeOptionsCard
                idPrefix="mb"
                value={oobeState}
                onChange={setOobeState}
                disabled={busy}
                mode="multiboot"
              />
            </div>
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

        {progress && (() => {
          const isErr = Boolean(progress.error);
          const isDone = Boolean(progress.done && !isErr);
          const clamped = Math.max(2, Math.min(100, progress.percent));
          const bytesMatch = /\(([^)]+\/[^)]+)\)/.exec(progress.message);
          const speedMatch = /([0-9]+(?:\.[0-9]+)?\s*MB\/s)/i.exec(progress.message);
          const etaMatch = /ETA\s+([0-9]+m\s*[0-9]+s|[0-9]+s|[0-9]+:[0-9]+)/i.exec(progress.message);
          const destMatch = /→\s*(.+)$/.exec(progress.message);
          const hasChips = Boolean(bytesMatch || speedMatch || etaMatch);
          return (
            <div
              className={`xv-transfer-card mt-3 ${
                isErr ? "xv-transfer-card--error" : isDone ? "xv-transfer-card--done" : ""
              }`}
            >
              <div className="d-flex flex-wrap align-items-center justify-content-between gap-2 mb-2">
                <div className="d-flex align-items-center gap-2 min-w-0">
                  <span
                    className={`xv-elite-dot ${
                      isErr
                        ? "xv-elite-dot--error"
                        : isDone
                          ? "xv-elite-dot--done"
                          : "xv-elite-dot--running"
                    }`}
                    aria-hidden="true"
                  />
                  <span
                    className={`xv-dt-pill flex-shrink-0 ${
                      isErr
                        ? "xv-dt-pill--danger"
                        : isDone
                          ? "xv-dt-pill--safe"
                          : "xv-dt-pill--info"
                    }`}
                  >
                    {isErr
                      ? "Failed"
                      : isDone
                        ? "Completed"
                        : `File ${progress.fileIndex}/${progress.totalFiles}`}
                  </span>
                  <span
                    className="small fw-semibold xv-text-primary text-truncate"
                    title={progress.fileName}
                  >
                    {progress.fileName}
                  </span>
                </div>
                <span
                  className={`xv-elite-pct flex-shrink-0 ${
                    isErr ? "xv-elite-pct--error" : isDone ? "xv-elite-pct--done" : ""
                  }`}
                >
                  {progress.percent.toFixed(0)}%
                </span>
              </div>

              <div className="xv-elite-track">
                <div
                  className={`xv-elite-fill ${
                    isErr
                      ? "xv-elite-fill--error"
                      : isDone
                        ? "xv-elite-fill--done"
                        : "xv-elite-fill--running"
                  }`}
                  style={{ width: `${clamped}%` }}
                />
              </div>

              <div className="d-flex flex-wrap align-items-center justify-content-between gap-2 mt-2">
                <div className="d-flex flex-wrap align-items-center gap-1">
                  {bytesMatch?.[1] && (
                    <span className="xv-tele-chip">{bytesMatch[1].trim()}</span>
                  )}
                  {speedMatch?.[1] && (
                    <span className="xv-tele-chip xv-tele-chip--accent">
                      {speedMatch[1].trim()}
                    </span>
                  )}
                  {etaMatch?.[1] && (
                    <span className="xv-tele-chip">ETA {etaMatch[1].trim()}</span>
                  )}
                  {!hasChips && (
                    <span className="small xv-text-secondary font-monospace">
                      {progress.message}
                    </span>
                  )}
                </div>
                {destMatch?.[1] && (
                  <span
                    className="small font-monospace xv-text-secondary text-truncate"
                    style={{ maxWidth: 280, fontSize: "0.72rem" }}
                    title={destMatch[1].trim()}
                  >
                    → {destMatch[1].trim()}
                  </span>
                )}
              </div>
            </div>
          );
        })()}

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
                  className={`xv-dt-pill ${
                    !o.ok
                      ? "xv-dt-pill--danger"
                      : o.skipped
                        ? "xv-dt-pill--idle"
                        : "xv-dt-pill--safe"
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

      )}

      {/* Installed Images Table */}
      {multibootSubTab === "installed" && (
      <div className="xv-card p-3">
        <div className="d-flex justify-content-between align-items-center mb-2">
          <h3 className="h6 mb-0 fw-bold xv-text-primary">
            Installed Images on {selectedRoot || "Drive"}
          </h3>
          <span className="small xv-text-secondary">
            {status ? `${status.installedCount} images · ${formatBytesGiB(status.totalImageBytes)}` : "Synced with XIVIG/Installed.txt"}
          </span>
        </div>

        {!status || status.items.length === 0 ? (
          <div className="small xv-text-secondary text-center py-2">
            {isTauriRuntime()
              ? "No bootable images found in XIVIG/<Category>/ on the selected drive."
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
                      <span className={`xv-cat-pill ${categoryPillClass(item.category)}`}>
                        <span className="xv-cat-pill-dot" aria-hidden="true" />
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
      )}

      {/* Real-Time Activity & Progress Bar */}
      <ActivityProgressBar
        state={activityState}
        text={activityText}
        percent={activityPercent}
        speedMbps={activitySpeed}
        etaSeconds={activityEta}
        logLines={activityLog}
        onDiagnostics={() => setActiveSection("recovery")}
      />
    </div>
  );
}
