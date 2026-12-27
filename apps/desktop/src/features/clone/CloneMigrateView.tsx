import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useState } from "react";
import { showDeploySuccessAlert, showErrorAlert } from "../../lib/alerts";
import {
  formatBusLabel,
  formatBytesGiB,
  formatDiskSerial,
  isSelectableTarget,
} from "../../lib/format";
import {
  formatIpcError,
  isExperimentalToolsEnabled,
  isTauriRuntime,
  issueDestructiveApproval,
  planMultiCloneMigration,
  planRawDiskClone,
  runMultiCloneMigration,
  runRawDiskClone,
} from "../../lib/ipc";
import { useAppStore } from "../../stores/appStore";
import type {
  CloneMode,
  DeploymentProgressEvent,
  MultiCloneExecutionReport,
  MultiCloneMigrationPlan,
  MultiCloneProgressEvent,
  RawDiskClonePlan,
  RawDiskCloneReport,
} from "../../types";

const CONCURRENCY_OPTIONS = [1, 2, 3, 4] as const;

export function CloneMigrateView() {
  const { disks, telemetry, refreshAuditData, refreshDisks, setIsDeploying } =
    useAppStore();

  const [mode, setMode] = useState<CloneMode>("os-migration");
  const [sourceDeviceId, setSourceDeviceId] = useState(
    () =>
      disks.find((d) => d.isSystemDisk)?.fingerprint.deviceId ??
      disks[0]?.fingerprint.deviceId ??
      ""
  );
  const [targetDeviceIds, setTargetDeviceIds] = useState<string[]>(() => {
    const first = disks.find((d) => isSelectableTarget(d));
    return first ? [first.fingerprint.deviceId] : [];
  });
  const [maxConcurrency, setMaxConcurrency] = useState<number>(2);
  const [dryRun, setDryRun] = useState(true);
  const [experimentalEnabled, setExperimentalEnabled] = useState(false);

  const [plan, setPlan] = useState<MultiCloneMigrationPlan | null>(null);
  const [report, setReport] = useState<MultiCloneExecutionReport | null>(null);
  const [rawPlan, setRawPlan] = useState<RawDiskClonePlan | null>(null);
  const [rawReport, setRawReport] = useState<RawDiskCloneReport | null>(null);
  const [verifyReadback] = useState(true);
  const [liveOsAck, setLiveOsAck] = useState(false);
  const [rawProgress, setRawProgress] = useState<DeploymentProgressEvent | null>(null);
  const [externalAck, setExternalAck] = useState(false);
  const [typedPhrase, setTypedPhrase] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copiedPlanId, setCopiedPlanId] = useState<string | null>(null);
  const [perTargetProgress, setPerTargetProgress] = useState<
    Record<string, MultiCloneProgressEvent>
  >({});

  useEffect(() => {
    void isExperimentalToolsEnabled()
      .then(setExperimentalEnabled)
      .catch(() => {});
  }, []);

  // Keep source/target selections valid if disks are hot-plugged or removed.
  useEffect(() => {
    if (!sourceDeviceId && disks.length > 0) {
      const def = disks.find((d) => d.isSystemDisk) ?? disks[0];
      if (def) setSourceDeviceId(def.fingerprint.deviceId);
    }
    const available = new Set(disks.map((d) => d.fingerprint.deviceId));
    setTargetDeviceIds((prev) => {
      const filtered = prev.filter(
        (id) => available.has(id) && id !== sourceDeviceId
      );
      return filtered.length === prev.length ? prev : filtered;
    });
  }, [disks, sourceDeviceId]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<MultiCloneProgressEvent>("multi-clone-progress", (event) => {
      if (!disposed) {
        const p = event.payload;
        setPerTargetProgress((prev) => ({
          ...prev,
          [p.planId]: p,
        }));
      }
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    let unlistenRaw: (() => void) | undefined;
    void listen<DeploymentProgressEvent>("deployment-progress", (event) => {
      if (!disposed && event.payload.jobId.includes("raw-clone-")) {
        setRawProgress(event.payload);
      }
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlistenRaw = fn;
      }
    });
    return () => {
      disposed = true;
      unlisten?.();
      unlistenRaw?.();
    };
  }, []);

  const eligibleTargets = useMemo(
    () =>
      disks.filter(
        (d) => isSelectableTarget(d) && d.fingerprint.deviceId !== sourceDeviceId
      ),
    [disks, sourceDeviceId]
  );

  const selectedCounts = useMemo(() => {
    let internal = 0;
    let external = 0;
    for (const id of targetDeviceIds) {
      const disk = disks.find((d) => d.fingerprint.deviceId === id);
      if (!disk) continue;
      if (disk.isExternal || disk.fingerprint.busType === "usb") {
        external += 1;
      } else {
        internal += 1;
      }
    }
    return { internal, external };
  }, [disks, targetDeviceIds]);

  const toggleTarget = (deviceId: string) => {
    setPlan(null);
    setReport(null);
    setRawPlan(null);
    setRawReport(null);
    setTargetDeviceIds((prev) => {
      if (mode === "disk-clone") {
        return prev[0] === deviceId ? [] : [deviceId];
      }
      return prev.includes(deviceId)
        ? prev.filter((id) => id !== deviceId)
        : [...prev, deviceId];
    });
  };

  const selectAllEligible = () => {
    setPlan(null);
    setReport(null);
    setTargetDeviceIds(eligibleTargets.map((d) => d.fingerprint.deviceId));
  };

  const clearTargets = () => {
    setPlan(null);
    setReport(null);
    setTargetDeviceIds([]);
  };

  const handleCopyScript = async (planId: string, script: string) => {
    try {
      await navigator.clipboard.writeText(script);
      setCopiedPlanId(planId);
      window.setTimeout(() => {
        setCopiedPlanId((cur) => (cur === planId ? null : cur));
      }, 1800);
    } catch {
      // Ignore clipboard failures in restricted webviews.
    }
  };

  const handleGeneratePlan = async () => {
    setError(null);
    setReport(null);
    setRawReport(null);
    setRawProgress(null);
    setPerTargetProgress({});
    setTypedPhrase("");
    setExternalAck(false);
    setLiveOsAck(false);
    if (!isTauriRuntime()) {
      setError(
        "Launch the desktop executable to generate a live clone/migration plan."
      );
      return;
    }
    if (targetDeviceIds.length === 0) {
      setError("Select at least one destination disk (internal or external).");
      return;
    }
    setBusy(true);
    try {
      if (mode === "disk-clone") {
        const targetId = targetDeviceIds[0];
        if (!targetId) {
          setError("Select one destination disk for True Physical Disk Clone.");
          return;
        }
        const rp = await planRawDiskClone({
          sourceDeviceId,
          targetDeviceId: targetId,
          verifyReadback,
        });
        setPlan(null);
        setRawPlan(rp);
      } else {
        const p = await planMultiCloneMigration({
          sourceDeviceId,
          targetDeviceIds,
          mode,
          maxConcurrency,
        });
        setRawPlan(null);
        setPlan(p);
      }
    } catch (err) {
      setError(formatIpcError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleExecuteRawClone = async () => {
    if (!rawPlan) return;
    setError(null);
    setRawReport(null);
    setRawProgress(null);
    setBusy(true);
    if (!dryRun) {
      setIsDeploying(true);
    }
    try {
      if (!dryRun && !experimentalEnabled) {
        throw new Error(
          "Real True Physical Disk Clone execution is disabled in standard v1.0 builds. Rebuild with -IncludeExperimentalClone (--features experimental-destructive-tools)."
        );
      }
      const targetId = rawPlan.targetFingerprint.deviceId;
      let approvalId: string | undefined;
      if (!dryRun) {
        const issued = await issueDestructiveApproval({
          planRequest: {
            kind: "raw-disk-clone",
            source_device_id: sourceDeviceId,
            target_device_id: targetId,
            verify_readback: rawPlan.verifyReadback,
            live_os_ack: liveOsAck,
          },
          typedConfirmation: typedPhrase,
          externalCaveatAck: externalAck,
        });
        approvalId = issued.approvalId;
      }

      const res = await runRawDiskClone({
        sourceDeviceId,
        targetDeviceId: targetId,
        verifyReadback: rawPlan.verifyReadback,
        liveOsAck,
        dryRun,
        typedConfirmation: typedPhrase,
        approvalId,
      });
      setRawReport(res);
      void refreshAuditData();
      if (!dryRun) {
        void showDeploySuccessAlert(
          "True Physical Disk Clone Complete",
          `Cloned ${formatBytesGiB(res.bytesCopied)} (SHA-256 verified: ${res.verificationPassed ? "YES" : "NO"}).`
        );
      }
    } catch (err) {
      const msg = formatIpcError(err);
      setError(msg);
      if (!dryRun) {
        void showErrorAlert("Raw Disk Clone Failed", msg);
      }
    } finally {
      setBusy(false);
      if (!dryRun) {
        setIsDeploying(false);
        void refreshDisks();
      }
    }
  };

  const handleExecute = async () => {
    if (!plan) return;
    setError(null);
    setReport(null);
    setPerTargetProgress({});
    setBusy(true);
    if (!dryRun) {
      setIsDeploying(true);
    }
    try {
      if (!dryRun && !experimentalEnabled) {
        throw new Error(
          "Real Multi-Disk Clone & Migrate execution is compiled out of standard v1.0 builds. Rebuild with --features experimental-destructive-tools."
        );
      }

      let approvalId: string | undefined;
      if (!dryRun) {
        const issued = await issueDestructiveApproval({
          planRequest: {
            kind: "multi-clone-migrate",
            source_device_id: sourceDeviceId,
            target_device_ids: targetDeviceIds,
            mode,
            max_concurrency: maxConcurrency,
          },
          typedConfirmation: typedPhrase,
          externalCaveatAck: externalAck,
        });
        approvalId = issued.approvalId;
      }

      const res = await runMultiCloneMigration({
        sourceDeviceId,
        targetDeviceIds,
        mode,
        maxConcurrency,
        dryRun,
        typedConfirmation: typedPhrase,
        approvalId,
      });
      setReport(res);
      void refreshAuditData();
      if (!dryRun) {
        if (res.failedCount === 0) {
          void showDeploySuccessAlert(
            "Multi-Disk Operation Completed",
            `Successfully finished ${res.completedCount} target disk(s) (concurrency ${res.maxConcurrency}).`
          );
        } else {
          void showErrorAlert(
            "Multi-Disk Operation Finished With Errors",
            `${res.completedCount} completed, ${res.failedCount} failed. Check per-target recovery details below.`
          );
        }
      }
    } catch (err) {
      const msg = formatIpcError(err);
      setError(msg);
      if (!dryRun) {
        void showErrorAlert("Multi-Disk Operation Stopped", msg);
      }
    } finally {
      setBusy(false);
      if (!dryRun) {
        setIsDeploying(false);
        void refreshDisks();
      }
    }
  };

  const rawRealReady =
    rawPlan !== null &&
    rawPlan.compatible &&
    (dryRun ||
      (experimentalEnabled &&
        typedPhrase.trim() === rawPlan.confirmationPhrase &&
        (!rawPlan.requiresExternalCaveatAck || externalAck) &&
        (!rawPlan.requiresLiveOsAck || liveOsAck)));

  const realReady =
    plan !== null &&
    plan.allCompatible &&
    (dryRun ||
      (experimentalEnabled &&
        typedPhrase.trim() === plan.confirmationPhrase &&
        (!plan.requiresExternalCaveatAck || externalAck)));

  return (
    <div className="d-flex flex-column gap-2">
      <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
        <div className="min-w-0">
          <div className="xv-eyebrow">Migration Studio · Multi-Disk</div>
          <h1 className="xv-page-title mb-0">Concurrent Disk Clone &amp; OS Migration</h1>
          <p className="small xv-text-secondary mb-0">
            {mode === "disk-clone" ? (
              <>
                Raw sector-by-sector copy (<code>4 MiB</code> aligned) + streaming{" "}
                <code>SHA-256</code> verify + automatic Backup GPT relocation.
              </>
            ) : (
              <>
                Sequential <code>diskpart.exe</code> partitioning + concurrent{" "}
                <code>robocopy.exe</code> &amp; <code>bcdboot.exe /p</code> across targets.
              </>
            )}
          </p>
        </div>
        <div className="xv-segmented" role="group" aria-label="Execution mode">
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
            disabled={!experimentalEnabled}
            title={
              experimentalEnabled
                ? "Enable real multi-disk execution"
                : "Disabled in standard v1.0 builds (compile with --features experimental-destructive-tools)"
            }
            onClick={() => setDryRun(false)}
          >
            Real Execution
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
          <strong>Least-Privilege Mode:</strong> The UI stays unelevated. Real
          multi-disk execution issues a single-use batch approval bound to every
          target fingerprint and elevates only <code>xivig-os-worker.exe</code>.
        </div>
      )}

      <div className="xv-panel p-2 px-3 d-flex flex-column gap-2">
        <div>
          <div className="xv-section-label mb-1">Operation Mode</div>
          <div className="row g-2">
            <div className="col-md-6">
              <button
                type="button"
                className={`xv-mode-card p-2 px-3 ${mode === "os-migration" ? "xv-mode-card--active" : ""}`}
                aria-pressed={mode === "os-migration"}
                onClick={() => {
                  setMode("os-migration");
                  setPlan(null);
                  setReport(null);
                  setRawPlan(null);
                  setRawReport(null);
                  setRawProgress(null);
                }}
              >
                <div className="fw-semibold small mb-0">OS Migration (File-Level · Recommended)</div>
                <div className="xv-text-secondary" style={{ fontSize: "0.75rem", lineHeight: 1.3 }}>
                  GPT + Robocopy + BCDBoot (not raw sector clone; use WinPE for offline snapshot).
                </div>
              </button>
            </div>
            <div className="col-md-6">
              <button
                type="button"
                className={`xv-mode-card p-2 px-3 ${mode === "disk-clone" ? "xv-mode-card--active" : ""}`}
                aria-pressed={mode === "disk-clone"}
                onClick={() => {
                  setMode("disk-clone");
                  setPlan(null);
                  setReport(null);
                  setRawPlan(null);
                  setRawReport(null);
                  setRawProgress(null);
                  setTargetDeviceIds((prev) =>
                    prev.length > 1 && prev[0] ? [prev[0]] : prev
                  );
                }}
              >
                <div className="d-flex align-items-center justify-content-between gap-2">
                  <span className="fw-semibold small mb-0">True Physical Disk Clone</span>
                  <span className={`xv-badge ${experimentalEnabled ? "xv-badge--safe" : "xv-badge--info"}`}>
                    {experimentalEnabled ? "Real Engine" : "Dry-Run / Flag"}
                  </span>
                </div>
                <div className="xv-text-secondary" style={{ fontSize: "0.75rem", lineHeight: 1.3 }}>
                  Exact raw sector-by-sector copy, SHA-256 read-back verify &amp; GPT backup relocation.
                </div>
              </button>
            </div>
          </div>
        </div>

        <div className="d-flex flex-wrap align-items-end gap-2">
          <div style={{ flex: "1 1 300px", minWidth: 0 }}>
            <label htmlFor="clone-source-select" className="xv-section-label mb-1">
              Source Disk (Read-Only)
            </label>
            <select
              id="clone-source-select"
              className="form-select form-select-sm xv-select"
              value={sourceDeviceId}
              onChange={(e) => {
                setSourceDeviceId(e.target.value);
                setPlan(null);
                setReport(null);
              }}
            >
              <option value="">Select source disk…</option>
              {disks.map((d) => (
                <option key={d.fingerprint.uniqueId} value={d.fingerprint.deviceId}>
                  Disk {d.fingerprint.diskNumber}: {d.fingerprint.model} —{" "}
                  {formatBytesGiB(d.fingerprint.capacityBytes)} (
                  {formatBusLabel(d.fingerprint.busType)})
                  {d.isSystemDisk ? " [System OS]" : ""}
                </option>
              ))}
            </select>
          </div>

          {mode === "disk-clone" ? (
            <div className="d-flex align-items-center" style={{ flex: "0 1 285px", minWidth: 230, paddingBottom: 6 }}>
              <label className="form-check small d-flex align-items-center gap-2 mb-0">
                <input
                  type="checkbox"
                  className="form-check-input mt-0"
                  checked={true}
                  disabled
                />
                <span>
                  Full SHA-256 read-back verify{" "}
                  <span className="xv-badge xv-badge--safe" style={{ fontSize: "0.64rem" }}>
                    Mandatory
                  </span>
                </span>
              </label>
            </div>
          ) : (
            <div style={{ flex: "0 1 210px", minWidth: 185 }}>
              <label htmlFor="clone-concurrency-select" className="xv-section-label mb-1">
                Max Parallel Targets
              </label>
              <select
                id="clone-concurrency-select"
                className="form-select form-select-sm xv-select"
                value={maxConcurrency}
                onChange={(e) => {
                  setMaxConcurrency(Number(e.target.value));
                  setPlan(null);
                }}
              >
                {CONCURRENCY_OPTIONS.map((n) => (
                  <option key={n} value={n}>
                    {n === 1
                      ? "1 (Sequential)"
                      : n === 2
                        ? "2 (Balanced · Default)"
                        : n === 4
                          ? "4 (Max Parallel)"
                          : `${n} Parallel`}
                  </option>
                ))}
              </select>
            </div>
          )}

          <div style={{ flex: "0 0 auto" }}>
            <button
              type="button"
              className="btn btn-sm xv-btn-primary-glow px-4 text-nowrap"
              disabled={busy || !sourceDeviceId || targetDeviceIds.length === 0}
              onClick={() => void handleGeneratePlan()}
            >
              {busy
                ? "Planning…"
                : mode === "disk-clone"
                  ? "Build Raw Clone Plan"
                  : "Build Batch Plan"}
            </button>
          </div>
        </div>

        <div>
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-1">
            <div className="xv-section-label mb-0">
              {mode === "disk-clone"
                ? `Destination Disk — Select 1 Target (≥ source capacity)`
                : `Destination Disks — Select 1 or More (${targetDeviceIds.length} selected: ${selectedCounts.internal} internal, ${selectedCounts.external} external)`}
            </div>
            <div className="d-flex gap-2">
              {mode !== "disk-clone" && (
                <button
                  type="button"
                  className="btn btn-sm btn-outline-secondary"
                  disabled={eligibleTargets.length === 0}
                  onClick={selectAllEligible}
                >
                  Select All Eligible ({eligibleTargets.length})
                </button>
              )}
              <button
                type="button"
                className="btn btn-sm btn-outline-secondary"
                disabled={targetDeviceIds.length === 0}
                onClick={clearTargets}
              >
                Clear
              </button>
            </div>
          </div>

          <div className="row g-2">
            {disks.map((d) => {
              const id = d.fingerprint.deviceId;
              const isSource = id === sourceDeviceId;
              const selectable = isSelectableTarget(d) && !isSource;
              const checked = targetDeviceIds.includes(id);
              const isExternal = d.isExternal || d.fingerprint.busType === "usb";

              return (
                <div key={d.fingerprint.uniqueId} className="col-md-6">
                  <label
                    className={`xv-card p-2 px-3 d-flex align-items-start gap-2 mb-0 ${
                      selectable ? "" : "opacity-50"
                    }`}
                    style={{
                      cursor: selectable ? "pointer" : "not-allowed",
                      borderColor: checked
                        ? "var(--xv-accent-bright)"
                        : undefined,
                    }}
                  >
                    <input
                      type="checkbox"
                      className="form-check-input mt-1 flex-shrink-0"
                      disabled={!selectable}
                      checked={checked}
                      onChange={() => toggleTarget(id)}
                    />
                    <div className="d-flex flex-column" style={{ minWidth: 0, gap: "0.15rem" }}>
                      <div className="d-flex flex-wrap align-items-center gap-1">
                        <span className="fw-semibold small">
                          Disk {d.fingerprint.diskNumber}: {d.fingerprint.model}
                        </span>
                        <span
                          className={`xv-badge ${
                            isExternal ? "xv-badge--warn" : "xv-badge--info"
                          }`}
                        >
                          {isExternal ? "External" : "Internal"} ·{" "}
                          {formatBusLabel(d.fingerprint.busType)}
                        </span>
                        {isSource && (
                          <span className="xv-badge xv-badge--safe">Source</span>
                        )}
                        {(d.isSystemDisk || d.isBootDisk) && (
                          <span className="xv-badge xv-badge--danger">
                            Locked: System
                          </span>
                        )}
                        {d.isReadOnly && (
                          <span className="xv-badge xv-badge--danger">Read-Only</span>
                        )}
                      </div>
                      <div className="small xv-text-secondary font-monospace">
                        {formatBytesGiB(d.fingerprint.capacityBytes)} ·{" "}
                        {d.partitionStyle} · SN: {formatDiskSerial(d.fingerprint.serial)}
                      </div>
                    </div>
                  </label>
                </div>
              );
            })}
          </div>
        </div>
      </div>

      {error && (
        <div className="alert alert-danger py-2 small mb-0" role="alert">
          {error}
        </div>
      )}

      {rawPlan && (
        <div className="xv-panel p-2 px-3 d-flex flex-column gap-2">
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <div className="xv-section-label mb-0">
              Raw Sector Clone Plan — {rawPlan.planId}
            </div>
            <span
              className={`xv-badge ${
                rawPlan.compatible ? "xv-badge--safe" : "xv-badge--danger"
              }`}
            >
              {rawPlan.compatible ? "Ready" : "Blocked"}
            </span>
          </div>

          <div className="row g-2">
            <div className="col-6 col-md-3">
              <div className="xv-card p-2">
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>Source Disk</div>
                <div className="fw-bold small">
                  Disk {rawPlan.sourceFingerprint.diskNumber} · {formatBytesGiB(rawPlan.sourceCapacityBytes)}
                </div>
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>
                  {rawPlan.sourcePartitionStyle} · {rawPlan.sourcePartitionCount} partition(s)
                </div>
              </div>
            </div>
            <div className="col-6 col-md-3">
              <div className="xv-card p-2">
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>Target Disk</div>
                <div className="fw-bold small">
                  Disk {rawPlan.targetFingerprint.diskNumber} · {formatBytesGiB(rawPlan.targetCapacityBytes)}
                </div>
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>
                  SN: {formatDiskSerial(rawPlan.targetFingerprint.serial)}
                </div>
              </div>
            </div>
            <div className="col-6 col-md-3">
              <div className="xv-card p-2">
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>GPT Layout</div>
                <div className="fw-bold small">
                  {rawPlan.requiresGptRelocation ? "Auto-Relocate" : "1:1 Exact"}
                </div>
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>
                  {rawPlan.chunkSizeBytes / (1024 * 1024)} MiB aligned · {rawPlan.verifyReadback ? "SHA-256 verify" : "No verify"}
                </div>
              </div>
            </div>
            <div className="col-6 col-md-3">
              <div className="xv-card p-2">
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>Consistency Tier</div>
                <div className="fw-bold small font-monospace">
                  {rawPlan.environment.isWinpe ? "WinPE Offline" : "Live Host"}
                </div>
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>
                  {rawPlan.environment.consistencyTier}
                </div>
              </div>
            </div>
          </div>

          {rawPlan.errors.map((e) => (
            <div key={e} className="alert alert-danger py-2 small mb-0">
              {e}
            </div>
          ))}
          {rawPlan.warnings.map((w) => (
            <div key={w} className="xv-badge xv-badge--warn text-wrap py-2 px-3">
              {w}
            </div>
          ))}

          <details className="small">
            <summary className="xv-text-secondary" style={{ cursor: "pointer" }}>
              View Pre-Clone DiskPart Clean Script
            </summary>
            <div className="d-flex justify-content-end mt-2 mb-1">
              <button
                type="button"
                className="btn btn-sm btn-outline-secondary py-0 px-2"
                onClick={() =>
                  void handleCopyScript(rawPlan.planId, rawPlan.cleanupDiskpartScript)
                }
              >
                {copiedPlanId === rawPlan.planId ? "Copied" : "Copy Script"}
              </button>
            </div>
            <pre
              className="font-monospace xv-code-surface mb-0"
              style={{ overflowWrap: "anywhere" }}
            >
              {rawPlan.cleanupDiskpartScript}
            </pre>
          </details>

          {!dryRun && (
            <div className="d-flex flex-column gap-2 border-top pt-3">
              {rawPlan.requiresLiveOsAck && (
                <div className="form-check small">
                  <input
                    id="raw-live-ack"
                    type="checkbox"
                    className="form-check-input"
                    checked={liveOsAck}
                    onChange={(e) => setLiveOsAck(e.target.checked)}
                  />
                  <label htmlFor="raw-live-ack" className="form-check-label">
                    I acknowledge cloning from a live host/OS is best-effort (WinPE recommended for offline consistency).
                  </label>
                </div>
              )}
              {rawPlan.requiresExternalCaveatAck && (
                <div className="form-check small">
                  <input
                    id="raw-ext-ack"
                    type="checkbox"
                    className="form-check-input"
                    checked={externalAck}
                    onChange={(e) => setExternalAck(e.target.checked)}
                  />
                  <label htmlFor="raw-ext-ack" className="form-check-label">
                    I acknowledge external clones do not guarantee cross-PC portability and duplicate GUIDs may go offline.
                  </label>
                </div>
              )}
              <label
                htmlFor="raw-confirm-input"
                className="small fw-semibold text-danger"
              >
                Type <code>{rawPlan.confirmationPhrase}</code> to erase ALL sectors on Disk{" "}
                {rawPlan.targetFingerprint.diskNumber}:
              </label>
              <input
                id="raw-confirm-input"
                type="text"
                className="form-control form-control-sm font-monospace"
                placeholder={rawPlan.confirmationPhrase}
                value={typedPhrase}
                onChange={(e) => setTypedPhrase(e.target.value)}
              />
            </div>
          )}

          <button
            type="button"
            className={`btn btn-sm fw-semibold w-100 ${
              dryRun ? "btn-success" : "btn-danger"
            }`}
            disabled={busy || !rawRealReady}
            onClick={() => void handleExecuteRawClone()}
          >
            {busy
              ? "Cloning Raw Sectors…"
              : dryRun
                ? `Run Raw Disk Clone Dry-Run (Disk ${rawPlan.sourceFingerprint.diskNumber} → Disk ${rawPlan.targetFingerprint.diskNumber})`
                : `EXECUTE REAL RAW DISK CLONE (DISK ${rawPlan.targetFingerprint.diskNumber})`}
          </button>
        </div>
      )}

      {rawProgress && (() => {
        const isErr = Boolean(rawProgress.error);
        const isDone = Boolean(rawProgress.done && !isErr);
        const pct = Math.min(100, Math.max(2, rawProgress.percent));
        return (
          <div
            className={`xv-transfer-card d-flex flex-column gap-2 ${
              isErr ? "xv-transfer-card--error" : isDone ? "xv-transfer-card--done" : ""
            }`}
          >
            <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
              <div className="d-flex align-items-center gap-2 min-w-0">
                <span
                  className={`xv-elite-dot ${
                    isErr ? "xv-elite-dot--error" : isDone ? "xv-elite-dot--done" : "xv-elite-dot--running"
                  }`}
                  aria-hidden="true"
                />
                <span
                  className={`xv-dt-pill flex-shrink-0 ${
                    isErr ? "xv-dt-pill--danger" : isDone ? "xv-dt-pill--safe" : "xv-dt-pill--info"
                  }`}
                >
                  {isErr ? "Failed" : isDone ? "Done" : "Running"}
                </span>
                <span className="fw-semibold small xv-text-primary text-truncate">
                  {rawProgress.stageLabel}
                </span>
              </div>
              <div className="d-flex align-items-center gap-1 flex-shrink-0">
                <span className="xv-tele-chip">{rawProgress.activeProgram}</span>
                <span className="xv-tele-chip">{rawProgress.elapsedSeconds}s</span>
                <span
                  className={`xv-elite-pct ms-1 ${
                    isErr ? "xv-elite-pct--error" : isDone ? "xv-elite-pct--done" : ""
                  }`}
                >
                  {Math.round(rawProgress.percent)}%
                </span>
              </div>
            </div>
            <div className="xv-elite-track">
              <div
                className={`xv-elite-fill ${
                  isErr ? "xv-elite-fill--error" : isDone ? "xv-elite-fill--done" : "xv-elite-fill--running"
                }`}
                style={{ width: `${pct}%` }}
              />
            </div>
            <div className="small xv-text-secondary font-monospace" style={{ overflowWrap: "anywhere" }}>
              {rawProgress.message}
            </div>
          </div>
        );
      })()}

      {rawReport && (
        <div className="xv-panel p-2 px-3 d-flex flex-column gap-2">
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <div className="xv-section-label mb-0">
              Raw Clone Result — {rawReport.planId}
            </div>
            <div className="d-flex flex-wrap gap-2">
              <span className="xv-badge xv-badge--safe">{rawReport.status}</span>
              <span className={`xv-badge ${rawReport.copyVerified ? "xv-badge--safe" : "xv-badge--info"}`}>
                {rawReport.dryRun
                  ? "Dry-Run"
                  : rawReport.copyVerified
                    ? "Copy Verified"
                    : "Copy Unverified"}
              </span>
              {!rawReport.dryRun && (
                <span className={`xv-badge ${rawReport.layoutVerified ? "xv-badge--safe" : "xv-badge--danger"}`}>
                  {rawReport.layoutVerified ? "Layout Verified" : "Layout Failed"}
                </span>
              )}
            </div>
          </div>
          <div className="small font-monospace xv-text-secondary" style={{ overflowWrap: "anywhere" }}>
            Copied: {formatBytesGiB(rawReport.bytesCopied)} · Verified:{" "}
            {formatBytesGiB(rawReport.bytesVerified)} · Elapsed: {rawReport.elapsedSeconds}s
            {rawReport.postClonePartitionCount !== null
              ? ` · Post-clone partitions: ${rawReport.postClonePartitionCount}`
              : ""}
          </div>
          {rawReport.sourceSha256 && (
            <div className="small font-monospace xv-text-secondary" style={{ overflowWrap: "anywhere" }}>
              Source SHA-256: {rawReport.sourceSha256}
              {rawReport.targetSha256 ? ` · Target SHA-256: ${rawReport.targetSha256}` : ""}
            </div>
          )}
          {rawReport.gptRelocation && (
            <div className="small font-monospace xv-text-secondary" style={{ overflowWrap: "anywhere" }}>
              Backup GPT relocated to LBA {rawReport.gptRelocation.newBackupHeaderLba} (LastUsableLBA={" "}
              {rawReport.gptRelocation.newLastUsableLba}, primary CRC={rawReport.gptRelocation.primaryHeaderCrc32Hex}, backup CRC=
              {rawReport.gptRelocation.backupHeaderCrc32Hex}, MBR updated=
              {rawReport.gptRelocation.protectiveMbrUpdated ? "yes" : "no"})
            </div>
          )}
          <div className="d-flex flex-column gap-1">
            {rawReport.notes.map((n, idx) => (
              <div key={idx} className="small xv-text-secondary">
                • {n}
              </div>
            ))}
          </div>
        </div>
      )}

      {plan && (
        <div className="xv-panel p-2 px-3 d-flex flex-column gap-2">
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <div className="xv-section-label mb-0">
              Batch Plan — {plan.batchId}
            </div>
            <span
              className={`xv-badge ${
                plan.allCompatible ? "xv-badge--safe" : "xv-badge--danger"
              }`}
            >
              {plan.allCompatible
                ? `All ${plan.targets.length} Compatible`
                : "Has Blocked Target(s)"}
            </span>
          </div>

          <div className="row g-2">
            <div className="col-6 col-md-3">
              <div className="xv-card p-2">
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>Source Volume</div>
                <div className="fw-bold small">{plan.sourceOsDrive || "—"}</div>
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>
                  Used: {formatBytesGiB(plan.sourceUsedBytes)}
                </div>
              </div>
            </div>
            <div className="col-6 col-md-3">
              <div className="xv-card p-2">
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>Targets Queued</div>
                <div className="fw-bold small">{plan.targets.length} disk(s)</div>
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>
                  {selectedCounts.internal} internal · {selectedCounts.external} external
                </div>
              </div>
            </div>
            <div className="col-6 col-md-3">
              <div className="xv-card p-2">
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>Copy Concurrency</div>
                <div className="fw-bold small">{plan.maxConcurrency} parallel</div>
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>DiskPart serialized</div>
              </div>
            </div>
            <div className="col-6 col-md-3">
              <div className="xv-card p-2">
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>Drive-Letter Pool</div>
                <div className="fw-bold small font-monospace">
                  {plan.allocatedLetters.length * 3} unique
                </div>
                <div className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>Zero collisions</div>
              </div>
            </div>
          </div>

          {plan.errors.map((e) => (
            <div key={e} className="alert alert-danger py-2 small mb-0">
              {e}
            </div>
          ))}
          {plan.warnings.map((w) => (
            <div key={w} className="xv-badge xv-badge--warn text-wrap py-2 px-3">
              {w}
            </div>
          ))}

          <div className="d-flex flex-column gap-2">
            {plan.targets.map((tp) => {
              const letters = tp.allocatedLetters ?? ["S", "W", "R"];
              return (
                <div key={tp.planId} className="xv-card p-2 px-3 d-flex flex-column gap-1">
                  <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
                    <div className="d-flex flex-wrap align-items-center gap-2">
                      <span className="fw-semibold">
                        Disk {tp.targetFingerprint.diskNumber}:{" "}
                        {tp.targetFingerprint.model}
                      </span>
                      <span className="xv-badge xv-badge--info font-monospace">
                        EFI {letters[0]}: · OS {letters[1]}: · Rec {letters[2]}:
                      </span>
                    </div>
                    <span
                      className={`xv-badge ${
                        tp.compatible ? "xv-badge--safe" : "xv-badge--danger"
                      }`}
                    >
                      {tp.compatible ? "Ready" : "Blocked"}
                    </span>
                  </div>

                  <div className="small xv-text-secondary font-monospace">
                    {formatBytesGiB(tp.targetFingerprint.capacityBytes)} (min{" "}
                    {formatBytesGiB(tp.requiredTargetBytes)}) ·{" "}
                    {formatBusLabel(tp.targetFingerprint.busType)} · SN:{" "}
                    {formatDiskSerial(tp.targetFingerprint.serial)}
                  </div>

                  {tp.errors.map((e) => (
                    <div key={e} className="alert alert-danger py-1 px-2 small mb-0">
                      {e}
                    </div>
                  ))}

                  <details className="small">
                    <summary className="xv-text-secondary" style={{ cursor: "pointer" }}>
                      View DiskPart Script &amp; Commands ({tp.commands.length})
                    </summary>
                    <div className="d-flex justify-content-end mt-2 mb-1">
                      <button
                        type="button"
                        className="btn btn-sm btn-outline-secondary py-0 px-2"
                        onClick={() =>
                          void handleCopyScript(tp.planId, tp.diskpartScript)
                        }
                      >
                        {copiedPlanId === tp.planId ? "Copied" : "Copy Script"}
                      </button>
                    </div>
                    <pre
                      className="font-monospace xv-code-surface mb-2"
                      style={{ overflowWrap: "anywhere" }}
                    >
                      {tp.diskpartScript}
                    </pre>
                    <div className="row g-2 row-cols-1 row-cols-md-2">
                      {tp.commands.map((c, idx) => (
                        <div key={`${c.stage}-${idx}`} className="col" style={{ minWidth: 0 }}>
                          <div className="xv-cmd-item h-100">
                            <div className="d-flex justify-content-between align-items-center gap-2 font-monospace fw-semibold">
                              <span className="text-truncate">
                                {idx + 1}. {c.program}
                              </span>
                              <span
                                className={`xv-badge flex-shrink-0 ${
                                  c.destructive ? "xv-badge--warn" : "xv-badge--safe"
                                }`}
                              >
                                {c.stage}
                              </span>
                            </div>
                            <div
                              className="font-monospace xv-text-secondary"
                              style={{ fontSize: "0.72rem", overflowWrap: "anywhere" }}
                            >
                              {c.args.join(" ")}
                            </div>
                          </div>
                        </div>
                      ))}
                    </div>
                  </details>
                </div>
              );
            })}
          </div>

          {!dryRun && (
            <div className="d-flex flex-column gap-2 border-top pt-3">
              {plan.requiresExternalCaveatAck && (
                <div className="form-check small">
                  <input
                    id="clone-ext-ack"
                    type="checkbox"
                    className="form-check-input"
                    checked={externalAck}
                    onChange={(e) => setExternalAck(e.target.checked)}
                  />
                  <label htmlFor="clone-ext-ack" className="form-check-label">
                    I acknowledge external disk installs do not guarantee cross-PC
                    portability.
                  </label>
                </div>
              )}
              <label
                htmlFor="clone-confirm-input"
                className="small fw-semibold text-danger"
              >
                Type <code>{plan.confirmationPhrase}</code> to erase all{" "}
                {plan.targets.length} selected target disk(s):
              </label>
              <input
                id="clone-confirm-input"
                type="text"
                className="form-control form-control-sm font-monospace"
                placeholder={plan.confirmationPhrase}
                value={typedPhrase}
                onChange={(e) => setTypedPhrase(e.target.value)}
              />
            </div>
          )}

          <button
            type="button"
            className={`btn btn-sm fw-semibold w-100 ${
              dryRun ? "btn-success" : "btn-danger"
            }`}
            disabled={busy || !realReady}
            onClick={() => void handleExecute()}
          >
            {busy
              ? "Running Batch…"
              : dryRun
                ? `Run Multi-Disk Dry-Run (${plan.targets.length} target${plan.targets.length === 1 ? "" : "s"})`
                : `EXECUTE REAL MULTI-${mode === "disk-clone" ? "CLONE" : "MIGRATION"} (${plan.targets.length} DISKS)`}
          </button>
        </div>
      )}

      {Object.keys(perTargetProgress).length > 0 && (
        <div className="xv-panel p-2 px-3 d-flex flex-column gap-2">
          <div className="xv-section-label mb-0">Live Per-Target Progress</div>
          <div className="row g-2 row-cols-1 row-cols-md-2">
            {Object.values(perTargetProgress).map((p) => {
              const isErr = Boolean(p.error);
              const isDone = Boolean(p.done && !isErr);
              const pct = Math.min(100, Math.max(2, p.percent));
              return (
                <div key={p.planId} className="col" style={{ minWidth: 0 }}>
                  <div
                    className={`xv-transfer-card h-100 d-flex flex-column gap-2 ${
                      isErr ? "xv-transfer-card--error" : isDone ? "xv-transfer-card--done" : ""
                    }`}
                  >
                    <div className="d-flex flex-nowrap justify-content-between align-items-center gap-2">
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
                          Disk {p.diskNumber}
                        </span>
                        <span className="fw-semibold small xv-text-primary text-truncate">
                          {p.stageLabel}
                        </span>
                      </div>
                      <span
                        className={`xv-elite-pct flex-shrink-0 ${
                          isErr ? "xv-elite-pct--error" : isDone ? "xv-elite-pct--done" : ""
                        }`}
                      >
                        {isErr ? "ERR" : isDone ? "100%" : `${Math.round(p.percent)}%`}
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
                        style={{ width: `${pct}%` }}
                      />
                    </div>
                    <div className="d-flex flex-wrap align-items-center gap-1">
                      <span className="xv-tele-chip xv-tele-chip--accent">{p.activeProgram}</span>
                      <span
                        className="small xv-text-secondary font-monospace text-truncate"
                        style={{ overflowWrap: "anywhere", fontSize: "0.72rem" }}
                        title={p.message}
                      >
                        {p.message}
                      </span>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {report && (
        <div className="xv-panel p-2 px-3 d-flex flex-column gap-2">
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <div className="xv-section-label mb-0">
              Batch Result — {report.batchId}
            </div>
            <div className="d-flex gap-2">
              <span className="xv-badge xv-badge--safe">
                {report.completedCount} Completed
              </span>
              {report.failedCount > 0 && (
                <span className="xv-badge xv-badge--danger">
                  {report.failedCount} Failed
                </span>
              )}
              <span className="xv-badge xv-badge--info">
                {report.dryRun ? "Dry-Run" : "REAL"} · Concurrency{" "}
                {report.maxConcurrency}
              </span>
            </div>
          </div>

          <div className="row g-2 row-cols-1 row-cols-md-2">
            {report.outcomes.map((o) => (
              <div key={o.planId} className="col" style={{ minWidth: 0 }}>
                <div className="xv-card h-100 d-flex flex-column gap-1">
                  <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
                    <span className="fw-semibold small">
                      Disk {o.targetFingerprint.diskNumber}:{" "}
                      {o.targetFingerprint.model}
                    </span>
                    <div className="d-flex gap-2 align-items-center">
                      <span className="xv-badge xv-badge--info font-monospace">
                        {o.allocatedLetters[0]}:/{o.allocatedLetters[1]}:/
                        {o.allocatedLetters[2]}:
                      </span>
                      <span
                        className={`xv-badge ${
                          o.status === "completed"
                            ? "xv-badge--safe"
                            : "xv-badge--danger"
                        }`}
                      >
                        {o.status}
                      </span>
                    </div>
                  </div>
                  {o.error && (
                    <div className="small text-danger font-monospace">{o.error}</div>
                  )}
                  {!o.error && o.outputs.length > 0 && (
                    <div className="small xv-text-secondary font-monospace">
                      {o.commandsRun.length} step(s) executed in {o.elapsedSeconds}s
                    </div>
                  )}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
