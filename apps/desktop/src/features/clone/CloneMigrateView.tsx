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
  isOsMigrationRealEnabled,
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

function renderInlineCode(text: string) {
  const parts = text.split(/(`[^`]+`)/g);
  return parts.map((part, idx) =>
    part.startsWith("`") && part.endsWith("`") && part.length > 2 ? (
      <code key={idx}>{part.slice(1, -1)}</code>
    ) : (
      <span key={idx}>{part}</span>
    )
  );
}

function targetsGridClass(count: number): string {
  if (count <= 1) return "xv-cm-targets-grid xv-cm-targets-grid--1";
  if (count === 3) return "xv-cm-targets-grid xv-cm-targets-grid--3";
  return "xv-cm-targets-grid";
}

function formatOutcomeStatus(status: string): string {
  if (!status) return "Unknown";
  return status
    .split(/[-_]/g)
    .filter(Boolean)
    .map((s) => s.charAt(0).toUpperCase() + s.slice(1))
    .join(" ");
}

function formatTimer(totalSeconds: number): string {
  const m = Math.floor(totalSeconds / 60);
  const s = totalSeconds % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

type ExecPhase = "idle" | "approving" | "launching" | "running" | "done" | "error";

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
  const [osMigrationEnabled, setOsMigrationEnabled] = useState(false);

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
  const [execPhase, setExecPhase] = useState<ExecPhase>("idle");
  const [execMessage, setExecMessage] = useState("");
  const [execElapsed, setExecElapsed] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [copiedPlanId, setCopiedPlanId] = useState<string | null>(null);
  const [perTargetProgress, setPerTargetProgress] = useState<
    Record<string, MultiCloneProgressEvent>
  >({});

  useEffect(() => {
    if (execPhase !== "approving" && execPhase !== "launching" && execPhase !== "running") {
      return;
    }
    const id = window.setInterval(() => {
      setExecElapsed((prev) => prev + 1);
    }, 1000);
    return () => {
      window.clearInterval(id);
    };
  }, [execPhase]);

  useEffect(() => {
    void isExperimentalToolsEnabled()
      .then(setExperimentalEnabled)
      .catch(() => {});
    void isOsMigrationRealEnabled()
      .then(setOsMigrationEnabled)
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
      const seen = new Set<string>();
      const filtered = prev.filter((id) => {
        if (!available.has(id) || id === sourceDeviceId || seen.has(id)) return false;
        seen.add(id);
        return true;
      });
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
        if (p.stage === "launching") {
          setExecPhase("launching");
          setExecMessage(p.message);
        } else {
          setExecPhase("running");
          setExecMessage(`Disk ${p.diskNumber}: ${p.stageLabel} — ${p.message}`);
        }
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
        if (event.payload.error) {
          setExecPhase("error");
          setExecMessage(event.payload.error);
        } else if (event.payload.done) {
          setExecPhase("done");
          setExecMessage(event.payload.message);
        } else {
          setExecPhase("running");
          setExecMessage(event.payload.message);
        }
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
    setTargetDeviceIds(
      Array.from(new Set(eligibleTargets.map((d) => d.fingerprint.deviceId)))
    );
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
    setExecElapsed(0);
    setExecPhase(dryRun ? "running" : "approving");
    setExecMessage(
      dryRun
        ? "Running raw sector clone simulation…"
        : `Issuing single-use approval for Disk ${rawPlan.targetFingerprint.diskNumber}…`
    );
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
        setExecPhase("launching");
        setExecMessage(
          "Verifying signed worker & awaiting UAC elevation (approve prompt if shown)…"
        );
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
      setExecPhase("done");
      setExecMessage(
        dryRun
          ? "Raw clone dry-run completed successfully."
          : `Raw clone completed (${formatBytesGiB(res.bytesCopied)} copied).`
      );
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
      setExecPhase("error");
      setExecMessage(msg);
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
    setExecElapsed(0);
    setExecPhase(dryRun ? "running" : "approving");
    setExecMessage(
      dryRun
        ? `Running multi-disk dry-run across ${plan.targets.length} target(s)…`
        : `Issuing single-use batch approval bound to ${plan.targets.length} target fingerprint(s)…`
    );
    const seeded: Record<string, MultiCloneProgressEvent> = {};
    for (const tp of plan.targets) {
      seeded[tp.planId] = {
        batchId: plan.batchId,
        planId: tp.planId,
        diskNumber: tp.targetFingerprint.diskNumber,
        stage: dryRun ? "queued" : "approving",
        stageLabel: dryRun ? "Queued" : "Authorizing",
        percent: dryRun ? 2 : 1,
        activeProgram: dryRun ? "simulator" : "security-guard",
        message: dryRun
          ? "Waiting for dry-run worker…"
          : "Issuing approval bound to target fingerprint…",
        elapsedSeconds: 0,
        done: false,
        error: null,
      };
    }
    setPerTargetProgress(seeded);
    setBusy(true);
    if (!dryRun) {
      setIsDeploying(true);
    }
    try {
      if (!dryRun && !osMigrationEnabled && !experimentalEnabled) {
        throw new Error(
          "Real OS Migration execution is disabled in this build. Rebuild with --features os-migration-real (default)."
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
        setExecPhase("launching");
        setExecMessage(
          "Verifying signed worker & awaiting UAC elevation (approve prompt if shown)…"
        );
        setPerTargetProgress((prev) => {
          const next = { ...prev };
          for (const key of Object.keys(next)) {
            const cur = next[key];
            if (cur) {
              next[key] = {
                ...cur,
                stage: "launching",
                stageLabel: "Launching Worker",
                percent: 4,
                activeProgram: "worker",
                message: "Verifying worker signature & awaiting UAC elevation…",
              };
            }
          }
          return next;
        });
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
      setExecPhase(res.failedCount > 0 ? "error" : "done");
      setExecMessage(
        `${res.dryRun ? "Dry-run" : "Batch"} finished: ${res.completedCount} completed, ${res.failedCount} failed.`
      );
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
      setExecPhase("error");
      setExecMessage(msg);
      setPerTargetProgress((prev) => {
        const next = { ...prev };
        for (const key of Object.keys(next)) {
          const cur = next[key];
          if (cur && !cur.done) {
            next[key] = {
              ...cur,
              stage: "failed",
              stageLabel: "Stopped",
              activeProgram: "security-guard",
              message: msg,
              done: true,
              error: msg,
            };
          }
        }
        return next;
      });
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
      ((osMigrationEnabled || experimentalEnabled) &&
        typedPhrase.trim() === plan.confirmationPhrase &&
        (!plan.requiresExternalCaveatAck || externalAck)));

  return (
    <div className="d-flex flex-column gap-3 xv-view-enter">
      <div className="d-flex flex-wrap justify-content-between align-items-start align-items-md-center gap-2">
        <div className="min-w-0">
          <div className="xv-eyebrow">Migration Studio · Multi-Disk</div>
          <h1 className="xv-page-title mb-1">Concurrent Disk Clone &amp; OS Migration</h1>
          <p className="small xv-text-secondary mb-0">
            {mode === "disk-clone" ? (
              <>
                Raw sector-by-sector copy (<code>4 MiB</code> aligned) · streaming{" "}
                <code>SHA-256</code> verify · automatic Backup GPT relocation.
              </>
            ) : (
              <>
                Sequential <code>diskpart.exe</code> partitioning · concurrent{" "}
                <code>robocopy.exe</code> &amp; <code>bcdboot.exe /p</code> across targets.
              </>
            )}
          </p>
        </div>
        <div className="xv-segmented flex-shrink-0" role="group" aria-label="Execution mode">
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
            disabled={mode === "disk-clone" ? !experimentalEnabled : !osMigrationEnabled}
            title={
              mode === "disk-clone"
                ? experimentalEnabled
                  ? "Enable real raw sector-by-sector disk clone"
                  : "Raw Disk Clone is gated behind -IncludeExperimentalClone (--features experimental-destructive-tools)"
                : osMigrationEnabled
                  ? "Enable real OS migration via signed privileged worker"
                  : "Disabled in this build (requires os-migration-real feature)"
            }
            onClick={() => setDryRun(false)}
          >
            Real Execution
          </button>
        </div>
      </div>

      {!dryRun && !telemetry?.isElevated && (
        <div className="xv-cm-callout xv-cm-callout--info" role="note">
          <span className="xv-cm-callout-icon" aria-hidden="true">🛡</span>
          <div>
            <strong>Least-Privilege Mode:</strong> The UI stays unelevated. Real
            multi-disk execution issues a single-use batch approval bound to every
            target fingerprint and elevates only <code>xivig-os-worker.exe</code>.
          </div>
        </div>
      )}

      <div className="xv-panel p-3 d-flex flex-column gap-3">
        <div>
          <div className="xv-section-label mb-2">Operation Mode</div>
          <div className="row g-2">
            <div className="col-md-6">
              <button
                type="button"
                className={`xv-cm-mode-card ${mode === "os-migration" ? "xv-cm-mode-card--active" : ""}`}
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
                <div className="d-flex align-items-center justify-content-between gap-2 w-100">
                  <span className="d-flex align-items-center gap-2 min-w-0">
                    <span
                      className={`xv-cm-radio ${mode === "os-migration" ? "xv-cm-radio--active" : ""}`}
                      aria-hidden="true"
                    />
                    <span className="fw-bold small text-truncate">
                      OS Migration · File-Level
                    </span>
                  </span>
                  <span
                    className={`xv-badge xv-cm-pill-sm flex-shrink-0 ${
                      osMigrationEnabled ? "xv-badge--safe" : "xv-badge--info"
                    }`}
                  >
                    {osMigrationEnabled ? "Real Engine" : "Dry-Run Only"}
                  </span>
                </div>
                <div
                  className="xv-text-secondary ps-4"
                  style={{ fontSize: "0.74rem", lineHeight: 1.38 }}
                >
                  Recommended · GPT + Robocopy + BCDBoot (use WinPE for offline snapshot).
                </div>
              </button>
            </div>
            <div className="col-md-6">
              <button
                type="button"
                className={`xv-cm-mode-card ${mode === "disk-clone" ? "xv-cm-mode-card--active" : ""}`}
                aria-pressed={mode === "disk-clone"}
                onClick={() => {
                  setMode("disk-clone");
                  setPlan(null);
                  setReport(null);
                  setRawPlan(null);
                  setRawReport(null);
                  setRawProgress(null);
                  if (!experimentalEnabled) {
                    setDryRun(true);
                  }
                  setTargetDeviceIds((prev) =>
                    prev.length > 1 && prev[0] ? [prev[0]] : prev
                  );
                }}
              >
                <div className="d-flex align-items-center justify-content-between gap-2 w-100">
                  <span className="d-flex align-items-center gap-2 min-w-0">
                    <span
                      className={`xv-cm-radio ${mode === "disk-clone" ? "xv-cm-radio--active" : ""}`}
                      aria-hidden="true"
                    />
                    <span className="fw-bold small text-truncate">
                      True Physical Disk Clone
                    </span>
                  </span>
                  <span
                    className={`xv-badge xv-cm-pill-sm flex-shrink-0 ${
                      experimentalEnabled ? "xv-badge--safe" : "xv-badge--info"
                    }`}
                  >
                    {experimentalEnabled ? "Real Engine" : "Dry-Run / Flag"}
                  </span>
                </div>
                <div
                  className="xv-text-secondary ps-4"
                  style={{ fontSize: "0.74rem", lineHeight: 1.38 }}
                >
                  Exact raw sector-by-sector copy, SHA-256 read-back verify &amp; GPT backup relocation.
                </div>
              </button>
            </div>
          </div>
        </div>

        <div className="xv-cm-controls">
          <div style={{ minWidth: 0 }}>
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
                <option key={d.fingerprint.deviceId} value={d.fingerprint.deviceId}>
                  Disk {d.fingerprint.diskNumber}: {d.fingerprint.model} —{" "}
                  {formatBytesGiB(d.fingerprint.capacityBytes)} (
                  {formatBusLabel(d.fingerprint.busType)})
                  {d.isSystemDisk ? " [System OS]" : ""}
                </option>
              ))}
            </select>
          </div>

          {mode === "disk-clone" ? (
            <div className="xv-info-field py-1" style={{ minHeight: 31 }}>
              <span className="small fw-semibold xv-text-primary text-truncate">
                SHA-256 Read-Back Verify
              </span>
              <span className="xv-badge xv-badge--safe xv-cm-pill-sm">Mandatory</span>
            </div>
          ) : (
            <div style={{ minWidth: 0 }}>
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

          <div>
            <button
              type="button"
              className="btn btn-sm xv-btn-primary-glow px-4 text-nowrap w-100"
              style={{ minHeight: 31 }}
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

        <div className="xv-cm-divider" />

        <div>
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-2">
            <div className="d-flex flex-wrap align-items-center gap-2">
              <span className="xv-section-label mb-0">
                {mode === "disk-clone"
                  ? "Destination Disk (≥ source capacity)"
                  : "Destination Disks"}
              </span>
              <span className="xv-tele-chip xv-tele-chip--accent">
                {mode === "disk-clone"
                  ? `${targetDeviceIds.length} / 1 selected`
                  : `${targetDeviceIds.length} selected · ${selectedCounts.internal} int · ${selectedCounts.external} ext`}
              </span>
            </div>
            <div className="d-flex align-items-center gap-2">
              {mode !== "disk-clone" && (
                <button
                  type="button"
                  className="btn btn-sm xv-btn-ghost xv-cm-pill-btn"
                  disabled={eligibleTargets.length === 0}
                  onClick={selectAllEligible}
                >
                  Select All Eligible ({eligibleTargets.length})
                </button>
              )}
              <button
                type="button"
                className="btn btn-sm xv-btn-ghost xv-cm-pill-btn"
                disabled={targetDeviceIds.length === 0}
                onClick={clearTargets}
              >
                Clear
              </button>
            </div>
          </div>

          <div className="xv-cm-disk-grid">
            {disks.map((d) => {
              const id = d.fingerprint.deviceId;
              const isSource = id === sourceDeviceId;
              const selectable = isSelectableTarget(d) && !isSource;
              const checked = targetDeviceIds.includes(id);
              const isExternal = d.isExternal || d.fingerprint.busType === "usb";
              const serial = formatDiskSerial(d.fingerprint.serial);
              const metaText = `${formatBytesGiB(d.fingerprint.capacityBytes)} · ${d.partitionStyle} · SN: ${serial}`;

              return (
                <label
                  key={d.fingerprint.deviceId}
                  className={`xv-cm-disk-card ${
                    checked ? "xv-cm-disk-card--selected" : ""
                  } ${selectable ? "" : "xv-cm-disk-card--locked"}`}
                  title={`Disk ${d.fingerprint.diskNumber}: ${d.fingerprint.model} — ${metaText}`}
                >
                  <input
                    type="checkbox"
                    className="form-check-input xv-cm-checkbox"
                    disabled={!selectable}
                    checked={checked}
                    onChange={() => toggleTarget(id)}
                  />
                  <div className="xv-cm-disk-body">
                    <div className="xv-cm-disk-top">
                      <span className="xv-cm-disk-title">
                        Disk {d.fingerprint.diskNumber}: {d.fingerprint.model}
                      </span>
                      <span className="xv-cm-disk-pills">
                        <span
                          className={`xv-badge xv-cm-pill-sm ${
                            isExternal ? "xv-badge--warn" : "xv-badge--info"
                          }`}
                        >
                          {isExternal ? "Ext" : "Int"} · {formatBusLabel(d.fingerprint.busType)}
                        </span>
                        {isSource && (
                          <span className="xv-badge xv-cm-pill-sm xv-badge--safe">
                            Source
                          </span>
                        )}
                        {(d.isSystemDisk || d.isBootDisk) && (
                          <span className="xv-badge xv-cm-pill-sm xv-badge--danger">
                            Locked
                          </span>
                        )}
                        {d.isReadOnly && (
                          <span className="xv-badge xv-cm-pill-sm xv-badge--danger">
                            RO
                          </span>
                        )}
                      </span>
                    </div>
                    <div className="xv-cm-disk-meta">{metaText}</div>
                  </div>
                </label>
              );
            })}
          </div>
        </div>
      </div>

      {error && (
        <div className="xv-cm-callout xv-cm-callout--danger" role="alert">
          <span className="xv-cm-callout-icon" aria-hidden="true">⚠</span>
          <div className="font-monospace small" style={{ overflowWrap: "anywhere" }}>
            {error}
          </div>
        </div>
      )}

      {rawPlan && (
        <div className="xv-panel p-3 d-flex flex-column gap-3">
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <div className="d-flex flex-wrap align-items-center gap-2">
              <span className="xv-section-label mb-0">Raw Sector Clone Plan</span>
              <span className="xv-tele-chip">{rawPlan.planId}</span>
            </div>
            <span
              className={`xv-dt-pill ${
                rawPlan.compatible ? "xv-dt-pill--safe" : "xv-dt-pill--danger"
              }`}
            >
              {rawPlan.compatible ? "Ready" : "Blocked"}
            </span>
          </div>

          <div className="xv-tele-kpis">
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">Source Disk</span>
              <span className="xv-tele-value font-monospace">
                Disk {rawPlan.sourceFingerprint.diskNumber}
              </span>
              <span className="xv-tele-sub">
                {formatBytesGiB(rawPlan.sourceCapacityBytes)} · {rawPlan.sourcePartitionStyle} ·{" "}
                {rawPlan.sourcePartitionCount} part(s)
                {rawPlan.sourceSectorGeometry
                  ? ` · ${rawPlan.sourceSectorGeometry.logicalSectorSize}B/${rawPlan.sourceSectorGeometry.physicalSectorSize}B`
                  : ""}
              </span>
            </div>
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">Target Disk</span>
              <span className="xv-tele-value font-monospace">
                Disk {rawPlan.targetFingerprint.diskNumber}
              </span>
              <span className="xv-tele-sub text-truncate">
                {formatBytesGiB(rawPlan.targetCapacityBytes)} · SN:{" "}
                {formatDiskSerial(rawPlan.targetFingerprint.serial)}
                {rawPlan.targetSectorGeometry
                  ? ` · ${rawPlan.targetSectorGeometry.logicalSectorSize}B/${rawPlan.targetSectorGeometry.physicalSectorSize}B`
                  : ""}
              </span>
            </div>
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">GPT Layout</span>
              <span className="xv-tele-value">
                {rawPlan.requiresGptRelocation ? "Auto-Relocate" : "1:1 Exact"}
              </span>
              <span className="xv-tele-sub">
                {rawPlan.chunkSizeBytes / (1024 * 1024)} MiB aligned ·{" "}
                {rawPlan.verifyReadback ? "SHA-256 verify" : "No verify"}
              </span>
            </div>
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">Consistency Tier</span>
              <span className="xv-tele-value">
                {rawPlan.environment.isWinpe ? "WinPE Offline" : "Live Host"}
              </span>
              <span className="xv-tele-sub">{rawPlan.environment.consistencyTier}</span>
            </div>
          </div>

          {(rawPlan.errors.length > 0 || rawPlan.warnings.length > 0) && (
            <div className="d-flex flex-column gap-2">
              {rawPlan.errors.map((e) => (
                <div key={e} className="xv-cm-callout xv-cm-callout--danger">
                  <span className="xv-cm-callout-icon" aria-hidden="true">⚠</span>
                  <div>{renderInlineCode(e)}</div>
                </div>
              ))}
              {rawPlan.warnings.map((w) => (
                <div key={w} className="xv-cm-callout xv-cm-callout--warn">
                  <span className="xv-cm-callout-icon" aria-hidden="true">!</span>
                  <div>{renderInlineCode(w)}</div>
                </div>
              ))}
            </div>
          )}

          <details className="xv-cm-details small">
            <summary>View Pre-Clone DiskPart Clean Script</summary>
            <div className="d-flex justify-content-end mt-2 mb-1">
              <button
                type="button"
                className="btn btn-sm xv-btn-ghost xv-cm-pill-btn py-0"
                onClick={() =>
                  void handleCopyScript(rawPlan.planId, rawPlan.cleanupDiskpartScript)
                }
              >
                {copiedPlanId === rawPlan.planId ? "Copied!" : "Copy Script"}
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
            <div className="xv-cm-danger-zone">
              {rawPlan.requiresLiveOsAck && (
                <label htmlFor="raw-live-ack" className="form-check small d-flex align-items-start gap-2 mb-0">
                  <input
                    id="raw-live-ack"
                    type="checkbox"
                    className="form-check-input mt-1 flex-shrink-0"
                    checked={liveOsAck}
                    onChange={(e) => setLiveOsAck(e.target.checked)}
                  />
                  <span>
                    I acknowledge cloning from a live host/OS is best-effort (WinPE recommended for offline consistency).
                  </span>
                </label>
              )}
              {rawPlan.requiresExternalCaveatAck && (
                <label htmlFor="raw-ext-ack" className="form-check small d-flex align-items-start gap-2 mb-0">
                  <input
                    id="raw-ext-ack"
                    type="checkbox"
                    className="form-check-input mt-1 flex-shrink-0"
                    checked={externalAck}
                    onChange={(e) => setExternalAck(e.target.checked)}
                  />
                  <span>
                    I acknowledge external clones do not guarantee cross-PC portability and duplicate GUIDs may go offline.
                  </span>
                </label>
              )}
              <div>
                <label
                  htmlFor="raw-confirm-input"
                  className="small fw-semibold text-danger mb-1 d-block"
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
            </div>
          )}

          <div className="xv-cm-action-bar">
            <span className="small xv-text-secondary">
              {dryRun
                ? `Simulated raw sector copy · zero writes to Disk ${rawPlan.targetFingerprint.diskNumber}.`
                : `Destructive · overwrites every sector on Disk ${rawPlan.targetFingerprint.diskNumber} and verifies SHA-256.`}
            </span>
            <button
              type="button"
              className={`btn btn-sm ${
                dryRun ? "xv-btn-execute-safe" : "xv-btn-execute-danger"
              }`}
              disabled={busy || !rawRealReady}
              onClick={() => void handleExecuteRawClone()}
            >
              {busy
                ? "Cloning Raw Sectors…"
                : dryRun
                  ? `Run Raw Clone Dry-Run (D${rawPlan.sourceFingerprint.diskNumber} → D${rawPlan.targetFingerprint.diskNumber})`
                  : `Execute Real Raw Clone (Disk ${rawPlan.targetFingerprint.diskNumber})`}
            </button>
          </div>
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
        <div className="xv-panel p-3 d-flex flex-column gap-3">
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <div className="d-flex flex-wrap align-items-center gap-2">
              <span className="xv-section-label mb-0">Raw Clone Result</span>
              <span className="xv-tele-chip">{rawReport.planId}</span>
            </div>
            <div className="d-flex flex-wrap align-items-center gap-2">
              <span
                className={`xv-dt-pill ${
                  rawReport.status === "recovery-required"
                    ? "xv-dt-pill--danger"
                    : "xv-dt-pill--safe"
                }`}
              >
                {formatOutcomeStatus(rawReport.status)}
              </span>
              <span
                className={`xv-badge xv-cm-pill-sm ${
                  rawReport.dryRun
                    ? "xv-badge--info"
                    : rawReport.copyVerified
                      ? "xv-badge--safe"
                      : "xv-badge--warn"
                }`}
              >
                {rawReport.dryRun
                  ? "Dry-Run"
                  : rawReport.copyVerified
                    ? "Copy Verified"
                    : "Copy Unverified"}
              </span>
              {!rawReport.dryRun && (
                <>
                  <span
                    className={`xv-badge xv-cm-pill-sm ${
                      rawReport.layoutVerified ? "xv-badge--safe" : "xv-badge--danger"
                    }`}
                  >
                    {rawReport.layoutVerified ? "Layout Verified" : "Layout Failed"}
                  </span>
                  <span
                    className={`xv-badge xv-cm-pill-sm ${
                      rawReport.bootVerified ? "xv-badge--safe" : "xv-badge--warn"
                    }`}
                  >
                    {rawReport.bootVerified ? "Boot Verified" : "Boot Unverified"}
                  </span>
                </>
              )}
            </div>
          </div>

          <div className="xv-tele-kpis">
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">Bytes Copied</span>
              <span className="xv-tele-value font-monospace">
                {formatBytesGiB(rawReport.bytesCopied)}
              </span>
            </div>
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">Bytes Verified</span>
              <span className="xv-tele-value font-monospace">
                {formatBytesGiB(rawReport.bytesVerified)}
              </span>
            </div>
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">Elapsed Time</span>
              <span className="xv-tele-value font-monospace">
                {rawReport.elapsedSeconds}s
              </span>
            </div>
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">Partitions</span>
              <span className="xv-tele-value font-monospace">
                {rawReport.postClonePartitionCount ?? "—"}
              </span>
            </div>
          </div>

          {(rawReport.sourceSha256 || rawReport.gptRelocation) && (
            <div className="xv-cm-hash-grid">
              {rawReport.sourceSha256 && (
                <>
                  <span className="xv-cm-hash-key">Source SHA-256</span>
                  <span className="xv-cm-hash-val">{rawReport.sourceSha256}</span>
                </>
              )}
              {rawReport.targetSha256 && (
                <>
                  <span className="xv-cm-hash-key">Target SHA-256</span>
                  <span className="xv-cm-hash-val">{rawReport.targetSha256}</span>
                </>
              )}
              {rawReport.gptRelocation && (
                <>
                  <span className="xv-cm-hash-key">Backup GPT</span>
                  <span className="xv-cm-hash-val">
                    LBA {rawReport.gptRelocation.newBackupHeaderLba} · LastUsableLBA{" "}
                    {rawReport.gptRelocation.newLastUsableLba} · CRC primary{" "}
                    {rawReport.gptRelocation.primaryHeaderCrc32Hex} / backup{" "}
                    {rawReport.gptRelocation.backupHeaderCrc32Hex} · MBR updated{" "}
                    {rawReport.gptRelocation.protectiveMbrUpdated ? "yes" : "no"}
                  </span>
                </>
              )}
            </div>
          )}

          {rawReport.notes.length > 0 && (
            <ul className="xv-note-bullets small xv-text-secondary mb-0">
              {rawReport.notes.map((n, idx) => (
                <li key={idx}>{renderInlineCode(n)}</li>
              ))}
            </ul>
          )}
        </div>
      )}

      {plan && (
        <div className="xv-panel p-3 d-flex flex-column gap-3">
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <div className="d-flex flex-wrap align-items-center gap-2">
              <span className="xv-section-label mb-0">Batch Plan</span>
              <span className="xv-tele-chip">{plan.batchId}</span>
            </div>
            <span
              className={`xv-dt-pill ${
                plan.allCompatible ? "xv-dt-pill--safe" : "xv-dt-pill--danger"
              }`}
            >
              {plan.allCompatible
                ? `All ${plan.targets.length} Compatible`
                : "Has Blocked Target(s)"}
            </span>
          </div>

          <div className="xv-tele-kpis">
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">Source Volume</span>
              <span className="xv-tele-value font-monospace">
                {plan.sourceOsDrive || "—"}
              </span>
              <span className="xv-tele-sub">
                Used: {formatBytesGiB(plan.sourceUsedBytes)}
              </span>
            </div>
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">Targets Queued</span>
              <span className="xv-tele-value font-monospace">
                {plan.targets.length} disk{plan.targets.length === 1 ? "" : "s"}
              </span>
              <span className="xv-tele-sub">
                {selectedCounts.internal} internal · {selectedCounts.external} external
              </span>
            </div>
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">Copy Concurrency</span>
              <span className="xv-tele-value font-monospace">
                {plan.maxConcurrency} parallel
              </span>
              <span className="xv-tele-sub">DiskPart serialized</span>
            </div>
            <div className="xv-tele-kpi xv-tele-kpi--elite">
              <span className="xv-tele-label">Drive-Letter Pool</span>
              <span className="xv-tele-value font-monospace">
                {plan.allocatedLetters.length * 3} unique
              </span>
              <span className="xv-tele-sub">Zero collisions</span>
            </div>
          </div>

          {(plan.errors.length > 0 || plan.warnings.length > 0) && (
            <div className="d-flex flex-column gap-2">
              {plan.errors.map((e) => (
                <div key={e} className="xv-cm-callout xv-cm-callout--danger">
                  <span className="xv-cm-callout-icon" aria-hidden="true">⚠</span>
                  <div>{renderInlineCode(e)}</div>
                </div>
              ))}
              {plan.warnings.map((w) => (
                <div key={w} className="xv-cm-callout xv-cm-callout--warn">
                  <span className="xv-cm-callout-icon" aria-hidden="true">!</span>
                  <div>{renderInlineCode(w)}</div>
                </div>
              ))}
            </div>
          )}

          <div className={targetsGridClass(plan.targets.length)}>
            {plan.targets.map((tp) => {
              const letters = tp.allocatedLetters ?? ["S", "W", "R"];
              return (
                <div
                  key={tp.planId}
                  className={`xv-cm-target-card ${
                    tp.compatible ? "" : "xv-cm-target-card--error"
                  }`}
                >
                  <div className="d-flex align-items-center justify-content-between gap-2 min-w-0">
                    <span
                      className="xv-cm-disk-title"
                      title={`Disk ${tp.targetFingerprint.diskNumber}: ${tp.targetFingerprint.model}`}
                    >
                      Disk {tp.targetFingerprint.diskNumber}: {tp.targetFingerprint.model}
                    </span>
                    <span
                      className={`xv-badge xv-cm-pill-sm flex-shrink-0 ${
                        tp.compatible ? "xv-badge--safe" : "xv-badge--danger"
                      }`}
                    >
                      {tp.compatible ? "Ready" : "Blocked"}
                    </span>
                  </div>

                  <div className="d-flex flex-wrap align-items-center gap-1">
                    <span className="xv-tele-chip xv-tele-chip--accent">
                      EFI {letters[0]}:
                    </span>
                    <span className="xv-tele-chip xv-tele-chip--accent">
                      OS {letters[1]}:
                    </span>
                    <span className="xv-tele-chip xv-tele-chip--accent">
                      Rec {letters[2]}:
                    </span>
                  </div>

                  <div
                    className="xv-cm-disk-meta"
                    title={`${formatBytesGiB(tp.targetFingerprint.capacityBytes)} (min ${formatBytesGiB(tp.requiredTargetBytes)}) · ${formatBusLabel(tp.targetFingerprint.busType)} · SN: ${formatDiskSerial(tp.targetFingerprint.serial)}`}
                  >
                    {formatBytesGiB(tp.targetFingerprint.capacityBytes)} · min{" "}
                    {formatBytesGiB(tp.requiredTargetBytes)} ·{" "}
                    {formatBusLabel(tp.targetFingerprint.busType)} · SN:{" "}
                    {formatDiskSerial(tp.targetFingerprint.serial)}
                  </div>

                  {tp.errors.map((e) => (
                    <div key={e} className="xv-cm-callout xv-cm-callout--danger py-1 px-2">
                      <span>{renderInlineCode(e)}</span>
                    </div>
                  ))}

                  <details className="xv-cm-details small mt-1">
                    <summary>
                      DiskPart Script &amp; Commands ({tp.commands.length})
                    </summary>
                    <div className="d-flex justify-content-end mt-2 mb-1">
                      <button
                        type="button"
                        className="btn btn-sm xv-btn-ghost xv-cm-pill-btn py-0"
                        onClick={() =>
                          void handleCopyScript(tp.planId, tp.diskpartScript)
                        }
                      >
                        {copiedPlanId === tp.planId ? "Copied!" : "Copy Script"}
                      </button>
                    </div>
                    <pre
                      className="font-monospace xv-code-surface mb-2"
                      style={{ overflowWrap: "anywhere" }}
                    >
                      {tp.diskpartScript}
                    </pre>
                    <div className="d-flex flex-column gap-1">
                      {tp.commands.map((c, idx) => (
                        <div key={`${c.stage}-${idx}`} className="xv-cmd-item p-2">
                          <div className="d-flex justify-content-between align-items-center gap-2 font-monospace fw-semibold small">
                            <span className="text-truncate">
                              {idx + 1}. {c.program}
                            </span>
                            <span
                              className={`xv-badge xv-cm-pill-sm flex-shrink-0 ${
                                c.destructive ? "xv-badge--warn" : "xv-badge--safe"
                              }`}
                            >
                              {c.stage}
                            </span>
                          </div>
                          <div
                            className="font-monospace xv-text-secondary"
                            style={{ fontSize: "0.7rem", overflowWrap: "anywhere" }}
                          >
                            {c.args.join(" ")}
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
            <div className="xv-cm-danger-zone">
              {plan.requiresExternalCaveatAck && (
                <label htmlFor="clone-ext-ack" className="form-check small d-flex align-items-start gap-2 mb-0">
                  <input
                    id="clone-ext-ack"
                    type="checkbox"
                    className="form-check-input mt-1 flex-shrink-0"
                    checked={externalAck}
                    onChange={(e) => setExternalAck(e.target.checked)}
                  />
                  <span>
                    I acknowledge external disk installs do not guarantee cross-PC
                    portability.
                  </span>
                </label>
              )}
              <div>
                <label
                  htmlFor="clone-confirm-input"
                  className="small fw-semibold text-danger mb-1 d-block"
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
            </div>
          )}

          <div className="xv-cm-action-bar">
            <span className="small xv-text-secondary">
              {dryRun
                ? `Simulated batch · zero disk writes across ${plan.targets.length} target${plan.targets.length === 1 ? "" : "s"}.`
                : `Destructive · wipes and migrates OS to ${plan.targets.length} target disk${plan.targets.length === 1 ? "" : "s"}.`}
            </span>
            <button
              type="button"
              className={`btn btn-sm ${
                dryRun ? "xv-btn-execute-safe" : "xv-btn-execute-danger"
              }`}
              disabled={busy || !realReady}
              onClick={() => void handleExecute()}
            >
              {busy
                ? "Running Batch…"
                : dryRun
                  ? `Run Multi-Disk Dry-Run (${plan.targets.length} target${plan.targets.length === 1 ? "" : "s"})`
                  : `Execute Real Multi-${mode === "disk-clone" ? "Clone" : "Migration"} (${plan.targets.length} Disks)`}
            </button>
          </div>
        </div>
      )}

      {execPhase !== "idle" && (() => {
        const targets = Object.values(perTargetProgress);
        const total = targets.length;
        const doneCount = targets.filter((t) => t.done && !t.error).length;
        const errCount = targets.filter((t) => Boolean(t.error)).length;
        const avgPct =
          execPhase === "done"
            ? 100
            : total > 0
              ? targets.reduce((sum, t) => sum + (t.done && !t.error ? 100 : t.percent), 0) /
                total
              : rawProgress
                ? rawProgress.percent
                : execPhase === "approving"
                  ? 3
                  : execPhase === "launching"
                    ? 8
                    : 5;
        const clampedPct = Math.max(2, Math.min(100, Math.round(avgPct)));
        const isErr = execPhase === "error";
        const isDone = execPhase === "done";
        const phaseLabel =
          execPhase === "approving"
            ? "Authorizing"
            : execPhase === "launching"
              ? "Launching Worker"
              : execPhase === "running"
                ? "Running"
                : execPhase === "done"
                  ? "Completed"
                  : "Stopped";
        const anyPartitioned = targets.some(
          (t) =>
            t.stage === "mirror-os-files" ||
            t.stage === "configure-bootloader" ||
            t.stage === "complete"
        );
        const anyPartitioning = targets.some(
          (t) => t.stage === "revalidate-disk-identity" || t.stage === "partition-target"
        );
        const step1State = isErr
          ? execPhase === "error" && !anyPartitioning && !anyPartitioned
            ? "error"
            : "done"
          : execPhase === "approving" || execPhase === "launching"
            ? "active"
            : "done";
        const step2State = isDone || anyPartitioned
          ? "done"
          : anyPartitioning
            ? "active"
            : "";
        const step3State = isDone
          ? "done"
          : anyPartitioned
            ? "active"
            : "";

        return (
          <div
            className={`xv-transfer-card d-flex flex-column gap-2 ${
              isErr
                ? "xv-transfer-card--error"
                : isDone
                  ? "xv-transfer-card--done"
                  : ""
            }`}
            role="status"
            aria-live="polite"
          >
            <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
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
                  {phaseLabel}
                </span>
                <span className="fw-semibold small xv-text-primary text-truncate">
                  {mode === "disk-clone" ? "Raw Physical Disk Clone" : "Multi-Disk OS Migration"}
                </span>
                {total > 0 && (
                  <span className="xv-tele-chip">
                    {doneCount}/{total} done
                    {errCount > 0 ? ` · ${errCount} failed` : ""}
                  </span>
                )}
              </div>
              <div className="d-flex align-items-center gap-1 flex-shrink-0">
                <span className="xv-tele-chip">{formatTimer(execElapsed)}</span>
                <span
                  className={`xv-elite-pct ms-1 ${
                    isErr ? "xv-elite-pct--error" : isDone ? "xv-elite-pct--done" : ""
                  }`}
                >
                  {isErr ? "ERR" : `${clampedPct}%`}
                </span>
              </div>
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
                style={{ width: `${clampedPct}%` }}
              />
            </div>

            <div className="d-flex flex-wrap align-items-center justify-content-between gap-2">
              <div className="xv-cm-phase-rail">
                <span
                  className={`xv-cm-phase-step ${step1State ? `xv-cm-phase-step--${step1State}` : ""}`}
                >
                  {step1State === "done" ? "✓" : "1"} Approve &amp; Verify Worker
                </span>
                <span
                  className={`xv-cm-phase-step ${step2State ? `xv-cm-phase-step--${step2State}` : ""}`}
                >
                  {step2State === "done" ? "✓" : "2"}{" "}
                  {mode === "disk-clone" ? "Clean & Copy Sectors" : "Partition (Sequential)"}
                </span>
                <span
                  className={`xv-cm-phase-step ${step3State ? `xv-cm-phase-step--${step3State}` : ""}`}
                >
                  {step3State === "done" ? "✓" : "3"}{" "}
                  {mode === "disk-clone" ? "GPT & SHA-256 Verify" : "Mirror & Boot (Parallel)"}
                </span>
              </div>
              <span
                className="small xv-text-secondary font-monospace text-truncate"
                style={{ fontSize: "0.72rem", maxWidth: "100%" }}
                title={execMessage}
              >
                {execMessage}
              </span>
            </div>
          </div>
        );
      })()}

      {Object.keys(perTargetProgress).length > 0 && (
        <div className="xv-panel p-3 d-flex flex-column gap-2">
          <div className="d-flex align-items-center justify-content-between gap-2">
            <span className="xv-section-label mb-0">Live Per-Target Progress</span>
            <span className="xv-tele-chip">
              {Object.keys(perTargetProgress).length} active
            </span>
          </div>
          <div className={targetsGridClass(Object.keys(perTargetProgress).length)}>
            {Object.values(perTargetProgress).map((p) => {
              const isErr = Boolean(p.error);
              const isDone = Boolean(p.done && !isErr);
              const pct = Math.min(100, Math.max(2, p.percent));
              return (
                <div
                  key={p.planId}
                  className={`xv-transfer-card d-flex flex-column gap-2 ${
                    isErr
                      ? "xv-transfer-card--error"
                      : isDone
                        ? "xv-transfer-card--done"
                        : ""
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
                        isErr
                          ? "xv-elite-pct--error"
                          : isDone
                            ? "xv-elite-pct--done"
                            : ""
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
                  <div className="d-flex align-items-center gap-2 min-w-0">
                    <span className="xv-tele-chip xv-tele-chip--accent flex-shrink-0">
                      {p.activeProgram}
                    </span>
                    <span
                      className="small xv-text-secondary font-monospace text-truncate"
                      style={{ fontSize: "0.71rem" }}
                      title={p.message}
                    >
                      {p.message}
                    </span>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {report && (
        <div className="xv-panel p-3 d-flex flex-column gap-3">
          <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
            <div className="d-flex flex-wrap align-items-center gap-2">
              <span className="xv-section-label mb-0">Batch Result</span>
              <span className="xv-tele-chip">{report.batchId}</span>
            </div>
            <div className="d-flex flex-wrap align-items-center gap-2">
              <span className="xv-dt-pill xv-dt-pill--safe">
                {report.completedCount} Completed
              </span>
              {report.failedCount > 0 && (
                <span className="xv-dt-pill xv-dt-pill--danger">
                  {report.failedCount} Failed
                </span>
              )}
              <span className="xv-tele-chip xv-tele-chip--accent">
                {report.dryRun ? "Dry-Run" : "REAL"} · Concurrency {report.maxConcurrency}
              </span>
            </div>
          </div>

          <div className={targetsGridClass(report.outcomes.length)}>
            {report.outcomes.map((o) => {
              const ok = o.status === "completed";
              return (
                <div
                  key={o.planId}
                  className={`xv-cm-target-card ${
                    ok ? "xv-cm-target-card--done" : "xv-cm-target-card--error"
                  }`}
                >
                  <div className="d-flex align-items-center justify-content-between gap-2 min-w-0">
                    <span
                      className="xv-cm-disk-title"
                      title={`Disk ${o.targetFingerprint.diskNumber}: ${o.targetFingerprint.model}`}
                    >
                      Disk {o.targetFingerprint.diskNumber}: {o.targetFingerprint.model}
                    </span>
                    <span
                      className={`xv-badge xv-cm-pill-sm flex-shrink-0 ${
                        ok ? "xv-badge--safe" : "xv-badge--danger"
                      }`}
                    >
                      {formatOutcomeStatus(o.status)}
                    </span>
                  </div>

                  <div className="d-flex flex-wrap align-items-center gap-1">
                    <span className="xv-tele-chip xv-tele-chip--accent">
                      EFI {o.allocatedLetters[0]}:
                    </span>
                    <span className="xv-tele-chip xv-tele-chip--accent">
                      OS {o.allocatedLetters[1]}:
                    </span>
                    <span className="xv-tele-chip xv-tele-chip--accent">
                      Rec {o.allocatedLetters[2]}:
                    </span>
                  </div>

                  {o.error && (
                    <div
                      className="small text-danger font-monospace"
                      style={{ overflowWrap: "anywhere" }}
                    >
                      {o.error}
                    </div>
                  )}

                  {!o.error && o.outputs.length > 0 && (
                    <div className="xv-cm-result-summary">
                      <span>{o.commandsRun.length} steps executed</span>
                      <span className="fw-bold xv-text-primary">
                        {o.elapsedSeconds}s
                      </span>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
