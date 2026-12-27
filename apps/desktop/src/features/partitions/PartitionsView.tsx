import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useState } from "react";
import { DeploymentProgressCard } from "../../components/DeploymentProgressCard";
import {
  confirmPartitionActionAlert,
  showDeploySuccessAlert,
  showErrorAlert,
} from "../../lib/alerts";
import {
  formatBusLabel,
  formatBytesGiB,
  isSelectableTarget,
} from "../../lib/format";
import {
  cancelActiveJob,
  executePartitionAction,
  formatIpcError,
  isPartitionUtilityRealEnabled,
  isTauriRuntime,
  issueDestructiveApproval,
  planPartitionAction,
} from "../../lib/ipc";
import { useAppStore } from "../../stores/appStore";
import type {
  DeploymentProgressEvent,
  PartitionAction,
  PartitionCreateKind,
  PartitionFs,
  PartitionOperationPlan,
  PartitionOperationResult,
  PartitionRole,
  PartitionStyle,
} from "../../types";

type ActionTab =
  | "create-partition"
  | "format-partition"
  | "resize-partition"
  | "delete-partition"
  | "convert-style"
  | "assign-drive-letter"
  | "remove-drive-letter"
  | "clean-disk";

const ACTION_TABS: { id: ActionTab; label: string }[] = [
  { id: "create-partition", label: "Create" },
  { id: "format-partition", label: "Format" },
  { id: "resize-partition", label: "Resize" },
  { id: "delete-partition", label: "Delete" },
  { id: "convert-style", label: "GPT / MBR" },
  { id: "assign-drive-letter", label: "Assign Letter" },
  { id: "remove-drive-letter", label: "Remove Letter" },
  { id: "clean-disk", label: "Clean Disk" },
];

function partitionColor(role: PartitionRole): string {
  switch (role) {
    case "efi":
      return "#f59e0b";
    case "msr":
      return "#6366f1";
    case "os":
      return "#10b981";
    case "recovery":
      return "#38bdf8";
    case "data":
      return "#6366f1";
    case "swap":
      return "#a855f7";
    case "unallocated":
      return "#64748b";
  }
}

export function PartitionsView() {
  const { disks, telemetry, refreshDisks, refreshAuditData, setIsDeploying } =
    useAppStore();
  const safeDisks = disks.filter((d) => isSelectableTarget(d));

  const [deviceId, setDeviceId] = useState(
    () => safeDisks[0]?.fingerprint.deviceId ?? disks[0]?.fingerprint.deviceId ?? ""
  );
  const selectedDisk =
    disks.find((d) => d.fingerprint.deviceId === deviceId) ?? safeDisks[0] ?? disks[0];

  const [tab, setTab] = useState<ActionTab>("create-partition");
  const [selectedPartNum, setSelectedPartNum] = useState<number>(1);
  const [dryRun, setDryRun] = useState(true);
  const [realModeEnabled, setRealModeEnabled] = useState(false);
  const [scriptCopied, setScriptCopied] = useState(false);

  useEffect(() => {
    void isPartitionUtilityRealEnabled()
      .then(setRealModeEnabled)
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<DeploymentProgressEvent>("deployment-progress", (event) => {
      if (!disposed) {
        setProgress(event.payload);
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

  // Suggest the first free drive letter from P..Z/O..D not currently mounted on any disk.
  const suggestedFreeLetter = useMemo(() => {
    const used = new Set<string>();
    for (const d of disks) {
      for (const p of d.partitions) {
        const ch = p.driveLetter?.trim()[0]?.toUpperCase();
        if (ch) used.add(ch);
      }
    }
    const candidates = [
      "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
      "O", "N", "M", "L", "K", "J", "I", "H", "G", "F", "E", "D",
    ];
    return candidates.find((c) => !used.has(c)) ?? "P";
  }, [disks]);

  // Keep selectedPartNum valid when switching disks or after hot-plug/partition changes.
  useEffect(() => {
    if (!selectedDisk) return;
    const valid = selectedDisk.partitions.some(
      (p) => (p.index ?? 1) === selectedPartNum
    );
    if (!valid && selectedDisk.partitions.length > 0) {
      setSelectedPartNum(selectedDisk.partitions[0]?.index ?? 1);
    } else if (selectedDisk.partitions.length === 0 && selectedPartNum !== 1) {
      setSelectedPartNum(1);
    }
  }, [selectedDisk, selectedPartNum]);

  // Action form fields
  const [createKind, setCreateKind] = useState<PartitionCreateKind>("primary");
  const [createSizeMb, setCreateSizeMb] = useState<string>("100");
  const [useMaxSpace, setUseMaxSpace] = useState(false);
  const [filesystem, setFilesystem] = useState<PartitionFs>("exfat");
  const [label, setLabel] = useState("Data");
  const [driveLetter, setDriveLetter] = useState(() => suggestedFreeLetter);
  const [letterTouched, setLetterTouched] = useState(false);

  useEffect(() => {
    if (!letterTouched) {
      setDriveLetter(suggestedFreeLetter);
    }
  }, [letterTouched, suggestedFreeLetter]);
  const [targetStyle, setTargetStyle] = useState<PartitionStyle>("GPT");
  const [shrinkMb, setShrinkMb] = useState("1024");
  const [extendMode, setExtendMode] = useState(false);

  const [plan, setPlan] = useState<PartitionOperationPlan | null>(null);
  const [result, setResult] = useState<PartitionOperationResult | null>(null);
  const [typedConfirm, setTypedConfirm] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [progress, setProgress] = useState<DeploymentProgressEvent | null>(null);

  const currentAction: PartitionAction = useMemo(() => {
    switch (tab) {
      case "create-partition":
        return {
          type: "create-partition",
          kind: createKind,
          size_mb: useMaxSpace ? null : Math.max(16, Number(createSizeMb) || 100),
          filesystem: createKind === "msr" ? null : filesystem,
          label: createKind === "msr" || !label.trim() ? null : label.trim(),
          drive_letter:
            createKind === "msr" || !driveLetter.trim()
              ? null
              : (driveLetter.trim()[0]?.toUpperCase() ?? null),
        };
      case "format-partition":
        return {
          type: "format-partition",
          partition_number: selectedPartNum,
          filesystem,
          label: label.trim() ? label.trim() : null,
          quick: true,
        };
      case "delete-partition":
        return {
          type: "delete-partition",
          partition_number: selectedPartNum,
        };
      case "convert-style":
        return {
          type: "convert-style",
          style: targetStyle,
        };
      case "resize-partition":
        return {
          type: "resize-partition",
          partition_number: selectedPartNum,
          shrink_mb: extendMode ? null : Math.max(16, Number(shrinkMb) || 1024),
          extend: extendMode,
        };
      case "assign-drive-letter":
        return {
          type: "assign-drive-letter",
          partition_number: selectedPartNum,
          drive_letter: (driveLetter.trim()[0] ?? "P").toUpperCase(),
        };
      case "remove-drive-letter":
        return {
          type: "remove-drive-letter",
          partition_number: selectedPartNum,
          drive_letter: (driveLetter.trim()[0] ?? "P").toUpperCase(),
        };
      case "clean-disk":
        return { type: "clean-disk" };
    }
  }, [
    tab,
    createKind,
    useMaxSpace,
    createSizeMb,
    filesystem,
    label,
    driveLetter,
    selectedPartNum,
    targetStyle,
    extendMode,
    shrinkMb,
  ]);

  const handlePreview = async () => {
    if (!selectedDisk) return;
    setError(null);
    setResult(null);
    setTypedConfirm("");
    if (!isTauriRuntime()) {
      setError("Launch the desktop executable to generate a live DiskPart plan.");
      return;
    }
    setBusy(true);
    try {
      const p = await planPartitionAction({
        deviceId: selectedDisk.fingerprint.deviceId,
        action: currentAction,
      });
      setPlan(p);
    } catch (err) {
      setError(formatIpcError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleExecute = async () => {
    if (!selectedDisk || !plan) return;
    setError(null);
    setResult(null);
    setBusy(true);
    if (!dryRun) {
      setIsDeploying(true);
    }
    setProgress({
      jobId: plan.planId,
      stage: "partition-utility",
      stageLabel: "Running Partition Utility",
      percent: 15,
      activeProgram: dryRun ? "simulator" : "diskpart.exe",
      message: `${dryRun ? "Validating" : "Executing"}: ${plan.summary}`,
      elapsedSeconds: 0,
      done: false,
      error: null,
    });
    try {
      if (!realModeEnabled) {
        if (!dryRun) {
          throw new Error(
            "Real standalone partition execution is disabled in this build. Rebuild with --features partition-utility-real."
          );
        }
        const previewRes: PartitionOperationResult = {
          planId: plan.planId,
          dryRun: true,
          summary: `Dry-run plan validated locally (${plan.summary}) — zero bytes written.`,
          output: plan.diskpartScript,
          diskpartScript: plan.diskpartScript,
        };
        setResult(previewRes);
        setProgress({
          jobId: plan.planId,
          stage: "complete",
          stageLabel: "Dry-Run Validated",
          percent: 100,
          activeProgram: "planner",
          message: previewRes.summary,
          elapsedSeconds: 0,
          done: true,
          error: null,
        });
        return;
      }
      let approvalId: string | undefined;
      if (!dryRun) {
        const confirmed = await confirmPartitionActionAlert({
          disk: selectedDisk,
          plan,
        });
        if (!confirmed) {
          setProgress(null);
          return;
        }
        const issued = await issueDestructiveApproval({
          planRequest: {
            kind: "partition-op",
            device_id: selectedDisk.fingerprint.deviceId,
            action: currentAction,
          },
          typedConfirmation: typedConfirm,
          externalCaveatAck: true,
        });
        approvalId = issued.approvalId;
      }
      const res = await executePartitionAction({
        deviceId: selectedDisk.fingerprint.deviceId,
        action: currentAction,
        dryRun,
        typedConfirmation: typedConfirm,
        approvalId,
      });
      setResult(res);
      setProgress({
        jobId: plan.planId,
        stage: "complete",
        stageLabel: dryRun ? "Dry-Run Validated" : "Completed",
        percent: 100,
        activeProgram: dryRun ? "simulator" : "diskpart.exe",
        message: res.summary,
        elapsedSeconds: 0,
        done: true,
        error: null,
      });
      if (!dryRun) {
        void showDeploySuccessAlert("Partition Operation Completed", res.summary);
        setTypedConfirm("");
        setPlan(null);
      }
      void refreshAuditData();
    } catch (err) {
      const msg = formatIpcError(err);
      setError(msg);
      if (!dryRun) {
        void showErrorAlert("Partition Operation Stopped", msg);
      }
      setProgress((prev) => ({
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
      setBusy(false);
      if (!dryRun) {
        setIsDeploying(false);
        void refreshDisks();
      }
    }
  };

  const canExecute =
    plan !== null && (dryRun || typedConfirm.trim() === plan.confirmationPhrase);

  return (
    <div className="d-flex flex-column gap-3">
      <div className="d-flex flex-wrap justify-content-between align-items-end gap-3">
        <div>
          <div className="xv-eyebrow">Storage Studio</div>
          <h1 className="xv-page-title">Partition Utility</h1>
          <p className="small xv-text-secondary mb-0 mt-1">
            Inspect, create, format, resize, delete, convert (GPT/MBR), assign letters,
            or clean non-system disks with identity revalidation and exact DiskPart
            script preview.
          </p>
        </div>

        <div className="d-flex flex-wrap align-items-center gap-2">
          <div className="xv-segmented" role="group" aria-label="Partition execution mode">
            <button
              type="button"
              className={`xv-segmented-btn ${dryRun ? "xv-segmented-btn--active-safe" : ""}`}
              onClick={() => setDryRun(true)}
            >
              Dry-Run (Safe)
            </button>
            <button
              type="button"
              className={`xv-segmented-btn ${!dryRun ? "xv-segmented-btn--active-danger" : ""}`}
              disabled={!realModeEnabled}
              title={
                realModeEnabled
                  ? "Enable real DiskPart execution via signed privileged worker"
                  : "Disabled in this build (compile with --features partition-utility-real)"
              }
              onClick={() => setDryRun(false)}
            >
              Real Mode
            </button>
          </div>
          <button
            type="button"
            className="btn btn-sm xv-btn-ghost px-3"
            onClick={() => void refreshDisks()}
          >
            Refresh Disks
          </button>
        </div>
      </div>

      {!dryRun && !telemetry?.isElevated && (
        <div
          className="small p-2 px-3 rounded-3"
          role="note"
          style={{
            backgroundColor: "var(--xv-accent-soft)",
            border: "1px solid var(--xv-accent-border)",
            color: "var(--xv-text-primary)",
          }}
        >
          <strong>Least-Privilege Mode:</strong> The UI stays unelevated. Real writes
          issue a single-use approval token and elevate only{" "}
          <code>xivig-os-worker.exe</code>.
        </div>
      )}

      {/* Disk Selector & Visual Partition Map */}
      <div className="xv-panel d-flex flex-column gap-3">
        <div className="d-flex flex-wrap align-items-end gap-3">
          <div style={{ flex: "1 1 320px", minWidth: 0 }}>
            <label htmlFor="part-disk-select" className="xv-section-label mb-2 d-block">
              Target Physical Disk (System Disks Hard-Blocked)
            </label>
            <select
              id="part-disk-select"
              className="form-select xv-select"
              value={selectedDisk?.fingerprint.deviceId ?? ""}
              onChange={(e) => {
                setDeviceId(e.target.value);
                setPlan(null);
                setResult(null);
              }}
            >
              {disks.map((d) => {
                const selectable = isSelectableTarget(d);
                return (
                  <option
                    key={d.fingerprint.uniqueId}
                    value={d.fingerprint.deviceId}
                    disabled={!selectable}
                  >
                    Disk {d.fingerprint.diskNumber}: {d.fingerprint.model} —{" "}
                    {formatBytesGiB(d.fingerprint.capacityBytes)} (
                    {formatBusLabel(d.fingerprint.busType)}, {d.partitionStyle})
                    {d.isSystemDisk ? " [LOCKED: System Disk]" : ""}
                  </option>
                );
              })}
            </select>
          </div>

          {selectedDisk && (
            <div style={{ flex: "0 0 auto" }}>
              <div className="xv-section-label mb-2">Disk Summary</div>
              <div className="xv-info-field px-3" style={{ gap: "0.75rem" }}>
                <span className="fw-semibold small font-monospace text-nowrap">
                  {formatBytesGiB(selectedDisk.fingerprint.capacityBytes)} (
                  {(selectedDisk.fingerprint.capacityBytes / 1e9).toFixed(1)} GB)
                </span>
                <span
                  className={`xv-badge ${
                    selectedDisk.partitionStyle === "MBR"
                      ? "xv-badge--warn"
                      : "xv-badge--safe"
                  }`}
                >
                  {selectedDisk.partitionStyle}
                </span>
              </div>
            </div>
          )}
        </div>

        {selectedDisk && (
          <>
            <div className="xv-partition-bar" role="group" aria-label="Disk partitions">
              {selectedDisk.partitions.length === 0 ? (
                <div
                  className="xv-partition-seg"
                  style={{ width: "100%", backgroundColor: "#64748b", cursor: "default" }}
                  title="Unallocated (empty disk)"
                />
              ) : (
                selectedDisk.partitions.map((p) => {
                  const pct = Math.max(
                    5,
                    (p.sizeBytes / Math.max(selectedDisk.fingerprint.capacityBytes, 1)) *
                      100
                  );
                  const idx = p.index ?? 1;
                  const active = idx === selectedPartNum;
                  return (
                    <button
                      key={p.id}
                      type="button"
                      onClick={() => {
                        setSelectedPartNum(idx);
                        if (p.driveLetter) {
                          setDriveLetter(p.driveLetter.replace(":", ""));
                        }
                        setPlan(null);
                      }}
                      className={`xv-partition-seg ${active ? "xv-partition-seg--selected" : ""}`}
                      style={{
                        width: `${pct}%`,
                        backgroundColor: partitionColor(p.role),
                      }}
                      title={`#${idx} ${p.label} (${p.filesystem}) — ${formatBytesGiB(p.sizeBytes)}`}
                    />
                  );
                })
              )}
            </div>

            <div className="d-flex flex-wrap gap-2">
              {selectedDisk.partitions.length === 0 ? (
                <span className="xv-badge">Unallocated — 0 partitions</span>
              ) : (
                selectedDisk.partitions.map((p) => {
                  const idx = p.index ?? 1;
                  const active = idx === selectedPartNum;
                  return (
                    <button
                      key={`chip-${p.id}`}
                      type="button"
                      onClick={() => {
                        setSelectedPartNum(idx);
                        if (p.driveLetter) {
                          setDriveLetter(p.driveLetter.replace(":", ""));
                        }
                        setPlan(null);
                      }}
                      className={`xv-part-chip ${active ? "xv-part-chip--active" : ""}`}
                    >
                      <span
                        className="xv-part-dot"
                        style={{ backgroundColor: partitionColor(p.role) }}
                      />
                      <span className="font-monospace xv-text-secondary">#{idx}</span>
                      <span className="fw-semibold">{p.label}</span>
                      <span className="xv-text-secondary font-monospace">
                        {p.filesystem}
                      </span>
                      <span className="fw-bold font-monospace">
                        {formatBytesGiB(p.sizeBytes)}
                      </span>
                      {p.driveLetter && (
                        <span className="xv-badge xv-badge--info">{p.driveLetter}</span>
                      )}
                    </button>
                  );
                })
              )}
            </div>
          </>
        )}
      </div>

      {/* Action Selector + Parameters */}
      <div className="xv-panel d-flex flex-column gap-3">
        <div
          className="xv-segmented xv-segmented--wrap gap-1"
          role="tablist"
          aria-label="Partition actions"
        >
          {ACTION_TABS.map((t) => {
            const active = tab === t.id;
            const isDestructive = t.id === "delete-partition" || t.id === "clean-disk";
            return (
              <button
                key={t.id}
                type="button"
                role="tab"
                aria-selected={active}
                className={`xv-segmented-btn ${
                  active
                    ? isDestructive
                      ? "xv-segmented-btn--active-danger"
                      : "xv-segmented-btn--active-safe"
                    : ""
                }`}
                onClick={() => {
                  setTab(t.id);
                  setPlan(null);
                  setResult(null);
                  setError(null);
                }}
              >
                <span>{t.label}</span>
              </button>
            );
          })}
        </div>

        <div className="border-top pt-3" style={{ borderColor: "var(--xv-border-subtle)" }}>
          {tab === "create-partition" && (
            <div className="row g-3 align-items-end">
              <div className="col-md-2">
                <label className="form-label small xv-text-secondary">Type</label>
                <select
                  className="form-select xv-select"
                  value={createKind}
                  onChange={(e) => setCreateKind(e.target.value as PartitionCreateKind)}
                >
                  <option value="primary">Primary</option>
                  <option value="efi">EFI (USB-safe)</option>
                  <option value="msr">MSR</option>
                  <option value="recovery">Recovery</option>
                </select>
              </div>
              <div className="col-md-3">
                <label className="form-label small xv-text-secondary">
                  Size (MiB)
                </label>
                <div className="d-flex align-items-center gap-2">
                  <input
                    type="number"
                    min={16}
                    disabled={useMaxSpace}
                    className="form-control form-control-sm font-monospace"
                    value={createSizeMb}
                    onChange={(e) => setCreateSizeMb(e.target.value)}
                  />
                  <div className="form-check mb-0 text-nowrap">
                    <input
                      id="part-max-size"
                      type="checkbox"
                      className="form-check-input"
                      checked={useMaxSpace}
                      onChange={(e) => setUseMaxSpace(e.target.checked)}
                    />
                    <label htmlFor="part-max-size" className="form-check-label small">
                      Max
                    </label>
                  </div>
                </div>
              </div>
              {createKind !== "msr" && (
                <>
                  <div className="col-md-2">
                    <label className="form-label small xv-text-secondary">
                      Filesystem
                    </label>
                    <select
                      className="form-select xv-select"
                      value={filesystem}
                      onChange={(e) => setFilesystem(e.target.value as PartitionFs)}
                    >
                      <option value="exfat">exFAT</option>
                      <option value="ntfs">NTFS</option>
                      <option value="fat32">FAT32 (≤ 32 GiB)</option>
                    </select>
                  </div>
                  <div className="col-md-3">
                    <label className="form-label small xv-text-secondary">
                      Label ({filesystem === "ntfs" ? "max 32" : "max 11"})
                    </label>
                    <input
                      type="text"
                      maxLength={filesystem === "ntfs" ? 32 : 11}
                      className="form-control form-control-sm"
                      placeholder="e.g. Data"
                      value={label}
                      onChange={(e) => setLabel(e.target.value)}
                    />
                  </div>
                  <div className="col-md-2">
                    <label className="form-label small xv-text-secondary">
                      Drive Letter
                    </label>
                    <input
                      type="text"
                      maxLength={1}
                      className="form-control form-control-sm font-monospace text-uppercase"
                      placeholder="S"
                      value={driveLetter}
                      onChange={(e) => {
                        setLetterTouched(true);
                        setDriveLetter(e.target.value.toUpperCase());
                      }}
                    />
                  </div>
                </>
              )}
            </div>
          )}

          {tab === "format-partition" && (
            <div className="row g-3 align-items-end">
              <div className="col-md-3">
                <label className="form-label small xv-text-secondary">
                  Partition #
                </label>
                <input
                  type="number"
                  min={1}
                  className="form-control form-control-sm font-monospace"
                  value={selectedPartNum}
                  onChange={(e) => setSelectedPartNum(Number(e.target.value))}
                />
              </div>
              <div className="col-md-3">
                <label className="form-label small xv-text-secondary">Filesystem</label>
                <select
                  className="form-select xv-select"
                  value={filesystem}
                  onChange={(e) => setFilesystem(e.target.value as PartitionFs)}
                >
                  <option value="ntfs">NTFS</option>
                  <option value="exfat">exFAT</option>
                  <option value="fat32">FAT32 (≤ 32 GiB)</option>
                </select>
              </div>
              <div className="col-md-4">
                <label className="form-label small xv-text-secondary">
                  Label ({filesystem === "ntfs" ? "max 32" : "max 11"})
                </label>
                <input
                  type="text"
                  maxLength={filesystem === "ntfs" ? 32 : 11}
                  className="form-control form-control-sm"
                  value={label}
                  onChange={(e) => setLabel(e.target.value)}
                />
              </div>
            </div>
          )}

          {tab === "resize-partition" && (
            <div className="row g-3 align-items-end">
              <div className="col-md-3">
                <label className="form-label small xv-text-secondary">
                  Partition #
                </label>
                <input
                  type="number"
                  min={1}
                  className="form-control form-control-sm font-monospace"
                  value={selectedPartNum}
                  onChange={(e) => setSelectedPartNum(Number(e.target.value))}
                />
              </div>
              <div className="col-md-4">
                <label className="form-label small xv-text-secondary">Mode</label>
                <div className="xv-segmented">
                  <button
                    type="button"
                    className={`xv-segmented-btn ${!extendMode ? "xv-segmented-btn--active-safe" : ""}`}
                    onClick={() => setExtendMode(false)}
                  >
                    Shrink
                  </button>
                  <button
                    type="button"
                    className={`xv-segmented-btn ${extendMode ? "xv-segmented-btn--active-safe" : ""}`}
                    onClick={() => setExtendMode(true)}
                  >
                    Extend
                  </button>
                </div>
              </div>
              {!extendMode && (
                <div className="col-md-3">
                  <label className="form-label small xv-text-secondary">
                    Shrink By (MiB)
                  </label>
                  <input
                    type="number"
                    min={16}
                    className="form-control form-control-sm font-monospace"
                    value={shrinkMb}
                    onChange={(e) => setShrinkMb(e.target.value)}
                  />
                </div>
              )}
            </div>
          )}

          {tab === "delete-partition" && (
            <div className="row g-3 align-items-end">
              <div className="col-md-4">
                <label className="form-label small xv-text-secondary">
                  Partition # to Delete
                </label>
                <input
                  type="number"
                  min={1}
                  className="form-control form-control-sm font-monospace"
                  value={selectedPartNum}
                  onChange={(e) => setSelectedPartNum(Number(e.target.value))}
                />
              </div>
            </div>
          )}

          {tab === "convert-style" && (
            <div className="d-flex flex-column gap-3">
              <div className="row g-3 align-items-end">
                <div className="col-md-4">
                  <label className="form-label small xv-text-secondary">
                    Target Partition Table
                  </label>
                  <select
                    className="form-select xv-select"
                    value={targetStyle}
                    onChange={(e) => setTargetStyle(e.target.value as PartitionStyle)}
                  >
                    <option value="GPT">GPT (UEFI)</option>
                    <option value="MBR">MBR (Legacy)</option>
                  </select>
                </div>
                {selectedDisk && (
                  <div className="col-md-8 small xv-text-secondary">
                    Current table:{" "}
                    <strong className="xv-text-primary">
                      {selectedDisk.partitionStyle}
                    </strong>{" "}
                    · {selectedDisk.partitions.length} partition(s)
                    {selectedDisk.isRemovable && (
                      <span>
                        {" "}
                        · Removable USB media (some flash controllers disallow DiskPart
                        GPT/MBR conversion)
                      </span>
                    )}
                  </div>
                )}
              </div>
              {selectedDisk && selectedDisk.partitions.length > 0 && (
                <div
                  className="small p-2 px-3 rounded-3 d-flex flex-wrap align-items-center justify-content-between gap-2"
                  style={{
                    backgroundColor: "rgba(245, 158, 11, 0.12)",
                    border: "1px solid rgba(245, 158, 11, 0.35)",
                  }}
                >
                  <span>
                    Windows DiskPart cannot convert a disk that still has partitions.
                    Run <strong>Clean Disk</strong> first (erases all data), then convert.
                  </span>
                  <button
                    type="button"
                    className="btn btn-sm btn-outline-warning"
                    onClick={() => {
                      setTab("clean-disk");
                      setPlan(null);
                      setResult(null);
                      setError(null);
                    }}
                  >
                    Go to Clean Disk
                  </button>
                </div>
              )}
            </div>
          )}

          {(tab === "assign-drive-letter" || tab === "remove-drive-letter") && (
            <div className="row g-3 align-items-end">
              <div className="col-md-3">
                <label className="form-label small xv-text-secondary">
                  Partition #
                </label>
                <input
                  type="number"
                  min={1}
                  className="form-control form-control-sm font-monospace"
                  value={selectedPartNum}
                  onChange={(e) => setSelectedPartNum(Number(e.target.value))}
                />
              </div>
              <div className="col-md-3">
                <label className="form-label small xv-text-secondary">
                  Drive Letter (D–Z)
                </label>
                <input
                  type="text"
                  maxLength={1}
                  className="form-control form-control-sm font-monospace text-uppercase"
                  value={driveLetter}
                  onChange={(e) => setDriveLetter(e.target.value.toUpperCase())}
                />
              </div>
            </div>
          )}

          {tab === "clean-disk" && (
            <div className="small xv-text-secondary">
              Removes <strong>all</strong> partition table entries and volumes on{" "}
              <span className="fw-semibold xv-text-primary">
                {selectedDisk?.fingerprint.model}
              </span>
              . Requires exact confirmation phrase{" "}
              <code>CLEAN DISK {selectedDisk?.fingerprint.diskNumber}</code> in Real Mode.
            </div>
          )}
        </div>

        <div className="d-flex justify-content-end">
          <button
            type="button"
            className="btn btn-sm xv-btn-primary-glow px-4"
            disabled={busy || !selectedDisk}
            onClick={() => void handlePreview()}
          >
            {busy ? "Generating…" : "Preview DiskPart Script"}
          </button>
        </div>
      </div>

      {error && (
        <div className="alert alert-danger py-2 small mb-0" role="alert">
          {error}
        </div>
      )}

      {plan && (
        <div className="xv-panel d-flex flex-column gap-3">
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <div className="xv-section-label mb-0">{plan.summary}</div>
            <span
              className={`xv-badge ${
                plan.destructive ? "xv-badge--warn" : "xv-badge--safe"
              }`}
            >
              {plan.destructive ? "Destructive Operation" : "Non-Destructive"}
            </span>
          </div>

          {plan.warnings.map((w) => (
            <div key={w} className="xv-badge xv-badge--warn text-wrap py-2 px-3">
              {w}
            </div>
          ))}

          <div>
            <div className="d-flex justify-content-between align-items-center mb-1">
              <div className="small fw-semibold">Exact Generated DiskPart Script</div>
              <button
                type="button"
                className="btn btn-sm btn-outline-secondary py-0 px-2"
                onClick={() => {
                  void navigator.clipboard
                    ?.writeText(plan.diskpartScript)
                    .then(() => {
                      setScriptCopied(true);
                      window.setTimeout(() => setScriptCopied(false), 1800);
                    })
                    .catch(() => {});
                }}
              >
                {scriptCopied ? "Copied" : "Copy Script"}
              </button>
            </div>
            <pre
              className="font-monospace xv-code-surface mb-0"
              style={{ overflowWrap: "anywhere" }}
            >
              {plan.diskpartScript}
            </pre>
          </div>

          {!dryRun && (
            <div className="d-flex flex-column gap-2">
              <label htmlFor="part-confirm-input" className="small fw-semibold text-danger">
                Type <code>{plan.confirmationPhrase}</code> to execute on{" "}
                {plan.targetFingerprint.model}:
              </label>
              <input
                id="part-confirm-input"
                type="text"
                className="form-control form-control-sm font-monospace"
                placeholder={plan.confirmationPhrase}
                value={typedConfirm}
                onChange={(e) => setTypedConfirm(e.target.value)}
              />
            </div>
          )}

          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <span className="small xv-text-secondary">
              {dryRun
                ? "Dry-Run validates the DiskPart script without modifying the disk."
                : `Destructive · executes ${plan.summary} on Disk ${plan.targetFingerprint.diskNumber}.`}
            </span>
            <button
              type="button"
              className={`btn btn-sm fw-semibold rounded-pill px-4 ${
                dryRun ? "xv-btn-primary-glow" : "btn-danger"
              }`}
              disabled={busy || !canExecute}
              onClick={() => void handleExecute()}
            >
              {busy
                ? "Running…"
                : dryRun
                  ? "Run Safe Dry-Run"
                  : `Execute: ${plan.summary}`}
            </button>
          </div>
        </div>
      )}

      <DeploymentProgressCard
        progress={progress}
        busy={busy && plan !== null}
        variant="partition"
        onCancel={() => void cancelActiveJob()}
      />

      {result && (
        <div className="xv-panel">
          <div className="d-flex justify-content-between align-items-center mb-2">
            <div className="xv-section-label mb-0">Operation Output</div>
            <span className="xv-badge xv-badge--safe">
              {result.dryRun ? "Dry-Run Passed" : "Completed"}
            </span>
          </div>
          <pre
            className="font-monospace xv-code-surface mb-0"
            style={{ overflowWrap: "anywhere" }}
          >
            {result.output}
          </pre>
        </div>
      )}
    </div>
  );
}
