import {
  formatBusLabel,
  formatBytesGiB,
  formatDiskSerial,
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

function formatTotalStorage(bytes: number): string {
  const gib = bytes / 1024 ** 3;
  if (gib >= 1024) {
    return `${(gib / 1024).toFixed(2)} TiB`;
  }
  return `${gib.toLocaleString(undefined, { maximumFractionDigits: 1 })} GiB`;
}

function formatSampleTime(iso?: string): string {
  if (!iso) return "Waiting for sample";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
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
          style={{ transition: "stroke-dashoffset 0.55s cubic-bezier(0.22, 1, 0.36, 1)" }}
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
    disks,
    history,
    isScanningDisks,
    isManualRefreshing,
    lastScanError,
    setActiveSection,
    setMultibootSubTab,
    setBackupSubTab,
    refreshDashboardManual,
  } = useAppStore();

  const safeTargetCount = disks.filter((d) => isSelectableTarget(d)).length;
  const protectedCount = Math.max(0, disks.length - safeTargetCount);
  const totalDiskBytes = disks.reduce(
    (sum, d) => sum + d.fingerprint.capacityBytes,
    0
  );
  const memPct =
    telemetry && telemetry.memoryTotalBytes > 0
      ? Math.round((telemetry.memoryUsedBytes / telemetry.memoryTotalBytes) * 100)
      : 0;
  const cpuPct = telemetry ? Math.round(telemetry.cpuLoadPercent) : 0;
  const passedJobs = history.filter(
    (h) => h.status.toLowerCase() === "completed"
  ).length;
  const auditPassPct =
    history.length > 0 ? Math.round((passedJobs / history.length) * 100) : 0;

  return (
    <div className="d-flex flex-column gap-3">
      {/* Steady, non-shifting Host Cockpit Banner */}
      <div className="xv-hero-card">
        <div className="d-flex flex-wrap flex-lg-nowrap justify-content-between align-items-center gap-3">
          <div className="d-flex align-items-center gap-3 min-w-0">
            <div className="xv-host-icon" aria-hidden="true">
              <svg
                width="22"
                height="22"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.9"
                strokeLinecap="round"
                strokeLinejoin="round"
              >
                <rect x="2" y="3" width="20" height="14" rx="2" />
                <path d="M8 21h8" />
                <path d="M12 17v4" />
                <path d="M6 10h2.5l1.5-2.5 2.5 5 1.5-2.5H18" />
              </svg>
            </div>
            <div className="min-w-0">
              <div className="xv-eyebrow mb-1">
                <span
                  className="xv-status-dot xv-status-dot--live"
                  style={{ backgroundColor: "var(--xv-accent-bright)" }}
                />
                Live Host Telemetry
              </div>
              <h1 className="xv-page-title text-truncate mb-1">
                {telemetry ? telemetry.hostname : "Host System Telemetry"}
              </h1>
              {telemetry ? (
                <div className="xv-host-meta-row">
                  <span className="xv-host-chip">
                    {telemetry.osName}
                    <span className="xv-host-chip-muted">({telemetry.osVersion})</span>
                  </span>
                  <span className="xv-host-chip xv-host-chip--mono">
                    <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                      <circle cx="12" cy="12" r="9" />
                      <path d="M12 7v5l3 2" />
                    </svg>
                    Uptime {formatUptime(telemetry.uptimeSeconds)}
                  </span>
                  <span className="xv-host-chip xv-host-chip--mono">
                    <span className="xv-host-sync-dot" aria-hidden="true" />
                    {formatSampleTime(telemetry.sampledAtUtc)}
                  </span>
                </div>
              ) : (
                <div className="small xv-text-secondary">
                  {tauriAvailable
                    ? "Sampling live Windows CIM telemetry…"
                    : "Browser preview has no OS access — launch the desktop .exe for real-time telemetry."}
                </div>
              )}
            </div>
          </div>

          <div className="d-flex flex-wrap flex-md-nowrap align-items-center gap-2 flex-shrink-0">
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
                {telemetry.isWinpe ? "WinPE" : "Windows Host"}
              </span>
            )}
            <button
              type="button"
              className="btn btn-sm xv-btn-ghost px-3 d-inline-flex align-items-center gap-2"
              style={{ minWidth: 132, justifyContent: "center" }}
              onClick={() => void refreshDashboardManual()}
              disabled={isManualRefreshing}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2.2"
                strokeLinecap="round"
                strokeLinejoin="round"
                className={isManualRefreshing ? "xv-spin" : ""}
              >
                <path d="M21 12a9 9 0 1 1-2.64-6.36" />
                <path d="M21 3v6h-6" />
              </svg>
              <span>{isManualRefreshing ? "Syncing…" : "Refresh Data"}</span>
            </button>
          </div>
        </div>
      </div>

      {(telemetryError || lastScanError) && (
        <div className="alert alert-danger py-2 small mb-0 rounded-3" role="alert">
          {telemetryError && <div>Telemetry: {telemetryError}</div>}
          {lastScanError && <div>Storage scan: {lastScanError}</div>}
        </div>
      )}

      {/* Symmetrical Executive KPI Grid */}
      <div className="row g-3">
        <div className="col-xl-3 col-md-6">
          <div className="xv-kpi-card d-flex flex-column justify-content-between gap-2">
            <div className="d-flex justify-content-between align-items-start gap-2">
              <div className="min-w-0">
                <div className="small xv-text-secondary fw-semibold">CPU Load</div>
                <div className="xv-kpi-value mt-2">
                  {telemetry ? `${cpuPct}%` : "—"}
                </div>
                <div className="d-flex flex-wrap gap-1 mt-2">
                  <span
                    className={`xv-badge ${
                      !telemetry
                        ? ""
                        : cpuPct > 85
                          ? "xv-badge--danger"
                          : cpuPct > 60
                            ? "xv-badge--warn"
                            : "xv-badge--safe"
                    }`}
                  >
                    {telemetry
                      ? cpuPct > 85
                        ? "High Load"
                        : cpuPct > 60
                          ? "Elevated"
                          : "Optimal"
                      : "Pending"}
                  </span>
                </div>
              </div>
              <RadialRing
                percent={cpuPct}
                gradientId="xv-ring-cpu"
                startColor={cpuPct > 85 ? "#ef4444" : "#6366f1"}
                endColor={cpuPct > 85 ? "#f59e0b" : "#38bdf8"}
                label={telemetry ? `${telemetry.cpuCores}T` : "—"}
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
                <div className="xv-kpi-value mt-2" style={{ fontSize: "1.52rem" }}>
                  {telemetry ? formatBytesGiB(telemetry.memoryUsedBytes) : "—"}
                </div>
                <div className="mt-2">
                  <span
                    className={`xv-badge ${
                      !telemetry
                        ? ""
                        : memPct > 85
                          ? "xv-badge--warn"
                          : "xv-badge--info"
                    }`}
                  >
                    {telemetry ? (memPct > 85 ? "Pressure" : "Healthy") : "Pending"}
                  </span>
                </div>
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
          <div className="xv-kpi-card d-flex flex-column justify-content-between gap-2">
            <div>
              <div className="d-flex justify-content-between align-items-center gap-2 mb-1">
                <span className="small xv-text-secondary fw-semibold">Physical Disks</span>
                <span className="xv-badge xv-badge--safe">
                  {safeTargetCount} Eligible
                </span>
              </div>
              <div className="d-flex align-items-baseline gap-2 my-2">
                <span className="xv-kpi-value">{disks.length}</span>
                {protectedCount > 0 && (
                  <span className="small xv-text-secondary">
                    · {protectedCount} locked
                  </span>
                )}
              </div>
              <div className="small xv-text-secondary mb-3">
                {disks.length > 0
                  ? `${formatTotalStorage(totalDiskBytes)} total capacity`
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
          <div className="xv-kpi-card xv-kpi-card--orchid d-flex flex-column justify-content-between gap-2">
            <div>
              <div className="d-flex justify-content-between align-items-center gap-2 mb-1">
                <span className="small xv-text-secondary fw-semibold">Audit Trail</span>
                <span className="xv-badge xv-badge--info">SHA-256 Chain</span>
              </div>
              <div className="d-flex align-items-baseline gap-2 my-2">
                <span className="xv-kpi-value">{history.length}</span>
                {history.length > 0 && (
                  <span className="small xv-text-secondary">
                    · {auditPassPct}% ok
                  </span>
                )}
              </div>
              <div className="small xv-text-secondary mb-3">
                {history.length > 0
                  ? `${passedJobs} completed · ${history.length - passedJobs} other`
                  : "No jobs logged yet"}
              </div>
            </div>
            <div className="xv-meter">
              <div
                className="xv-meter-fill"
                style={{
                  width: `${history.length > 0 ? Math.max(8, auditPassPct) : 0}%`,
                  background: "linear-gradient(90deg, var(--xv-success), var(--xv-accent))",
                }}
              />
            </div>
          </div>
        </div>
      </div>

      {/* Live Connected Storage Devices */}
      <div className="xv-panel p-2 px-3">
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-2 mb-2">
          <div>
            <div className="xv-section-label mb-0">Live Connected Storage Devices</div>
            <div className="xv-text-secondary" style={{ fontSize: "0.74rem" }}>
              Hot-plug monitor active · System &amp; boot disks hard-locked
            </div>
          </div>
          <button
            type="button"
            className="btn btn-sm xv-btn-ghost py-1 px-3"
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
                  ? "No disks returned yet. Click Refresh Data or check permissions."
                  : "Launch Xivig OS Studio desktop (.exe) to inspect real connected storage devices."}
            </div>
          </div>
        ) : (
          <div className="table-responsive">
            <table className="table xv-table align-middle">
              <thead>
                <tr>
                  <th>Model</th>
                  <th>Bus</th>
                  <th>Disk</th>
                  <th>Serial</th>
                  <th>Capacity</th>
                  <th>Table</th>
                  <th>Parts</th>
                  <th>Policy</th>
                </tr>
              </thead>
              <tbody>
                {disks.map((disk) => (
                  <tr key={disk.fingerprint.uniqueId}>
                    <td
                      className="fw-semibold text-truncate"
                      style={{ maxWidth: 185 }}
                      title={disk.fingerprint.model}
                    >
                      {disk.fingerprint.model}
                    </td>
                    <td className="text-nowrap">{formatBusLabel(disk.fingerprint.busType)}</td>
                    <td
                      className="font-monospace small xv-text-secondary text-nowrap"
                      title={disk.fingerprint.deviceId}
                    >
                      #{disk.fingerprint.diskNumber}
                    </td>
                    <td
                      className="font-monospace small xv-text-secondary text-truncate"
                      style={{ maxWidth: 170 }}
                      title={disk.fingerprint.serial ?? "N/A"}
                    >
                      {formatDiskSerial(disk.fingerprint.serial)}
                    </td>
                    <td className="fw-medium text-nowrap">
                      {formatBytesGiB(disk.fingerprint.capacityBytes)}
                    </td>
                    <td className="text-nowrap">
                      <span
                        className={`xv-badge ${
                          disk.partitionStyle === "MBR" ? "xv-badge--warn" : ""
                        }`}
                      >
                        {disk.partitionStyle}
                      </span>
                    </td>
                    <td className="font-monospace text-nowrap">{disk.partitions.length}</td>
                    <td className="text-nowrap">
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

      {/* Executive Workstation Launchpad */}
      <div className="row g-3">
        <div className="col-xl-3 col-md-6">
          <div className="xv-card xv-card--interactive h-100 d-flex flex-column justify-content-between">
            <div>
              <div className="xv-eyebrow mb-1">Deployment</div>
              <h2 className="h6 fw-bold mb-1">Deploy OS</h2>
              <p className="small xv-text-secondary mb-3">
                UEFI/GPT Windows installer with layout preview &amp; identity lock.
              </p>
            </div>
            <button
              type="button"
              className="btn btn-sm xv-btn-primary-glow align-self-center px-3"
              onClick={() => setActiveSection("deploy")}
            >
              Open Wizard
            </button>
          </div>
        </div>

        <div className="col-xl-3 col-md-6">
          <div className="xv-card xv-card--interactive h-100 d-flex flex-column justify-content-between">
            <div>
              <div className="xv-eyebrow mb-1" style={{ color: "var(--xv-cyan)" }}>
                Multiboot
              </div>
              <h2 className="h6 fw-bold mb-1">Multiboot USB</h2>
              <p className="small xv-text-secondary mb-3">
                Verified Ventoy 1.1.19 bootloader, `/NOSB` toggle &amp; ISO library.
              </p>
            </div>
            <button
              type="button"
              className="btn btn-sm xv-btn-ghost align-self-center px-3"
              onClick={() => setMultibootSubTab("bootloader")}
            >
              Open Multiboot →
            </button>
          </div>
        </div>

        <div className="col-xl-3 col-md-6">
          <div className="xv-card xv-card--interactive h-100 d-flex flex-column justify-content-between">
            <div>
              <div className="xv-eyebrow mb-1" style={{ color: "var(--xv-success-bright)" }}>
                Protection
              </div>
              <h2 className="h6 fw-bold mb-1">Backup &amp; Restore</h2>
              <p className="small xv-text-secondary mb-3">
                WAL-journaled `.zip` backups, SHA-256 verify &amp; conflict preview.
              </p>
            </div>
            <button
              type="button"
              className="btn btn-sm xv-btn-ghost align-self-center px-3"
              onClick={() => setBackupSubTab("overview")}
            >
              Drive Tools →
            </button>
          </div>
        </div>

        <div className="col-xl-3 col-md-6">
          <div className="xv-card xv-card--interactive h-100 d-flex flex-column justify-content-between">
            <div>
              <div className="xv-eyebrow mb-1">Migration</div>
              <h2 className="h6 fw-bold mb-1">Clone &amp; Recovery</h2>
              <p className="small xv-text-secondary mb-3">
                File-level OS migration, audit chain &amp; interrupted checkpoints.
              </p>
            </div>
            <div className="d-flex flex-wrap justify-content-center gap-2">
              <button
                type="button"
                className="btn btn-sm xv-btn-ghost px-3"
                onClick={() => setActiveSection("clone")}
              >
                Migrate
              </button>
              <button
                type="button"
                className="btn btn-sm xv-btn-ghost px-3"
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
