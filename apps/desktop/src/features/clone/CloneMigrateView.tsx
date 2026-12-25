import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import { DeploymentProgressCard } from "../../components/DeploymentProgressCard";
import {
  formatBusLabel,
  formatBytesGiB,
  isSelectableTarget,
} from "../../lib/format";
import {
  formatIpcError,
  isExperimentalToolsEnabled,
  isTauriRuntime,
  issueDestructiveApproval,
  planCloneMigration,
  runCloneMigration,
} from "../../lib/ipc";
import { useAppStore } from "../../stores/appStore";
import type {
  CloneExecutionReport,
  CloneMigrationPlan,
  CloneMode,
  DeploymentProgressEvent,
} from "../../types";

export function CloneMigrateView() {
  const { disks, telemetry, refreshAuditData } = useAppStore();
  const [mode, setMode] = useState<CloneMode>("os-migration");
  const [sourceDeviceId, setSourceDeviceId] = useState(
    () => disks.find((d) => d.isSystemDisk)?.fingerprint.deviceId ?? disks[0]?.fingerprint.deviceId ?? ""
  );
  const [targetDeviceId, setTargetDeviceId] = useState(
    () => disks.find((d) => isSelectableTarget(d))?.fingerprint.deviceId ?? ""
  );
  const [dryRun, setDryRun] = useState(true);
  const [experimentalEnabled, setExperimentalEnabled] = useState(false);

  useEffect(() => {
    void isExperimentalToolsEnabled().then(setExperimentalEnabled).catch(() => {});
  }, []);
  const [plan, setPlan] = useState<CloneMigrationPlan | null>(null);
  const [report, setReport] = useState<CloneExecutionReport | null>(null);
  const [externalAck, setExternalAck] = useState(false);
  const [typedPhrase, setTypedPhrase] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [liveProgress, setLiveProgress] = useState<DeploymentProgressEvent | null>(null);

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

  const handleGeneratePlan = async () => {
    setError(null);
    setReport(null);
    setTypedPhrase("");
    setExternalAck(false);
    if (!isTauriRuntime()) {
      setError("Launch the desktop executable to generate a live clone/migration plan.");
      return;
    }
    setBusy(true);
    try {
      const p = await planCloneMigration({
        sourceDeviceId,
        targetDeviceId,
        mode,
      });
      setPlan(p);
    } catch (err) {
      setError(formatIpcError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleExecute = async () => {
    if (!plan) return;
    setError(null);
    setBusy(true);
    try {
      if (!experimentalEnabled) {
        if (!dryRun) {
          throw new Error(
            "Real Clone & Migrate execution is compiled out of Xivig PortableOS 1.0 (strict 1.0 scope)."
          );
        }
        const previewRes: CloneExecutionReport = {
          planId: plan.planId,
          mode,
          dryRun: true,
          status: "completed",
          identityRevalidated: false,
          commandsRun: plan.commands,
          outputs: [
            "Plan generated and reviewed in strict v1.0 scope (execution handler compiled out). Zero bytes written.",
          ],
        };
        setReport(previewRes);
        return;
      }
      let approvalId: string | undefined;
      if (!dryRun) {
        const issued = await issueDestructiveApproval({
          planRequest: {
            kind: "clone-migrate",
            source_device_id: sourceDeviceId,
            target_device_id: targetDeviceId,
            mode,
          },
          typedConfirmation: typedPhrase,
          externalCaveatAck: externalAck,
        });
        approvalId = issued.approvalId;
      }
      const res = await runCloneMigration({
        sourceDeviceId,
        targetDeviceId,
        mode,
        dryRun,
        typedConfirmation: typedPhrase,
        approvalId,
      });
      setReport(res);
      void refreshAuditData();
    } catch (err) {
      setError(formatIpcError(err));
    } finally {
      setBusy(false);
    }
  };

  const realReady =
    plan !== null &&
    plan.compatible &&
    (dryRun ||
      (typedPhrase.trim() === plan.confirmationPhrase &&
        (!plan.requiresExternalCaveatAck || externalAck)));

  return (
    <div className="d-flex flex-column gap-4">
      <div className="d-flex flex-wrap justify-content-between align-items-end gap-3">
        <div>
          <div className="xv-eyebrow">Migration Studio</div>
          <h1 className="xv-page-title">Disk Clone &amp; OS Migration</h1>
          <p className="small xv-text-secondary mb-0 mt-1">
            Intelligent used-space migration via GPT layout + <code>robocopy.exe</code> +
            isolated <code>bcdboot.exe /p</code>. Supports migrating to smaller SSDs when
            capacity exceeds used data + 4 GiB overhead.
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
                ? "Enable real execution"
                : "Disabled in strict v1.0 scope (compile with --features experimental-destructive-tools)"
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
          <strong>Least-Privilege Mode:</strong> The UI stays unelevated. Real Execution
          issues a single-use approval token and elevates only{" "}
          <code>portableos-worker.exe</code>.
        </div>
      )}

      <div className="xv-panel">
        <div className="xv-section-label">Operation Mode</div>
        <div className="row g-3 mb-4">
          <div className="col-md-6">
            <button
              type="button"
              className={`xv-mode-card ${mode === "os-migration" ? "xv-mode-card--active" : ""}`}
              aria-pressed={mode === "os-migration"}
              onClick={() => {
                setMode("os-migration");
                setPlan(null);
              }}
            >
              <div className="fw-semibold mb-1">OS Migration (Recommended)</div>
              <div className="small xv-text-secondary">
                Migrate Windows OS to a faster NVMe/SSD with isolated EFI/MSR/WinRE layout
                and fresh boot entries.
              </div>
            </button>
          </div>
          <div className="col-md-6">
            <button
              type="button"
              className={`xv-mode-card ${mode === "disk-clone" ? "xv-mode-card--active" : ""}`}
              aria-pressed={mode === "disk-clone"}
              onClick={() => {
                setMode("disk-clone");
                setPlan(null);
              }}
            >
              <div className="fw-semibold mb-1">Disk Clone</div>
              <div className="small xv-text-secondary">
                Clone full source OS volume and boot structure onto another physical disk
                safely (target system disk is hard-blocked).
              </div>
            </button>
          </div>
        </div>

        <div className="row g-3 align-items-end">
          <div className="col-lg-5">
            <label htmlFor="clone-source-select" className="xv-section-label">
              Source Disk
            </label>
            <select
              id="clone-source-select"
              className="form-select xv-select"
              value={sourceDeviceId}
              onChange={(e) => {
                setSourceDeviceId(e.target.value);
                setPlan(null);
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

          <div className="col-lg-5">
            <label htmlFor="clone-target-select" className="xv-section-label">
              Destination Disk (Erased in Real Mode)
            </label>
            <select
              id="clone-target-select"
              className="form-select xv-select"
              value={targetDeviceId}
              onChange={(e) => {
                setTargetDeviceId(e.target.value);
                setPlan(null);
              }}
            >
              <option value="">Select target disk…</option>
              {disks.map((d) => {
                const selectable =
                  isSelectableTarget(d) && d.fingerprint.deviceId !== sourceDeviceId;
                return (
                  <option
                    key={d.fingerprint.uniqueId}
                    value={d.fingerprint.deviceId}
                    disabled={!selectable}
                  >
                    Disk {d.fingerprint.diskNumber}: {d.fingerprint.model} —{" "}
                    {formatBytesGiB(d.fingerprint.capacityBytes)} (
                    {formatBusLabel(d.fingerprint.busType)})
                    {d.isSystemDisk ? " [LOCKED: System]" : ""}
                  </option>
                );
              })}
            </select>
          </div>

          <div className="col-lg-2">
            <button
              type="button"
              className="btn btn-sm xv-btn-primary-glow w-100"
              style={{ minHeight: "calc(1.5em + 0.75rem + 2px)" }}
              disabled={busy || !sourceDeviceId || !targetDeviceId}
              onClick={() => void handleGeneratePlan()}
            >
              {busy ? "Planning…" : "Generate Plan"}
            </button>
          </div>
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
            <div className="xv-section-label mb-0">
              Clone/Migration Plan — {plan.planId}
            </div>
            <span
              className={`xv-badge ${
                plan.compatible ? "xv-badge--safe" : "xv-badge--danger"
              }`}
            >
              {plan.compatible ? "Compatible" : "Blocked"}
            </span>
          </div>

          <div className="row g-3">
            <div className="col-md-4">
              <div className="xv-card">
                <div className="small xv-text-secondary">Source Volume</div>
                <div className="fw-bold">{plan.sourceOsDrive || "—"}</div>
                <div className="small xv-text-secondary">
                  Used: {formatBytesGiB(plan.sourceUsedBytes)}
                </div>
              </div>
            </div>
            <div className="col-md-4">
              <div className="xv-card">
                <div className="small xv-text-secondary">Minimum Required Target</div>
                <div className="fw-bold">{formatBytesGiB(plan.requiredTargetBytes)}</div>
                <div className="small xv-text-secondary">Includes 4 GiB overhead</div>
              </div>
            </div>
            <div className="col-md-4">
              <div className="xv-card">
                <div className="small xv-text-secondary">Target Capacity</div>
                <div className="fw-bold">
                  {formatBytesGiB(plan.targetFingerprint.capacityBytes)}
                </div>
                <div className="small xv-text-secondary font-monospace">
                  Disk {plan.targetFingerprint.diskNumber} ·{" "}
                  {plan.targetFingerprint.serial ?? "N/A"}
                </div>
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

          <div className="row g-3">
            <div className="col-lg-6">
              <div className="xv-card h-100">
                <div className="small fw-semibold mb-2">
                  Allowlisted Commands ({plan.commands.length})
                </div>
                <div className="d-flex flex-column gap-2">
                  {plan.commands.map((c, i) => (
                    <div key={`${c.stage}-${i}`} className="xv-cmd-item">
                      <div className="d-flex justify-content-between small fw-semibold font-monospace">
                        <span>
                          {i + 1}. {c.program}
                        </span>
                        <span
                          className={`xv-badge ${
                            c.destructive ? "xv-badge--warn" : "xv-badge--safe"
                          }`}
                        >
                          {c.stage}
                        </span>
                      </div>
                      <div
                        className="font-monospace xv-text-secondary mt-1"
                        style={{ fontSize: "0.72rem", overflowWrap: "anywhere" }}
                      >
                        {c.args.join(" ")}
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            </div>

            <div className="col-lg-6">
              <div className="xv-card h-100 d-flex flex-column gap-3">
                <div>
                  <div className="small fw-semibold mb-2">
                    Generated GPT DiskPart Script
                  </div>
                  <pre className="font-monospace xv-code-surface mb-0">
                    {plan.diskpartScript}
                  </pre>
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
                    <label htmlFor="clone-confirm-input" className="small fw-semibold text-danger">
                      Type <code>{plan.confirmationPhrase}</code> to erase target disk:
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
                    ? "Running…"
                    : dryRun
                      ? "Run Clone/Migration Dry-Run"
                      : `EXECUTE REAL ${mode === "disk-clone" ? "CLONE" : "MIGRATION"}`}
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      <DeploymentProgressCard progress={liveProgress} busy={busy && plan !== null} />

      {report && (
        <div className="xv-panel">
          <div className="d-flex justify-content-between align-items-center mb-2">
            <div className="xv-section-label mb-0">
              Execution Result — {report.planId}
            </div>
            <span className="xv-badge xv-badge--safe">
              {report.dryRun ? "Dry-Run Completed" : "REAL Execution Completed"}
            </span>
          </div>
          <ul className="small xv-text-secondary mb-0 ps-3">
            {report.outputs.map((line, i) => (
              <li key={i} className="font-monospace">
                {line}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
