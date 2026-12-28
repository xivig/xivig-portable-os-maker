import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useState } from "react";
import packageJson from "../../../package.json";
import { DeploymentProgressCard } from "../../components/DeploymentProgressCard";
import { WindowsOobeOptionsCard } from "../../components/WindowsOobeOptionsCard";
import {
  DEFAULT_WINDOWS_OOBE_STATE,
  toWindowsOobePayload,
  type WindowsOobeFormState,
} from "../../lib/windowsOobe";
import { formatExecutionNote } from "../../lib/noteFormatter";
import {
  confirmRealDeployAlert,
  showDeploySuccessAlert,
  showErrorAlert,
} from "../../lib/alerts";
import {
  formatBusLabel,
  formatBytesGiB,
  formatDiskSerial,
  isSelectableTarget,
} from "../../lib/format";
import {
  buildSimulatedPlan,
  cancelActiveJob,
  formatIpcError,
  inspectIsoFile,
  isTauriRuntime,
  issueDestructiveApproval,
  pickIsoFile,
  runLinuxDryRun,
  runWindowsDryRun,
  runWindowsReal,
} from "../../lib/ipc";
import {
  DEPLOYMENT_WORKFLOW_STEPS,
  useAppStore,
} from "../../stores/appStore";
import type {
  DeploymentProgressEvent,
  DryRunExecutionReport,
  InstallMethod,
  PartitionInfo,
} from "../../types";

const METHOD_OPTIONS: {
  id: InstallMethod;
  title: string;
  description: string;
  destructive: boolean;
}[] = [
  {
    id: "single_boot",
    title: "Single Boot",
    description:
      "Deploy a conventional OS as the sole operating system on the selected target disk.",
    destructive: true,
  },
  {
    id: "dual_boot",
    title: "Dual Boot",
    description:
      "Install alongside an existing operating system using validated free space.",
    destructive: false,
  },
  {
    id: "manual_partition",
    title: "Manual Partition",
    description:
      "Inspect and configure EFI, MSR, OS, and recovery partitions before approval.",
    destructive: false,
  },
];

function formatPlanDisplayText(text: string): string {
  return text.replace(/\\\\\.\\PHYSICALDRIVE(\d+)/gi, "Disk $1");
}

function partitionColor(role: PartitionInfo["role"]): string {
  switch (role) {
    case "efi":
      return "#f59e0b";
    case "msr":
      return "#6366f1";
    case "os":
      return "#22c55e";
    case "recovery":
      return "#3b82f6";
    case "data":
      return "#14b8a6";
    case "swap":
      return "#a855f7";
    case "unallocated":
      return "#475569";
  }
}

export function DeployView() {
  const {
    disks,
    images,
    localImagePaths,
    mountedIsoPaths,
    telemetry,
    selectedDeviceId,
    selectedImageId,
    selectedEditionIndex,
    selectedPartitionId,
    installMethod,
    planApproved,
    isScanningDisks,
    lastScanError,
    refreshDisks,
    setIsDeploying,
    setSelectedDeviceId,
    setSelectedImageId,
    addLocalImage,
    setSelectedEditionIndex,
    setSelectedPartitionId,
    setInstallMethod,
    setPlanApproved,
    refreshAuditData,
  } = useAppStore();

  const [dryRunMode, setDryRunMode] = useState(true);
  const [compactOs, setCompactOs] = useState(false);
  const [oobeState, setOobeState] = useState<WindowsOobeFormState>(
    DEFAULT_WINDOWS_OOBE_STATE
  );
  const [expectedSha256, setExpectedSha256] = useState("");
  const [typedConfirm, setTypedConfirm] = useState("");
  const [externalAck, setExternalAck] = useState(false);
  const [isoBusy, setIsoBusy] = useState(false);
  const [execBusy, setExecBusy] = useState(false);
  const [liveProgress, setLiveProgress] = useState<DeploymentProgressEvent | null>(null);
  const [scriptCopied, setScriptCopied] = useState(false);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<DeploymentProgressEvent>("deployment-progress", (event) => {
      if (!disposed) {
        setLiveProgress(event.payload);
      }
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const selectedDisk =
    disks.find((d) => d.fingerprint.deviceId === selectedDeviceId) ??
    disks[1] ??
    disks[0];
  const selectedImage =
    images.find((img) => img.id === selectedImageId) ?? images[0];

  const plan = useMemo(
    () =>
      selectedDisk && selectedImage
        ? buildSimulatedPlan(
            selectedImage,
            selectedEditionIndex,
            selectedDisk,
            installMethod
          )
        : null,
    [selectedImage, selectedEditionIndex, selectedDisk, installMethod]
  );

  const beforeMatch = plan?.beforePartitions.find((p) => p.id === selectedPartitionId);
  const afterMatch = plan?.afterPartitions.find((p) => p.id === selectedPartitionId);
  const selectedPartition =
    afterMatch ??
    beforeMatch ??
    plan?.afterPartitions[0] ??
    plan?.beforePartitions[0];
  const selectedPartitionSource: "before" | "after" = afterMatch
    ? "after"
    : beforeMatch
      ? "before"
      : plan?.afterPartitions.length
        ? "after"
        : "before";

  const [dryRunReport, setDryRunReport] = useState<DryRunExecutionReport | null>(null);
  const [dryRunError, setDryRunError] = useState<string | null>(null);

  useEffect(() => {
    setDryRunReport(null);
    setDryRunError(null);
  }, [plan?.planId, installMethod]);

  const handleBrowseIso = async () => {
    setDryRunError(null);
    if (!isTauriRuntime()) {
      setDryRunError("Launch the desktop executable to select a local ISO/WIM file.");
      return;
    }
    setIsoBusy(true);
    try {
      const picked = await pickIsoFile();
      if (!picked) return;
      const result = await inspectIsoFile(picked);
      addLocalImage(
        result.metadata,
        result.sourceImagePath,
        result.mountedIsoPath
      );
    } catch (err) {
      setDryRunError(formatIpcError(err));
    } finally {
      setIsoBusy(false);
    }
  };

  if (!selectedDisk || !selectedImage || !plan) {
    if (!isTauriRuntime()) {
      return (
        <div className="xv-panel d-flex flex-column gap-2">
          <div className="xv-eyebrow">Deployment Studio</div>
          <h1 className="xv-page-title mb-1">OS Deployment Planner</h1>
          <p className="small xv-text-secondary mb-0">
            This page requires the native desktop runtime to inspect physical disks and local
            ISO/WIM media. Launch <code>Xivig-OS-Studio-{packageJson.version}.exe</code> (or run{" "}
            <code>pnpm tauri dev</code>) instead of opening the frontend in a browser.
          </p>
        </div>
      );
    }

    return (
      <div className="d-flex flex-column gap-3">
        <div>
          <div className="xv-eyebrow">Deployment Studio</div>
          <h1 className="xv-page-title">OS Deployment Planner</h1>
          <p className="small xv-text-secondary mb-0 mt-1">
            Production builds do not ship simulated demo images. Select a real local Windows
            installation image and target disk to build a deployment plan.
          </p>
        </div>

        <div className="xv-panel d-flex flex-column gap-3">
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <div className="xv-section-label mb-0">
              {!selectedDisk
                ? "Step 1 — Scanning Physical Storage"
                : "Step 1 — Select Installation Image"}
            </div>
            <span className={`xv-badge ${selectedDisk ? "xv-badge--safe" : "xv-badge--warn"}`}>
              {isScanningDisks
                ? "Scanning…"
                : `${disks.length} physical disk${disks.length === 1 ? "" : "s"} detected`}
            </span>
          </div>

          <p className="small xv-text-secondary mb-0">
            {!selectedDisk
              ? "No physical disks have been loaded yet. Click Rescan Disks to retry the read-only Windows storage query."
              : "Live physical disks are ready. Choose a local .iso, .wim, .esd, or .swm image to inspect editions, check compatibility, and generate the exact GPT deployment plan."}
          </p>

          {lastScanError && (
            <div
              className="small p-2 px-3 rounded-3"
              role="alert"
              style={{
                backgroundColor: "rgba(239, 68, 68, 0.12)",
                border: "1px solid rgba(239, 68, 68, 0.4)",
                color: "var(--xv-text-primary)",
              }}
            >
              <strong>Storage scan error:</strong> {lastScanError}
            </div>
          )}

          {dryRunError && (
            <div
              className="small p-2 px-3 rounded-3"
              role="alert"
              style={{
                backgroundColor: "rgba(239, 68, 68, 0.12)",
                border: "1px solid rgba(239, 68, 68, 0.4)",
                color: "var(--xv-text-primary)",
              }}
            >
              {dryRunError}
            </div>
          )}

          <div className="d-flex flex-wrap gap-2">
            <button
              type="button"
              className="btn btn-sm xv-btn-primary-glow"
              disabled={isoBusy}
              onClick={() => void handleBrowseIso()}
            >
              {isoBusy ? "Inspecting Image…" : "Select Local ISO / WIM / ESD / SWM…"}
            </button>
            <button
              type="button"
              className="btn btn-sm xv-btn-ghost"
              disabled={isScanningDisks}
              onClick={() => void refreshDisks()}
            >
              {isScanningDisks ? "Scanning Disks…" : "Rescan Disks"}
            </button>
          </div>
        </div>
      </div>
    );
  }

  const localSourcePath = localImagePaths[selectedImage.id];
  const expectedPhrase = `ERASE DISK ${selectedDisk.fingerprint.diskNumber}`;
  const isRealReady =
    Boolean(localSourcePath) &&
    typedConfirm.trim() === expectedPhrase &&
    (!plan.requiresExternalCaveatAck || externalAck);

  const handleRunDryRun = async () => {
    setDryRunError(null);
    setExecBusy(true);
    if (!dryRunMode) {
      setIsDeploying(true);
    }
    setLiveProgress({
      jobId: plan.planId,
      stage: "revalidate-disk-identity",
      stageLabel: "Starting Pipeline…",
      percent: 2,
      activeProgram: dryRunMode ? "simulator" : "security-guard",
      message: `Preparing ${dryRunMode ? "dry-run" : "real"} execution for ${selectedDisk.fingerprint.model}…`,
      elapsedSeconds: 0,
      done: false,
      error: null,
    });
    try {
      if (!dryRunMode && selectedImage.osFamily === "windows") {
        if (!localSourcePath) {
          throw new Error("Select a real local ISO/WIM/ESD file before Real Execution.");
        }
        const confirmed = await confirmRealDeployAlert({
          disk: selectedDisk,
          image: selectedImage,
          editionName: plan.editionName,
          sourcePath: localSourcePath,
          expectedSha256,
        });
        if (!confirmed) {
          setLiveProgress(null);
          return;
        }
        const issued = await issueDestructiveApproval({
          planRequest: {
            kind: "windows-deploy",
            local_image: selectedImage,
            edition_index: selectedEditionIndex,
            device_id: selectedDisk.fingerprint.deviceId,
            install_method: installMethod,
          },
          typedConfirmation: typedConfirm,
          externalCaveatAck: externalAck,
        });
        const report = await runWindowsReal({
          localImage: selectedImage,
          sourceImagePath: localSourcePath,
          expectedSha256: expectedSha256.trim() || null,
          mountedIsoPath: mountedIsoPaths[selectedImage.id] ?? null,
          editionIndex: selectedEditionIndex,
          deviceId: selectedDisk.fingerprint.deviceId,
          installMethod,
          typedConfirmation: typedConfirm,
          approvalId: issued.approvalId,
          compactOs,
          oobeOptions: toWindowsOobePayload(oobeState),
        });
        setDryRunReport(report);
        setOobeState((prev) =>
          prev.localAccountPassword ? { ...prev, localAccountPassword: "" } : prev
        );
        void refreshAuditData();
        void showDeploySuccessAlert(
          "Windows Deployment Completed",
          `Successfully deployed ${plan.editionName} onto Disk ${selectedDisk.fingerprint.diskNumber} (${selectedDisk.fingerprint.model}).`
        );
      } else {
        const fn =
          selectedImage.osFamily === "linux" ? runLinuxDryRun : runWindowsDryRun;
        const report = await fn({
          image: selectedImage,
          editionIndex: selectedEditionIndex,
          disk: selectedDisk,
          installMethod,
        });
        setDryRunReport(report);
        setLiveProgress({
          jobId: report.planId,
          stage: "complete",
          stageLabel: "Dry-Run Completed",
          percent: 100,
          activeProgram: "simulator",
          message: "Dry-run simulation finished — zero bytes written.",
          elapsedSeconds: 0,
          done: true,
          error: null,
        });
        void refreshAuditData();
      }
    } catch (err) {
      const msg = formatIpcError(err);
      setDryRunError(msg);
      if (!dryRunMode) {
        void showErrorAlert("Real Deployment Stopped", msg);
      }
      setLiveProgress((prev) => ({
        jobId: prev?.jobId ?? plan.planId,
        stage: "failed",
        stageLabel: "Failed",
        percent: prev?.percent ?? 0,
        activeProgram: "error",
        message: msg,
        elapsedSeconds: prev?.elapsedSeconds ?? 0,
        done: true,
        error: msg,
      }));
    } finally {
      setExecBusy(false);
      if (!dryRunMode) {
        setIsDeploying(false);
        void refreshDisks();
      }
    }
  };

  const efiPartition = plan.afterPartitions.find((p) => p.role === "efi");

  return (
    <div className="d-flex flex-column gap-3">
      <div className="xv-deploy-hero">
        <div className="d-flex flex-wrap align-items-center justify-content-between gap-3">
          <div className="min-w-0" style={{ flex: "1 1 320px" }}>
            <div className="xv-eyebrow mb-1">Deployment Studio</div>
            <h1 className="xv-page-title mb-1">OS Deployment Planner</h1>
            <p className="small xv-text-secondary mb-0">
              Two-phase workflow: inspect media &amp; disk, verify compatibility, review the
              Before / After layout, explicitly approve, then revalidate identity.
            </p>
          </div>
          <div className="xv-segmented xv-segmented--mode flex-shrink-0 ms-auto" role="group" aria-label="Deployment execution mode">
            <button
              type="button"
              className={`xv-segmented-btn ${dryRunMode ? "xv-segmented-btn--active-safe" : ""}`}
              onClick={() => setDryRunMode(true)}
            >
              Dry-Run
            </button>
            <button
              type="button"
              className={`xv-segmented-btn ${!dryRunMode ? "xv-segmented-btn--active-danger" : ""}`}
              onClick={() => setDryRunMode(false)}
            >
              Real Mode
            </button>
          </div>
        </div>

        <div className="xv-deploy-hero-meta">
          <span className="xv-badge xv-badge--safe">UEFI</span>
          <span
            className={`xv-badge ${
              selectedDisk.partitionStyle === "MBR" ? "xv-badge--warn" : "xv-badge--safe"
            }`}
          >
            {selectedDisk.partitionStyle} → GPT
          </span>
          <span className="xv-plan-chip" title={`Full Plan ID: ${plan.planId}`}>
            <span className="xv-plan-chip-key">Plan</span>
            <code className="xv-plan-chip-val">
              {plan.planId.length > 26 ? `${plan.planId.slice(0, 22)}…${plan.planId.slice(-4)}` : plan.planId}
            </code>
          </span>
        </div>
      </div>

      {!dryRunMode && !telemetry?.isElevated && (
        <div
          className="small p-2 px-3 rounded-3"
          role="note"
          style={{
            backgroundColor: "var(--xv-accent-soft)",
            border: "1px solid var(--xv-accent-border)",
            color: "var(--xv-text-primary)",
          }}
        >
          <strong>Least-Privilege Mode:</strong> The UI runs unelevated. Clicking{" "}
          <strong>Execute</strong> issues a one-time backend approval token and prompts
          UAC only for the scoped <code>xivig-os-worker.exe</code> helper.
        </div>
      )}

      <div className="xv-step-grid" aria-label="Deployment workflow stages">
        {DEPLOYMENT_WORKFLOW_STEPS.map((step, index) => {
          const isReady = index <= 6;
          return (
            <div
              key={step}
              className={`xv-step-item ${isReady ? "xv-step-item--ready" : ""}`}
            >
              <span className="xv-step-num">{index + 1}</span>
              <span className="xv-step-label">{step}</span>
            </div>
          );
        })}
      </div>

      <div className="xv-panel d-flex flex-column gap-3">
        <div className="row g-3 align-items-start">
          <div className="col-md-7">
            <div className="d-flex justify-content-between align-items-center gap-2 mb-2">
              <label
                htmlFor="deploy-image-select"
                className="xv-section-label mb-0 text-nowrap"
              >
                Installation Image
              </label>
              <button
                type="button"
                className="btn btn-sm xv-btn-ghost py-0 px-2 text-nowrap"
                style={{ fontSize: "0.74rem" }}
                disabled={isoBusy}
                onClick={() => void handleBrowseIso()}
              >
                {isoBusy ? "Mounting…" : "Browse ISO…"}
              </button>
            </div>
            <select
              id="deploy-image-select"
              className="form-select xv-select"
              value={selectedImage.id}
              onChange={(e) => setSelectedImageId(e.target.value)}
            >
              {images.map((img) => (
                <option key={img.id} value={img.id}>
                  {img.displayName} ({img.format})
                  {img.id in localImagePaths ? " [LOCAL]" : ""}
                </option>
              ))}
            </select>
            <div
              className="small xv-text-secondary mt-2 font-monospace"
              style={{ overflowWrap: "anywhere" }}
            >
              {localSourcePath ?? selectedImage.fileName}
            </div>
          </div>

          <div className="col-md-5">
            <label
              htmlFor="deploy-edition-select"
              className="xv-section-label mb-2 text-nowrap d-block"
            >
              Edition & Index
            </label>
            <select
              id="deploy-edition-select"
              className="form-select xv-select"
              value={plan.editionIndex}
              onChange={(e) => setSelectedEditionIndex(Number(e.target.value))}
            >
              {selectedImage.editions.map((ed) => (
                <option key={ed.index} value={ed.index}>
                  #{ed.index} — {ed.name} ({ed.architecture})
                </option>
              ))}
            </select>
            <div className="small xv-text-secondary mt-2">
              {selectedImage.splitPartCount > 1
                ? `${selectedImage.splitPartCount} split SWM parts`
                : `Format: ${selectedImage.format}`}
            </div>
          </div>
        </div>

        <div className="border-top pt-3" style={{ borderColor: "var(--xv-border-subtle)" }}>
          <div className="row g-3 align-items-start">
            <div className="col-md-8 col-xl-9">
              <label
                htmlFor="target-disk-select"
                className="xv-section-label mb-2 text-nowrap d-block"
              >
                Destination Disk (Identity Verified)
              </label>
              <select
                id="target-disk-select"
                className="form-select xv-select"
                value={selectedDisk.fingerprint.deviceId}
                onChange={(e) => setSelectedDeviceId(e.target.value)}
              >
                {disks.map((disk) => {
                  const selectable = isSelectableTarget(disk);
                  return (
                    <option
                      key={disk.fingerprint.uniqueId}
                      value={disk.fingerprint.deviceId}
                      disabled={!selectable}
                    >
                      {disk.fingerprint.model} —{" "}
                      {formatBytesGiB(disk.fingerprint.capacityBytes)} (
                      {formatBusLabel(disk.fingerprint.busType)}, {disk.partitionStyle}) ·{" "}
                      {formatDiskSerial(disk.fingerprint.serial, "No Serial")}
                      {disk.isSystemDisk ? " [LOCKED: System Disk]" : ""}
                    </option>
                  );
                })}
              </select>
              <div
                className="small xv-text-secondary mt-2 font-monospace"
                style={{ overflowWrap: "anywhere" }}
              >
                GUID: {selectedDisk.fingerprint.uniqueId}
              </div>
            </div>

            <div className="col-md-4 col-xl-3">
              <div className="xv-section-label mb-2 text-nowrap">Planned ESP</div>
              <div className="xv-info-field" title="Planned EFI System Partition">
                <div className="d-flex align-items-center gap-2 min-w-0">
                  <span
                    className="xv-status-dot"
                    style={{ backgroundColor: "var(--xv-accent-bright)" }}
                    aria-hidden="true"
                  />
                  <span className="fw-semibold small text-nowrap">FAT32</span>
                  <span className="small xv-text-secondary text-nowrap font-monospace">
                    {efiPartition ? formatBytesGiB(efiPartition.sizeBytes) : "100 MiB"}
                  </span>
                </div>
                <span className="xv-badge xv-badge--safe flex-shrink-0">GPT</span>
              </div>
              <div className="small xv-text-secondary mt-2 text-nowrap">
                {selectedImage.osFamily === "linux"
                  ? "EFI · /boot/efi"
                  : "EFI · UEFI (auto letter)"}
              </div>
            </div>
          </div>
        </div>
      </div>

      {/* Compatibility checks panel */}
      <div className="xv-panel">
        <div className="d-flex justify-content-between align-items-center mb-2">
          <div className="xv-section-label mb-0">Compatibility & Safety Checks</div>
          <span
            className={`xv-badge ${
              plan.compatibility.compatible ? "xv-badge--safe" : "xv-badge--danger"
            }`}
          >
            {plan.compatibility.compatible ? "Compatible" : "Blocked"}
          </span>
        </div>
        <div className="d-flex flex-column gap-2">
          {plan.compatibility.checks.map((chk) => (
            <div
              key={chk.code}
              className="xv-card py-2 px-3 d-flex align-items-center gap-2 small"
            >
              <span
                className={`xv-badge ${
                  chk.severity === "pass"
                    ? "xv-badge--safe"
                    : chk.severity === "warning"
                      ? "xv-badge--warn"
                      : "xv-badge--danger"
                }`}
              >
                {chk.severity.toUpperCase()}
              </span>
              <span>{chk.message}</span>
            </div>
          ))}
        </div>
      </div>

      <div className="xv-panel">
        <div className="xv-section-label">Installation Method</div>
        <div className="row g-3">
          {METHOD_OPTIONS.map((option) => {
            const isActive = installMethod === option.id;
            return (
              <div className="col-md-4" key={option.id}>
                <button
                  type="button"
                  aria-pressed={isActive}
                  onClick={() => setInstallMethod(option.id)}
                  className={`xv-mode-card ${isActive ? "xv-mode-card--active" : ""}`}
                >
                  <div className="d-flex justify-content-between align-items-center mb-2">
                    <span className="fw-semibold">{option.title}</span>
                    {option.destructive && (
                      <span className="xv-badge xv-badge--warn">Erases Disk</span>
                    )}
                  </div>
                  <p className="small xv-text-secondary mb-0">{option.description}</p>
                </button>
              </div>
            );
          })}
        </div>
      </div>

      {/* Before / After partition layout preview */}
      <div className="xv-panel">
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-3">
          <div className="xv-section-label mb-0">
            Before / After Partition Plan — {selectedDisk.fingerprint.model}
          </div>
          <div className="d-flex flex-wrap align-items-center gap-2">
            <span className="xv-badge font-monospace">
              {formatBytesGiB(selectedDisk.fingerprint.capacityBytes)} (
              {(selectedDisk.fingerprint.capacityBytes / 1e9).toFixed(1)} GB)
            </span>
            <span
              className={`xv-badge ${
                selectedDisk.partitionStyle === "MBR" ? "xv-badge--warn" : "xv-badge--safe"
              }`}
            >
              {selectedDisk.partitionStyle} → GPT
            </span>
          </div>
        </div>

        {/* Before bar + legend */}
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-1">
          <span className="small xv-text-secondary fw-semibold">
            Before (current disk)
          </span>
          <span className="small xv-text-secondary font-monospace">
            {plan.beforePartitions.length === 0
              ? "Unallocated"
              : `${plan.beforePartitions.length} partition${plan.beforePartitions.length === 1 ? "" : "s"}`}
          </span>
        </div>
        <div
          className="xv-partition-bar mb-2"
          role="group"
          aria-label="Current disk partitions"
        >
          {plan.beforePartitions.length === 0 ? (
            <div
              className="xv-partition-seg"
              style={{ width: "100%", backgroundColor: "#475569", cursor: "default" }}
              title="Unallocated (empty disk)"
            />
          ) : (
            plan.beforePartitions.map((part) => {
              const pct = Math.max(
                4,
                (part.sizeBytes / Math.max(selectedDisk.fingerprint.capacityBytes, 1)) * 100
              );
              const isSelected =
                selectedPartitionSource === "before" &&
                part.id === selectedPartition?.id;
              return (
                <button
                  key={part.id}
                  type="button"
                  aria-label={`${part.label} ${formatBytesGiB(part.sizeBytes)} ${part.filesystem}`}
                  aria-pressed={isSelected}
                  onClick={() => setSelectedPartitionId(part.id)}
                  className={`xv-partition-seg ${
                    isSelected ? "xv-partition-seg--selected" : ""
                  }`}
                  style={{
                    width: `${pct}%`,
                    backgroundColor: partitionColor(part.role),
                  }}
                  title={`Current: ${part.label} (${part.filesystem}) — ${formatBytesGiB(part.sizeBytes)}`}
                />
              );
            })
          )}
        </div>
        {plan.beforePartitions.length > 0 && (
          <div className="d-flex flex-wrap gap-2 mb-3">
            {plan.beforePartitions.map((part) => {
              const isSelected =
                selectedPartitionSource === "before" &&
                part.id === selectedPartition?.id;
              return (
                <button
                  key={`chip-b-${part.id}`}
                  type="button"
                  onClick={() => setSelectedPartitionId(part.id)}
                  className={`xv-part-chip ${isSelected ? "xv-part-chip--active" : ""}`}
                >
                  <span
                    className="xv-part-dot"
                    style={{ backgroundColor: partitionColor(part.role) }}
                  />
                  <span className="fw-semibold">{part.label}</span>
                  <span className="xv-text-secondary font-monospace">
                    {part.filesystem}
                  </span>
                  <span className="fw-bold font-monospace">
                    {formatBytesGiB(part.sizeBytes)}
                  </span>
                </button>
              );
            })}
          </div>
        )}

        {/* After bar + legend */}
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-1">
          <span className="small xv-accent-text fw-semibold">
            After (planned {plan.profileId})
          </span>
          <span className="small xv-text-secondary font-monospace">
            {plan.afterPartitions.length} partitions · GPT
          </span>
        </div>
        <div
          className="xv-partition-bar mb-2"
          role="group"
          aria-label="Planned partition layout"
        >
          {plan.afterPartitions.map((part) => {
            const pct = Math.max(
              4,
              (part.sizeBytes / Math.max(selectedDisk.fingerprint.capacityBytes, 1)) * 100
            );
            const isSelected =
              selectedPartitionSource === "after" &&
              part.id === selectedPartition?.id;
            return (
              <button
                key={part.id}
                type="button"
                aria-label={`Planned ${part.label} ${formatBytesGiB(part.sizeBytes)} ${part.filesystem}`}
                aria-pressed={isSelected}
                onClick={() => setSelectedPartitionId(part.id)}
                className={`xv-partition-seg ${
                  isSelected ? "xv-partition-seg--selected" : ""
                }`}
                style={{
                  width: `${pct}%`,
                  backgroundColor: partitionColor(part.role),
                }}
                title={`Planned: ${part.label} (${part.filesystem}) — ${formatBytesGiB(part.sizeBytes)}`}
              />
            );
          })}
        </div>
        <div className="d-flex flex-wrap gap-2 mb-3">
          {plan.afterPartitions.map((part) => {
            const isSelected =
              selectedPartitionSource === "after" &&
              part.id === selectedPartition?.id;
            return (
              <button
                key={`chip-a-${part.id}`}
                type="button"
                onClick={() => setSelectedPartitionId(part.id)}
                className={`xv-part-chip ${isSelected ? "xv-part-chip--active" : ""}`}
              >
                <span
                  className="xv-part-dot"
                  style={{ backgroundColor: partitionColor(part.role) }}
                />
                <span className="fw-semibold">{part.label}</span>
                <span className="xv-text-secondary font-monospace">
                  {part.filesystem}
                </span>
                <span className="fw-bold font-monospace">
                  {formatBytesGiB(part.sizeBytes)}
                </span>
              </button>
            );
          })}
        </div>

        <div className="row g-3 align-items-stretch">
          <div className="col-lg-6 d-flex flex-column gap-3">
            {selectedPartition ? (
              <div className="xv-card p-2 px-3">
                <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-2">
                  <span className="small xv-text-secondary fw-semibold">
                    Selected Partition Inspector
                  </span>
                  <span
                    className={`xv-badge ${
                      selectedPartitionSource === "after"
                        ? "xv-badge--safe"
                        : "xv-badge--info"
                    }`}
                  >
                    {selectedPartitionSource === "after"
                      ? "AFTER · Planned"
                      : "BEFORE · Current on Disk"}
                  </span>
                </div>
                <div className="xv-part-inspector-grid">
                  <div className="xv-part-inspector-cell">
                    <div className="xv-part-inspector-key">Label</div>
                    <div className="xv-part-inspector-val text-truncate" title={selectedPartition.label}>
                      {selectedPartition.label}
                    </div>
                  </div>
                  <div className="xv-part-inspector-cell">
                    <div className="xv-part-inspector-key">Filesystem</div>
                    <div className="xv-part-inspector-val font-monospace text-truncate">
                      {selectedPartition.filesystem}
                    </div>
                  </div>
                  <div className="xv-part-inspector-cell">
                    <div className="xv-part-inspector-key">Role</div>
                    <div className="xv-part-inspector-val text-uppercase text-truncate">
                      {selectedPartition.role}
                    </div>
                  </div>
                  <div className="xv-part-inspector-cell">
                    <div className="xv-part-inspector-key">Exact Size</div>
                    <div className="xv-part-inspector-val font-monospace">
                      {formatBytesGiB(selectedPartition.sizeBytes)}
                    </div>
                    {selectedPartition.sizeBytes >= 1024 ** 3 && (
                      <div className="xv-part-inspector-sub font-monospace">
                        {Math.round(selectedPartition.sizeBytes / 1024 ** 2).toLocaleString()} MiB
                      </div>
                    )}
                  </div>
                  <div className="xv-part-inspector-cell">
                    <div className="xv-part-inspector-key">Disk Share</div>
                    <div className="xv-part-inspector-val font-monospace">
                      {(
                        (selectedPartition.sizeBytes /
                          Math.max(selectedDisk.fingerprint.capacityBytes, 1)) *
                        100
                      ).toFixed(1)}
                      %
                    </div>
                  </div>
                </div>
              </div>
            ) : null}

            <div className="xv-card p-3 flex-grow-1 d-flex flex-column">
              <div className="small fw-semibold mb-2">
                Planned Execution Steps ({plan.steps.length})
              </div>
              <ol
                className="small xv-text-secondary mb-0 ps-3"
                style={{
                  lineHeight: 1.42,
                  display: "grid",
                  gridTemplateColumns: "repeat(auto-fit, minmax(230px, 1fr))",
                  columnGap: "1.5rem",
                  rowGap: "0.28rem",
                }}
              >
                {plan.steps.map((step) => (
                  <li key={step.order} style={{ minWidth: 0 }} title={step.description}>
                    {formatPlanDisplayText(step.description)}{" "}
                    {step.destructive && (
                      <span className="xv-badge xv-badge--warn ms-1">Destructive</span>
                    )}
                  </li>
                ))}
              </ol>
            </div>

            {!dryRunMode && selectedImage.osFamily === "windows" && (
              <WindowsOobeOptionsCard
                idPrefix="deploy"
                value={oobeState}
                onChange={setOobeState}
                disabled={execBusy}
                mode="deploy"
              />
            )}
          </div>

          <div className="col-lg-6 d-flex flex-column gap-3">
            <div className="xv-card p-3 d-flex flex-column gap-2" aria-label="Target disk planned layout summary">
              <div className="d-flex flex-nowrap justify-content-between align-items-center gap-2 pb-2" style={{ borderBottom: "1px solid var(--xv-border-subtle)" }}>
                <span className="small fw-semibold xv-text-primary text-truncate">
                  Target Disk · Planned Layout
                </span>
                <span className="xv-badge xv-badge--safe flex-shrink-0 text-nowrap">
                  AFTER · Planned
                </span>
              </div>

              <div className="xv-after-disk-meta">
                <div className="d-flex align-items-center justify-content-between gap-2 min-w-0">
                  <span className="fw-bold text-truncate xv-text-primary">
                    Disk {selectedDisk.fingerprint.diskNumber} · {selectedDisk.fingerprint.model}
                  </span>
                  <span className="font-monospace small fw-semibold xv-text-secondary text-nowrap">
                    {formatBytesGiB(selectedDisk.fingerprint.capacityBytes)}
                  </span>
                </div>
                <div
                  className="small xv-text-muted font-monospace text-truncate"
                  title={selectedDisk.fingerprint.deviceId}
                >
                  Physical Disk {selectedDisk.fingerprint.diskNumber} · {selectedDisk.partitionStyle} → GPT
                </div>
              </div>

              <div className="d-flex flex-column gap-1">
                {plan.afterPartitions.map((part) => {
                  const isSelected =
                    selectedPartitionSource === "after" && part.id === selectedPartition?.id;
                  const sizeLabel =
                    part.sizeBytes >= 1024 ** 3
                      ? formatBytesGiB(part.sizeBytes)
                      : `${Math.max(1, Math.round(part.sizeBytes / 1024 ** 2))} MiB`;
                  return (
                    <button
                      key={part.id}
                      type="button"
                      className={`xv-after-part-row ${isSelected ? "xv-after-part-row--active" : ""}`}
                      onClick={() => setSelectedPartitionId(part.id)}
                    >
                      <span
                        className="xv-after-part-dot"
                        style={{ backgroundColor: partitionColor(part.role) }}
                        aria-hidden="true"
                      />
                      <span className="xv-after-part-label text-truncate">{part.label}</span>
                      <span className="xv-after-part-fs">{part.filesystem}</span>
                      <span className="xv-after-part-size">{sizeLabel}</span>
                    </button>
                  );
                })}
              </div>

              <div className="small xv-text-muted pt-1" style={{ borderTop: "1px solid var(--xv-border-subtle)" }}>
                {selectedDisk.partitions.length} current → {plan.afterPartitions.length} planned partitions · Click any row to inspect
              </div>
            </div>

            <div className="xv-card p-3 d-flex flex-column flex-grow-1">
              <div className="small fw-semibold text-warning mb-2">
                Destructive Changes ({plan.destructiveSummary.length})
              </div>
              <ul className="small xv-text-secondary ps-3 mb-2">
                {plan.destructiveSummary.map((line) => (
                  <li key={line} title={line}>
                    {formatPlanDisplayText(line)}
                  </li>
                ))}
              </ul>
              <div className="form-check mb-2">
                <input
                  id="approve-plan-checkbox"
                  className="form-check-input"
                  type="checkbox"
                  checked={planApproved}
                  onChange={(e) => setPlanApproved(e.target.checked)}
                />
                <label className="form-check-label small" htmlFor="approve-plan-checkbox">
                  I reviewed the exact disk identity &amp; plan
                </label>
              </div>
              {!dryRunMode && (
                <div className="d-flex flex-column gap-2 mb-2 pt-2 border-top">
                  <div className="form-check small mb-0">
                    <input
                      id="deploy-compact-os"
                      className="form-check-input"
                      type="checkbox"
                      checked={compactOs}
                      onChange={(e) => setCompactOs(e.target.checked)}
                    />
                    <label htmlFor="deploy-compact-os" className="form-check-label">
                      <strong>CompactOS compression</strong>{" "}
                      <span className="xv-text-secondary">
                        (off = fastest; small drives only)
                      </span>
                    </label>
                  </div>
                  {selectedDisk.isRemovable && (
                    <div
                      className="small p-2 rounded-2"
                      style={{
                        backgroundColor: "rgba(239, 68, 68, 0.1)",
                        border: "1px solid rgba(239, 68, 68, 0.35)",
                        color: "var(--xv-text-primary)",
                      }}
                    >
                      <strong>Blocked in v1.0:</strong> Removable / flash USB media is
                      excluded from real deployment by the privileged worker. Select a
                      verified internal or external HDD/SSD (Dry-Run remains available).
                    </div>
                  )}
                  {selectedDisk.fingerprint.busType === "usb" && !selectedDisk.isRemovable && (
                    <div
                      className="small p-2 rounded-2"
                      style={{
                        backgroundColor: "rgba(245, 158, 11, 0.08)",
                        border: "1px solid rgba(245, 158, 11, 0.28)",
                        color: "var(--xv-amber)",
                      }}
                    >
                      <strong>External USB Target:</strong> Conventional Windows install
                      only; cross-PC portability is not guaranteed.
                    </div>
                  )}
                  {plan.requiresExternalCaveatAck && (
                    <div className="form-check small">
                      <input
                        id="deploy-ext-ack"
                        className="form-check-input"
                        type="checkbox"
                        checked={externalAck}
                        onChange={(e) => setExternalAck(e.target.checked)}
                      />
                      <label htmlFor="deploy-ext-ack" className="form-check-label">
                        External disk caveat acknowledged
                      </label>
                    </div>
                  )}
                  {!localSourcePath && (
                    <div className="small text-warning">
                      Click <strong>Browse ISO…</strong> to select a real local OS image
                      for Real Mode.
                    </div>
                  )}
                  <label htmlFor="deploy-expected-sha256" className="small xv-text-secondary">
                    Expected SHA-256 <span className="opacity-75">(optional, verified pre-DISM)</span>
                  </label>
                  <input
                    id="deploy-expected-sha256"
                    type="text"
                    className="form-control form-control-sm font-monospace"
                    placeholder="64-char hex digest"
                    value={expectedSha256}
                    onChange={(e) => setExpectedSha256(e.target.value)}
                  />
                  <label htmlFor="deploy-confirm-phrase" className="small fw-semibold text-danger">
                    Type <code>{expectedPhrase}</code>:
                  </label>
                  <input
                    id="deploy-confirm-phrase"
                    type="text"
                    className="form-control form-control-sm font-monospace"
                    placeholder={expectedPhrase}
                    value={typedConfirm}
                    onChange={(e) => setTypedConfirm(e.target.value)}
                  />
                </div>
              )}
              {!plan.compatibility.compatible && (
                <div
                  className="small p-2 rounded-2 mb-2"
                  role="alert"
                  style={{
                    backgroundColor: "rgba(239, 68, 68, 0.1)",
                    border: "1px solid rgba(239, 68, 68, 0.35)",
                    color: "var(--xv-text-primary)",
                  }}
                >
                  <div className="fw-semibold mb-1">Blocked by compatibility check:</div>
                  <ul className="mb-0 ps-3">
                    {plan.compatibility.checks
                      .filter((c) => c.severity === "error")
                      .map((c) => (
                        <li key={c.code}>{c.message}</li>
                      ))}
                  </ul>
                </div>
              )}
              <button
                type="button"
                className={`btn btn-sm w-100 fw-semibold text-nowrap mt-auto ${
                  dryRunMode ? "btn-success" : "btn-danger"
                }`}
                disabled={
                  execBusy ||
                  !planApproved ||
                  !plan.compatibility.compatible ||
                  (!dryRunMode && (!isRealReady || selectedDisk.isRemovable))
                }
                onClick={() => void handleRunDryRun()}
              >
                {execBusy
                  ? "Running…"
                  : dryRunMode
                    ? planApproved
                      ? "Run Dry-Run Simulation"
                      : "Approve Plan to Continue"
                    : `Execute Real Deploy — Disk ${selectedDisk.fingerprint.diskNumber}`}
              </button>
              {dryRunError && (
                <div className="small text-danger mt-2">{dryRunError}</div>
              )}
            </div>
          </div>
        </div>
      </div>

      <DeploymentProgressCard
        progress={liveProgress}
        busy={execBusy}
        onCancel={() => void cancelActiveJob()}
      />

      {dryRunReport && (
        <div className="xv-panel d-flex flex-column gap-3" aria-label="Windows engine execution output">
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <div className="xv-section-label mb-0">
              {selectedImage.osFamily === "linux"
                ? "Linux Engine Dry-Run Output"
                : dryRunMode
                  ? "Windows Engine Dry-Run Output"
                  : "Windows Engine Execution Report"}{" "}
              — {dryRunReport.planId}
            </div>
            <div className="d-flex flex-wrap gap-2">
              <span className="xv-badge xv-badge--safe">
                Identity Revalidated: {dryRunReport.identityRevalidated ? "Yes" : "No"}
              </span>
              <span className="xv-badge xv-badge--safe">
                Status: {dryRunReport.status}
              </span>
            </div>
          </div>

          <div className="row g-3 align-items-stretch">
            <div className="col-lg-6" style={{ minWidth: 0 }}>
              <div className="xv-card h-100" style={{ minWidth: 0, overflow: "hidden" }}>
                <div className="small fw-semibold mb-2">
                  Allowlisted Command Queue ({dryRunReport.commands.length})
                </div>
                <div className="d-flex flex-column gap-2">
                  {dryRunReport.commands.map((cmd, idx) => (
                    <div
                      key={`${cmd.stage}-${idx}`}
                      className="xv-cmd-item"
                      style={{ minWidth: 0, overflow: "hidden" }}
                    >
                      <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-1">
                        <span className="font-monospace small fw-semibold">
                          {idx + 1}. {cmd.program}
                        </span>
                        <span
                          className={`xv-badge ${
                            cmd.destructive ? "xv-badge--warn" : "xv-badge--safe"
                          }`}
                        >
                          {cmd.stage}
                        </span>
                      </div>
                      <div
                        className="font-monospace xv-text-secondary"
                        style={{ fontSize: "0.74rem", overflowWrap: "anywhere" }}
                      >
                        {cmd.args.join(" ")}
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            </div>

            <div className="col-lg-6" style={{ minWidth: 0 }}>
              <div className="xv-card h-100 d-flex flex-column" style={{ minWidth: 0, overflow: "hidden" }}>
                <div className="d-flex justify-content-between align-items-center gap-2 mb-2">
                  <div className="small fw-semibold mb-0">
                    {selectedImage.osFamily === "linux"
                      ? "Generated UUID-Based /etc/fstab"
                      : "Generated GPT DiskPart Script"}
                  </div>
                  <button
                    type="button"
                    className="btn btn-sm xv-btn-ghost py-0 px-2"
                    style={{ fontSize: "0.72rem" }}
                    onClick={() => {
                      void navigator.clipboard
                        ?.writeText(dryRunReport.diskpartScript)
                        .then(() => {
                          setScriptCopied(true);
                          window.setTimeout(() => setScriptCopied(false), 1600);
                        });
                    }}
                  >
                    {scriptCopied ? "Copied" : "Copy Script"}
                  </button>
                </div>
                <pre className="font-monospace xv-code-surface flex-grow-1 mb-0">
                  {dryRunReport.diskpartScript}
                </pre>
              </div>
            </div>
          </div>

          {dryRunReport.notes.length > 0 && (
            <div className="d-flex flex-column gap-2 pt-1">
              <div className="xv-section-label mb-0">
                Execution Log Summary ({dryRunReport.notes.length})
              </div>
              <div className="row g-2 row-cols-1 row-cols-md-2 row-cols-xl-3">
                {dryRunReport.notes.map((rawNote, idx) => {
                  const entry = formatExecutionNote(rawNote);
                  const toneClass =
                    entry.severity === "pass"
                      ? "xv-note-card--pass"
                      : entry.severity === "warn"
                        ? "xv-note-card--warn"
                        : "xv-note-card--info";
                  return (
                    <div key={`${entry.stage}-${idx}`} className="col" style={{ minWidth: 0 }}>
                      <div className={`xv-note-card ${toneClass} h-100 d-flex flex-column`}>
                        <div className="d-flex flex-nowrap justify-content-between align-items-center gap-2 mb-1">
                          <span className="small fw-semibold text-truncate" title={entry.title}>
                            {entry.title}
                          </span>
                          <span
                            className={`xv-badge flex-shrink-0 ${
                              entry.severity === "pass"
                                ? "xv-badge--safe"
                                : entry.severity === "warn"
                                  ? "xv-badge--warn"
                                  : "xv-badge--info"
                            }`}
                          >
                            {entry.severity.toUpperCase()}
                          </span>
                        </div>
                        <div
                          className="small xv-text-secondary"
                          style={{ overflowWrap: "anywhere", lineHeight: 1.38 }}
                        >
                          {entry.summary}
                        </div>
                        {entry.bullets.length > 0 && (
                          <ul className="xv-note-bullets small xv-text-secondary mt-2 mb-0">
                            {entry.bullets.map((b) => (
                              <li key={b}>{b}</li>
                            ))}
                          </ul>
                        )}
                        {entry.raw.length > 0 && (
                          <details className="xv-note-details mt-auto pt-2">
                            <summary className="small">View raw output</summary>
                            <pre className="xv-note-raw font-monospace mb-0 mt-2">
                              {entry.raw}
                            </pre>
                          </details>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
