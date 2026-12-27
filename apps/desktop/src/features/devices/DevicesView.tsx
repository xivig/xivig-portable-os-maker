import {
  formatBusLabel,
  formatBytesGiB,
  formatDiskSerial,
  isSelectableTarget,
} from "../../lib/format";
import { useAppStore } from "../../stores/appStore";

export function DevicesView() {
  const { disks, isScanningDisks, lastScanError, refreshDisks } = useAppStore();

  const totalParts = disks.reduce((acc, d) => acc + d.partitions.length, 0);
  const eligibleCount = disks.filter((d) => isSelectableTarget(d)).length;
  const lockedCount = disks.filter((d) => d.isSystemDisk || d.isBootDisk || d.isReadOnly).length;

  return (
    <div className="d-flex flex-column gap-2">
      <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
        <div className="min-w-0">
          <div className="xv-eyebrow">Storage Engine</div>
          <h1 className="xv-page-title mb-0">Devices &amp; Storage Health</h1>
          <p className="xv-text-secondary mb-0" style={{ fontSize: "0.76rem" }}>
            Read-only CIM enumeration bound by model, serial, capacity, bus &amp; GUID.
          </p>
        </div>
        <div className="d-flex flex-wrap align-items-center gap-2">
          <span className="xv-dt-pill xv-dt-pill--info">{disks.length} Disks</span>
          <span className="xv-dt-pill xv-dt-pill--safe">{eligibleCount} Eligible</span>
          {lockedCount > 0 && (
            <span className="xv-dt-pill xv-dt-pill--danger">{lockedCount} Locked</span>
          )}
          <button
            type="button"
            className="btn btn-sm xv-btn-ghost px-3 text-nowrap"
            disabled={isScanningDisks}
            onClick={() => void refreshDisks()}
          >
            {isScanningDisks ? "Scanning…" : "↻ Refresh Scan"}
          </button>
        </div>
      </div>

      {lastScanError && (
        <div className="alert alert-danger py-2 small mb-0" role="alert">
          {lastScanError}
        </div>
      )}

      <div className="xv-panel p-2 px-3">
        <div className="d-flex align-items-center justify-content-between gap-2 mb-1">
          <div className="xv-section-label mb-0">Physical Storage Device Health</div>
          <span className="xv-text-secondary font-monospace" style={{ fontSize: "0.7rem" }}>
            Hover Disk# / Serial for full ID
          </span>
        </div>
        <div className="table-responsive">
          <table className="table xv-table align-middle">
            <thead>
              <tr>
                <th>Disk</th>
                <th>Model</th>
                <th>Bus / Media</th>
                <th>Serial</th>
                <th>Size</th>
                <th>Table</th>
                <th>Health</th>
                <th>Temp / Wear</th>
                <th>Policy</th>
              </tr>
            </thead>
            <tbody>
              {disks.map((disk) => (
                <tr key={disk.fingerprint.uniqueId}>
                  <td
                    className="font-monospace small fw-semibold xv-text-secondary text-nowrap"
                    title={disk.fingerprint.deviceId}
                  >
                    #{disk.fingerprint.diskNumber}
                  </td>
                  <td
                    className="fw-semibold text-truncate"
                    style={{ maxWidth: 165 }}
                    title={disk.fingerprint.model}
                  >
                    {disk.fingerprint.model}
                  </td>
                  <td className="text-nowrap">
                    <span>{formatBusLabel(disk.fingerprint.busType)}</span>
                    <span className="xv-text-muted ms-1 text-uppercase" style={{ fontSize: "0.66rem" }}>
                      {disk.mediaType === "unknown" ? "—" : disk.mediaType}
                    </span>
                  </td>
                  <td
                    className="font-monospace small xv-text-secondary text-truncate"
                    style={{ maxWidth: 130 }}
                    title={disk.fingerprint.serial ?? "N/A"}
                  >
                    {formatDiskSerial(disk.fingerprint.serial)}
                  </td>
                  <td className="fw-medium font-monospace text-nowrap">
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
                  <td className="text-nowrap">
                    <span className="xv-badge xv-badge--safe text-capitalize">
                      {disk.healthStatus}
                    </span>
                  </td>
                  <td className="text-nowrap" style={{ minWidth: 96 }}>
                    {disk.tempCelsius === null && disk.wearPercent === null ? (
                      <span className="small xv-text-secondary">—</span>
                    ) : (
                      <div className="d-flex align-items-center gap-1">
                        {disk.tempCelsius !== null && (
                          <span className="font-monospace small">{disk.tempCelsius}°C</span>
                        )}
                        {disk.wearPercent !== null && (
                          <div className="d-flex align-items-center gap-1 flex-grow-1">
                            <div className="xv-meter flex-grow-1" style={{ height: 5, minWidth: 32 }}>
                              <div
                                className="xv-meter-fill"
                                style={{
                                  width: `${disk.wearPercent}%`,
                                  backgroundColor:
                                    disk.wearPercent > 60
                                      ? "var(--xv-amber)"
                                      : "var(--xv-accent)",
                                }}
                              />
                            </div>
                            <span className="xv-text-secondary font-monospace" style={{ fontSize: "0.7rem" }}>
                              {disk.wearPercent}%
                            </span>
                          </div>
                        )}
                      </div>
                    )}
                  </td>
                  <td className="text-nowrap">
                    {disk.isSystemDisk ? (
                      <span className="xv-badge xv-badge--danger">System</span>
                    ) : disk.isBootDisk ? (
                      <span className="xv-badge xv-badge--danger">Boot</span>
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
      </div>

      <div className="xv-panel p-2 px-3">
        <div className="d-flex align-items-center justify-content-between gap-2 mb-1">
          <div className="xv-section-label mb-0">Disks and Logical Partitions</div>
          <span className="xv-dt-pill xv-dt-pill--idle">{totalParts} Partitions</span>
        </div>
        <div className="table-responsive">
          <table className="table xv-table align-middle">
            <thead>
              <tr>
                <th>Model</th>
                <th>Partition</th>
                <th>Role</th>
                <th>Drive</th>
                <th>FS</th>
                <th>Size</th>
                <th>Offset</th>
                <th>Used (%)</th>
              </tr>
            </thead>
            <tbody>
              {disks.flatMap((disk) =>
                disk.partitions.map((part) => {
                  const usedPct =
                    part.sizeBytes > 0
                      ? Math.round((part.usedBytes / part.sizeBytes) * 100)
                      : 0;
                  return (
                    <tr key={part.id}>
                      <td
                        className="xv-text-secondary text-truncate"
                        style={{ maxWidth: 150 }}
                        title={disk.fingerprint.model}
                      >
                        {disk.fingerprint.model}
                      </td>
                      <td
                        className="fw-semibold text-truncate"
                        style={{ maxWidth: 150 }}
                        title={part.label}
                      >
                        {part.label}
                      </td>
                      <td className="text-uppercase small text-nowrap">{part.role}</td>
                      <td className="font-monospace fw-semibold text-nowrap">
                        {part.driveLetter ?? "—"}
                      </td>
                      <td className="text-nowrap">
                        <span className="xv-badge">{part.filesystem}</span>
                      </td>
                      <td className="font-monospace text-nowrap">
                        {formatBytesGiB(part.sizeBytes)}
                      </td>
                      <td className="font-monospace small xv-text-secondary text-nowrap">
                        {(part.offsetBytes / 1024 ** 2).toFixed(0)} MiB
                      </td>
                      <td className="text-nowrap" style={{ minWidth: 108 }}>
                        <div className="d-flex align-items-center gap-2">
                          <div className="xv-meter flex-grow-1" style={{ height: 6 }}>
                            <div
                              className="xv-meter-fill"
                              style={{
                                width: `${usedPct}%`,
                                backgroundColor:
                                  usedPct > 80
                                    ? "var(--xv-danger)"
                                    : usedPct > 50
                                      ? "var(--xv-amber)"
                                      : "var(--xv-accent)",
                              }}
                            />
                          </div>
                          <span
                            className="xv-text-secondary font-monospace"
                            style={{ fontSize: "0.72rem", minWidth: 28, textAlign: "right" }}
                          >
                            {usedPct}%
                          </span>
                        </div>
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
