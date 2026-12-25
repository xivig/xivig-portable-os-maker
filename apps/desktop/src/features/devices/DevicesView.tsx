import { formatBusLabel, formatBytesGiB } from "../../lib/format";
import { useAppStore } from "../../stores/appStore";

export function DevicesView() {
  const { disks, isScanningDisks, lastScanError, refreshDisks } = useAppStore();

  return (
    <div className="d-flex flex-column gap-4">
      <div className="d-flex flex-wrap justify-content-between align-items-end gap-3">
        <div>
          <div className="xv-eyebrow">Storage Engine</div>
          <h1 className="xv-page-title">Devices &amp; Storage Health</h1>
          <p className="small xv-text-secondary mb-0 mt-1">
            Read-only enumeration. Disks are always identified by model, serial, capacity,
            connection bus, and persistent GUID — never by drive letter alone.
          </p>
        </div>
        <button
          type="button"
          className="btn btn-sm xv-btn-ghost px-3"
          disabled={isScanningDisks}
          onClick={() => void refreshDisks()}
        >
          {isScanningDisks ? "Scanning…" : "Refresh Scan (Read-Only)"}
        </button>
      </div>

      {lastScanError && (
        <div className="alert alert-danger py-2 small mb-0" role="alert">
          {lastScanError}
        </div>
      )}

      <div className="xv-panel">
        <div className="xv-section-label">Physical Storage Device Health</div>
        <div className="table-responsive">
          <table className="table xv-table align-middle">
            <thead>
              <tr>
                <th>Model</th>
                <th>Bus</th>
                <th>Media</th>
                <th>Device ID</th>
                <th>Serial</th>
                <th>Capacity</th>
                <th>Table</th>
                <th>Health</th>
                <th>Temp</th>
                <th>Wear</th>
                <th>Policy</th>
              </tr>
            </thead>
            <tbody>
              {disks.map((disk) => (
                <tr key={disk.fingerprint.uniqueId}>
                  <td className="fw-semibold">{disk.fingerprint.model}</td>
                  <td>{formatBusLabel(disk.fingerprint.busType)}</td>
                  <td className="text-uppercase small xv-text-secondary">
                    {disk.mediaType}
                  </td>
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
                  <td>
                    <span className="xv-badge xv-badge--safe text-capitalize">
                      {disk.healthStatus}
                    </span>
                  </td>
                  <td className="font-monospace">
                    {disk.tempCelsius !== null ? `${disk.tempCelsius}°C` : "—"}
                  </td>
                  <td style={{ minWidth: 110 }}>
                    {disk.wearPercent !== null ? (
                      <div className="d-flex align-items-center gap-2">
                        <div className="xv-meter flex-grow-1">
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
                        <span className="small xv-text-secondary font-monospace">
                          {disk.wearPercent}%
                        </span>
                      </div>
                    ) : (
                      <span className="small xv-text-secondary">—</span>
                    )}
                  </td>
                  <td>
                    {disk.isSystemDisk ? (
                      <span className="xv-badge xv-badge--danger">Locked: System</span>
                    ) : disk.isBootDisk ? (
                      <span className="xv-badge xv-badge--danger">Locked: Boot</span>
                    ) : disk.isReadOnly ? (
                      <span className="xv-badge xv-badge--danger">Read-Only</span>
                    ) : disk.isExternal ? (
                      <span className="xv-badge xv-badge--warn">External (Caveat)</span>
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

      <div className="xv-panel">
        <div className="xv-section-label">Disks and Logical Partitions</div>
        <div className="table-responsive">
          <table className="table xv-table align-middle">
            <thead>
              <tr>
                <th>Model</th>
                <th>Partition</th>
                <th>Role</th>
                <th>Drive</th>
                <th>Filesystem</th>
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
                      <td className="xv-text-secondary">{disk.fingerprint.model}</td>
                      <td className="fw-semibold">{part.label}</td>
                      <td className="text-uppercase small">{part.role}</td>
                      <td className="font-monospace">{part.driveLetter ?? "—"}</td>
                      <td>
                        <span className="xv-badge">{part.filesystem}</span>
                      </td>
                      <td>{formatBytesGiB(part.sizeBytes)}</td>
                      <td className="font-monospace small xv-text-secondary">
                        {(part.offsetBytes / 1024 ** 2).toFixed(0)} MiB
                      </td>
                      <td style={{ minWidth: 120 }}>
                        <div className="d-flex align-items-center gap-2">
                          <div className="xv-meter flex-grow-1">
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
                          <span className="small xv-text-secondary font-monospace">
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
