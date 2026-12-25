import {
  formatBusLabel,
  formatBytesGiB,
  isSelectableTarget,
} from "../../lib/format";
import { useAppStore } from "../../stores/appStore";

function formatUptime(totalSeconds: number): string {
  const days = Math.floor(totalSeconds / 86400);
  const hours = Math.floor((totalSeconds % 86400) / 3600);
  const mins = Math.floor((totalSeconds % 3600) / 60);
  if (days > 0) return `${days}d ${hours}h ${mins}m`;
  if (hours > 0) return `${hours}h ${mins}m`;
  return `${mins}m`;
}

interface RadialRingProps {
  percent: number;
  gradientId: string;
  startColor: string;
  endColor: string;
  label: string;
}

function RadialRing({
  percent,
  gradientId,
  startColor,
  endColor,
  label,
}: RadialRingProps) {
  const clamped = Math.max(0, Math.min(100, percent));
  const r = 27;
  const circumference = 2 * Math.PI * r;
  const offset = circumference - (clamped / 100) * circumference;

  return (
    <div className="xv-ring-wrap">
      <svg width="68" height="68" viewBox="0 0 68 68" aria-hidden="true">
        <defs>
          <linearGradient id={gradientId} x1="0%" y1="0%" x2="100%" y2="100%">
            <stop offset="0%" stopColor={startColor} />
            <stop offset="100%" stopColor={endColor} />
          </linearGradient>
        </defs>
        <circle
          cx="34"
          cy="34"
          r={r}
          fill="none"
          stroke="var(--xv-ring-track)"
          strokeWidth="6"
        />
        <circle
          cx="34"
          cy="34"
          r={r}
          fill="none"
          stroke={`url(#${gradientId})`}
          strokeWidth="6"
          strokeLinecap="round"
          strokeDasharray={circumference}
          strokeDashoffset={offset}
          transform="rotate(-90 34 34)"
          style={{ transition: "stroke-dashoffset 0.5s cubic-bezier(0.22, 1, 0.36, 1)" }}
        />
      </svg>
      <div className="xv-ring-value">{label}</div>
    </div>
  );
}

export function DashboardView() {
  const {
    tauriAvailable,
    telemetry,
    telemetryError,
    isPollingTelemetry,
    disks,
    history,
    isScanningDisks,
    lastScanError,
    setActiveSection,
    refreshTelemetry,
    refreshDisks,
    refreshAuditData,
  } = useAppStore();

  const safeTargetCount = disks.filter((d) => isSelectableTarget(d)).length;
  const totalDiskBytes = disks.reduce(
    (sum, d) => sum + d.fingerprint.capacityBytes,
    0
  );
  const memPct =
    telemetry && telemetry.memoryTotalBytes > 0
      ? Math.round((telemetry.memoryUsedBytes / telemetry.memoryTotalBytes) * 100)
      : 0;
  const cpuPct = telemetry ? Math.round(telemetry.cpuLoadPercent) : 0;

  const handleRefreshAll = () => {
    void refreshTelemetry();
    void refreshDisks();
    void refreshAuditData();
  };

  return (
    <div className="d-flex flex-column gap-4">
      {/* Host Cockpit Header Banner */}
      <div className="xv-hero-card">
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-3">
          <div>
            <div className="xv-eyebrow">
              <span
                className="xv-status-dot xv-status-dot--live"
                style={{ backgroundColor: "var(--xv-accent-bright)" }}
              />
              Live Host Telemetry
            </div>
            <h1 className="xv-page-title">
              {telemetry ? telemetry.hostname : "Host System Telemetry"}
            </h1>
            <div className="small xv-text-secondary mt-1">
              {telemetry
                ? `${telemetry.osName} (${telemetry.osVersion}) · Uptime ${formatUptime(telemetry.uptimeSeconds)}`
                : tauriAvailable
                  ? "Sampling live Windows CIM telemetry…"
                  : "Browser preview has no OS access — launch the desktop .exe for real-time telemetry."}
            </div>
          </div>

          <div className="d-flex flex-wrap align-items-center gap-2">
            {telemetry && (
              <span
                className={`xv-badge ${
                  telemetry.isElevated ? "xv-badge--safe" : "xv-badge--warn"
                }`}
              >
                {telemetry.isElevated ? "Administrator" : "Standard User"}
              </span>
            )}
            {telemetry && (
              <span className="xv-badge xv-badge--info">
                {telemetry.isWinpe ? "WinPE Environment" : "Windows Host"}
              </span>
            )}
            <button
              type="button"
              className="btn btn-sm xv-btn-ghost px-3"
              onClick={handleRefreshAll}
              disabled={isScanningDisks || isPollingTelemetry}
            >
              {isScanningDisks || isPollingTelemetry ? "Refreshing…" : "Refresh Live Data"}
            </button>
          </div>
        </div>
      </div>

      {(telemetryError || lastScanError) && (
        <div className="alert alert-danger py-2 small mb-0" role="alert">
          {telemetryError && <div>Telemetry: {telemetryError}</div>}
          {lastScanError && <div>Storage scan: {lastScanError}</div>}
        </div>
      )}

      {/* Live hardware KPI row with SVG radial rings */}
      <div className="row g-3">
        <div className="col-xl-3 col-md-6">
          <div className="xv-kpi-card d-flex flex-column justify-content-between gap-2">
            <div className="d-flex justify-content-between align-items-start gap-2">
              <div className="min-w-0">
                <div className="small xv-text-secondary fw-semibold">CPU Usage</div>
                <div className="xv-kpi-value mt-2" style={{ fontSize: "1.45rem" }}>
                  {telemetry
                    ? cpuPct > 85
                      ? "High Load"
                      : cpuPct > 60
                        ? "Elevated"
                        : "Optimal"
                    : "—"}
                </div>
                <span className="xv-badge mt-2">
                  {telemetry ? `${telemetry.cpuCores} Threads` : "—"}
                </span>
              </div>
              <RadialRing
                percent={cpuPct}
                gradientId="xv-ring-cpu"
                startColor={cpuPct > 85 ? "#ef4444" : "#6366f1"}
                endColor={cpuPct > 85 ? "#f59e0b" : "#38bdf8"}
                label={telemetry ? `${cpuPct}%` : "—"}
              />
            </div>
            <div className="small xv-text-secondary text-truncate">
              {telemetry ? telemetry.cpuName : "Waiting for live sample"}
            </div>
          </div>
        </div>

        <div className="col-xl-3 col-md-6">
          <div className="xv-kpi-card xv-kpi-card--cyan d-flex flex-column justify-content-between gap-2">
            <div className="d-flex justify-content-between align-items-start gap-2">
              <div className="min-w-0">
                <div className="small xv-text-secondary fw-semibold">Memory (RAM)</div>
                <div className="xv-kpi-value mt-2" style={{ fontSize: "1.55rem" }}>
                  {telemetry ? formatBytesGiB(telemetry.memoryUsedBytes) : "—"}
                </div>
                <span className="xv-badge xv-badge--info mt-2">
                  {telemetry
                    ? memPct > 85
                      ? "Pressure"
                      : "Healthy"
                    : "—"}
                </span>
              </div>
              <RadialRing
                percent={memPct}
                gradientId="xv-ring-mem"
                startColor={memPct > 85 ? "#f59e0b" : "#0ea5e9"}
                endColor={memPct > 85 ? "#ef4444" : "#10b981"}
                label={telemetry ? `${memPct}%` : "—"}
              />
            </div>
            <div className="small xv-text-secondary">
              {telemetry
                ? `of ${formatBytesGiB(telemetry.memoryTotalBytes)} total`
                : "Waiting for live sample"}
            </div>
          </div>
        </div>

        <div className="col-xl-3 col-md-6">
          <div className="xv-kpi-card d-flex flex-column justify-content-between">
            <div>
              <div className="d-flex justify-content-between align-items-center mb-1">
                <span className="small xv-text-secondary fw-semibold">Physical Disks</span>
                <span className="xv-badge xv-badge--safe">
                  {safeTargetCount} Eligible
                </span>
              </div>
              <div className="xv-kpi-value my-2">{disks.length}</div>
              <div className="small xv-text-secondary mb-3">
                {disks.length > 0
                  ? `${formatBytesGiB(totalDiskBytes)} total capacity`
                  : tauriAvailable
                    ? "Scanning physical storage…"
                    : "No live disks in browser preview"}
              </div>
            </div>
            <div className="xv-meter">
              <div
                className="xv-meter-fill"
                style={{
                  width: `${disks.length > 0 ? Math.round((safeTargetCount / disks.length) * 100) : 0}%`,
                  background: "linear-gradient(90deg, var(--xv-accent), var(--xv-cyan))",
                }}
              />
            </div>
          </div>
        </div>

        <div className="col-xl-3 col-md-6">
          <div className="xv-kpi-card xv-kpi-card--orchid d-flex flex-column justify-content-between">
            <div>
              <div className="d-flex justify-content-between align-items-center mb-1">
                <span className="small xv-text-secondary fw-semibold">Audit History</span>
                <span className="xv-badge">Live JSONL</span>
              </div>
              <div className="xv-kpi-value my-2">{history.length}</div>
              <div className="small xv-text-secondary mb-3">
                {history.length > 0
                  ? "Recorded deployment checks"
                  : "No jobs logged yet"}
              </div>
            </div>
            <div className="xv-meter">
              <div
                className="xv-meter-fill"
                style={{
                  width: history.length > 0 ? "100%" : "0%",
                  background: "linear-gradient(90deg, var(--xv-orchid), var(--xv-accent))",
                }}
              />
            </div>
          </div>
        </div>
      </div>

      {/* Live detected storage table */}
      <div className="xv-panel">
        <div className="d-flex justify-content-between align-items-center mb-3">
          <div className="xv-section-label mb-0">Live Connected Storage Devices</div>
          <button
            type="button"
            className="btn btn-sm xv-btn-ghost px-3"
            onClick={() => setActiveSection("devices")}
          >
            Full Disk Health →
          </button>
        </div>

        {disks.length === 0 ? (
          <div className="xv-empty-state">
            <div className="small xv-text-secondary">
              {isScanningDisks
                ? "Querying physical disks via read-only Windows Storage CIM…"
                : tauriAvailable
                  ? "No disks returned yet. Click Refresh Live Data or check elevated permissions."
                  : "Launch Xivig PortableOS desktop (.exe) to inspect real connected storage devices."}
            </div>
          </div>
        ) : (
          <div className="table-responsive">
            <table className="table xv-table align-middle">
              <thead>
                <tr>
                  <th>Model</th>
                  <th>Bus</th>
                  <th>Device ID</th>
                  <th>Serial</th>
                  <th>Capacity</th>
                  <th>Table</th>
                  <th>Partitions</th>
                  <th>Policy</th>
                </tr>
              </thead>
              <tbody>
                {disks.map((disk) => (
                  <tr key={disk.fingerprint.uniqueId}>
                    <td className="fw-semibold">{disk.fingerprint.model}</td>
                    <td>{formatBusLabel(disk.fingerprint.busType)}</td>
                    <td className="font-monospace small xv-text-secondary">
                      {disk.fingerprint.deviceId}
                    </td>
                    <td className="font-monospace small xv-text-secondary">
                      {disk.fingerprint.serial ?? "N/A"}
                    </td>
                    <td className="fw-medium">
                      {formatBytesGiB(disk.fingerprint.capacityBytes)}
                    </td>
                    <td>
                      <span
                        className={`xv-badge ${
                          disk.partitionStyle === "MBR" ? "xv-badge--warn" : ""
                        }`}
                      >
                        {disk.partitionStyle}
                      </span>
                    </td>
                    <td className="font-monospace">{disk.partitions.length}</td>
                    <td>
                      {disk.isSystemDisk ? (
                        <span className="xv-badge xv-badge--danger">Locked: System</span>
                      ) : disk.isBootDisk ? (
                        <span className="xv-badge xv-badge--danger">Locked: Boot</span>
                      ) : disk.isReadOnly ? (
                        <span className="xv-badge xv-badge--danger">Read-Only</span>
                      ) : disk.isExternal ? (
                        <span className="xv-badge xv-badge--warn">External</span>
                      ) : (
                        <span className="xv-badge xv-badge--safe">Eligible</span>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* Quick actions */}
      <div className="row g-3">
        <div className="col-md-4">
          <div className="xv-card xv-card--interactive h-100 d-flex flex-column justify-content-between">
            <div>
              <div className="xv-eyebrow mb-1">Deployment</div>
              <h2 className="h6 fw-bold mb-1">OS Deployment Planner</h2>
              <p className="small xv-text-secondary mb-3">
                Verify compatibility, inspect Before / After layouts, and deploy Windows or
                Linux with identity locks.
              </p>
            </div>
            <button
              type="button"
              className="btn btn-sm xv-btn-primary-glow align-self-start px-3"
              onClick={() => setActiveSection("deploy")}
            >
              Open Deploy Wizard
            </button>
          </div>
        </div>

        <div className="col-md-4">
          <div className="xv-card xv-card--interactive h-100 d-flex flex-column justify-content-between">
            <div>
              <div className="xv-eyebrow mb-1" style={{ color: "var(--xv-cyan)" }}>
                Migration
              </div>
              <h2 className="h6 fw-bold mb-1">Clone &amp; Migrate</h2>
              <p className="small xv-text-secondary mb-3">
                Used-space migration to faster NVMe/SSD drives with isolated UEFI boot
                configuration.
              </p>
            </div>
            <button
              type="button"
              className="btn btn-sm xv-btn-ghost align-self-start px-3"
              onClick={() => setActiveSection("clone")}
            >
              Open Clone Studio →
            </button>
          </div>
        </div>

        <div className="col-md-4">
          <div className="xv-card xv-card--interactive h-100 d-flex flex-column justify-content-between">
            <div>
              <div className="xv-eyebrow mb-1" style={{ color: "var(--xv-success-bright)" }}>
                Observability
              </div>
              <h2 className="h6 fw-bold mb-1">History &amp; Recovery</h2>
              <p className="small xv-text-secondary mb-3">
                {telemetry
                  ? `Last live sample: ${telemetry.sampledAtUtc}`
                  : "Audit records persist to %LOCALAPPDATA%\\XivigPortableOS\\jobs.jsonl."}
              </p>
            </div>
            <div className="d-flex gap-2">
              <button
                type="button"
                className="btn btn-sm xv-btn-ghost"
                onClick={() => setActiveSection("history")}
              >
                History
              </button>
              <button
                type="button"
                className="btn btn-sm xv-btn-ghost"
                onClick={() => setActiveSection("recovery")}
              >
                Recovery
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
