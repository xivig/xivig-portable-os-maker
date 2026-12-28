import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { formatBusLabel, formatDiskSerial, isSelectableTarget } from "../../lib/format";
import type { DiskInfo, PartitionInfo, PartitionRole } from "../../types";

export type PartitionWorkspaceAction =
  | "create-partition"
  | "format-partition"
  | "resize-partition"
  | "delete-partition"
  | "convert-style"
  | "assign-drive-letter"
  | "remove-drive-letter"
  | "clean-disk";

export interface ResizePreviewState {
  deviceId: string;
  partitionNumber: number;
  mode: "shrink" | "extend";
  amountMiB: number;
}

interface PartitionsWorkspaceLayoutProps {
  disks: DiskInfo[];
  selectedDisk: DiskInfo | undefined;
  selectedPartNum: number;
  activeTab: PartitionWorkspaceAction;
  resizePreview?: ResizePreviewState | null;
  onSelectDisk: (deviceId: string) => void;
  onSelectPartition: (deviceId: string, partitionNumber: number, letter?: string | null) => void;
  onChooseAction: (action: PartitionWorkspaceAction) => void;
  onOpenClone: () => void;
}

interface ContextMenuState {
  x: number;
  y: number;
  deviceId: string;
  diskNumber: number;
  locked: boolean;
  label: string;
}

const CONTEXT_MENU_GROUPS: {
  id: PartitionWorkspaceAction;
  label: string;
  destructive?: boolean;
  dividerBefore?: boolean;
  icon: React.ReactNode;
}[] = [
  {
    id: "create-partition",
    label: "Create",
    icon: (
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round">
        <path d="M8 3.2v9.6M3.2 8h9.6" />
      </svg>
    ),
  },
  {
    id: "format-partition",
    label: "Format",
    icon: (
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
        <rect x="2.5" y="2.5" width="11" height="11" rx="2" />
        <path d="M2.5 6.5h11M6.5 6.5v7" />
      </svg>
    ),
  },
  {
    id: "resize-partition",
    label: "Resize",
    icon: (
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
        <path d="M2.5 8h11M5 5.5 2.5 8 5 10.5M11 5.5 13.5 8 11 10.5" />
      </svg>
    ),
  },
  {
    id: "delete-partition",
    label: "Delete",
    destructive: true,
    icon: (
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
        <path d="M2.8 4.3h10.4M6 4.3V2.8h4v1.5M4.5 4.3l.6 8.8h5.8l.6-8.8" />
      </svg>
    ),
  },
  {
    id: "convert-style",
    label: "GPT / MBR",
    dividerBefore: true,
    icon: (
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
        <path d="M13 6A5 5 0 0 0 4.3 4.3L3 5.5M3 2.5v3h3" />
        <path d="M3 10a5 5 0 0 0 8.7 1.7l1.3-1.2M13 13.5v-3h-3" />
      </svg>
    ),
  },
  {
    id: "assign-drive-letter",
    label: "Assign Letter",
    icon: (
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
        <path d="M2.5 4h11v8h-11z" />
        <path d="M5.5 9.5 7.5 6l2 3.5M6.2 8.4h2.6" />
      </svg>
    ),
  },
  {
    id: "remove-drive-letter",
    label: "Remove Letter",
    icon: (
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
        <path d="M2.5 4h11v8h-11z" />
        <path d="M5.5 8h5" />
      </svg>
    ),
  },
];

function formatCompactSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const tb = bytes / 1024 ** 4;
  if (tb >= 1) return `${tb.toFixed(2)} TB`;
  const gb = bytes / 1024 ** 3;
  if (gb >= 1) return `${gb.toFixed(gb >= 100 ? 1 : 2)} GB`;
  const mb = bytes / 1024 ** 2;
  return `${mb.toFixed(0)} MB`;
}

function formatDiskBadge(disk: DiskInfo): { tag: string; tone: "hdd" | "ssd" | "nvme" | "usb" } {
  if (disk.fingerprint.busType === "nvme") return { tag: "NVMe", tone: "nvme" };
  if (disk.fingerprint.busType === "usb" || disk.isRemovable) return { tag: "USB", tone: "usb" };
  if (disk.mediaType === "ssd") return { tag: "SSD", tone: "ssd" };
  return { tag: "HDD", tone: "hdd" };
}

function formatStyleLabel(disk: DiskInfo): string {
  switch (disk.partitionStyle) {
    case "GPT":
      return "Basic GPT";
    case "MBR":
      return "Basic MBR";
    case "UNINITIALIZED":
      return "Uninitialized";
    default:
      return "Unknown";
  }
}

function formatRoleLabel(role: PartitionRole): string {
  switch (role) {
    case "efi":
      return "EFI";
    case "msr":
      return "MSR";
    case "os":
      return "Primary / OS";
    case "recovery":
      return "Recovery";
    case "swap":
      return "Swap";
    case "unallocated":
      return "Unallocated";
    default:
      return "Primary";
  }
}

function partitionStatusFlags(p: PartitionInfo): string {
  if (p.isSystem && p.isBoot) return "System, Boot";
  if (p.isSystem) return "System";
  if (p.isBoot) return "Boot";
  return "None";
}

function freeBytes(p: PartitionInfo): number | null {
  if (p.usedBytes <= 0 && p.filesystem === "RAW") return null;
  if (p.usedBytes < 0 || p.usedBytes > p.sizeBytes) return null;
  return Math.max(0, p.sizeBytes - p.usedBytes);
}

function DriveGlyph({ badge }: { badge: { tag: string; tone: "hdd" | "ssd" | "nvme" | "usb" } }) {
  return (
    <span className={`xv-pm-drive-glyph xv-pm-drive-glyph--${badge.tone}`} aria-hidden="true">
      <svg width="22" height="13" viewBox="0 0 22 13" fill="none">
        <rect x="1.2" y="1" width="19.6" height="11" rx="2.2" fill="currentColor" fillOpacity="0.16" stroke="currentColor" strokeWidth="1.25" />
        <path d="M1.5 7.6h19" stroke="currentColor" strokeWidth="1" strokeOpacity="0.5" />
        <circle cx="5" cy="9.8" r="0.95" fill="currentColor" />
        <path d="M8.5 9.8h8" stroke="currentColor" strokeWidth="1" strokeLinecap="round" strokeOpacity="0.4" />
      </svg>
      <span className="xv-pm-drive-tag">{badge.tag}</span>
    </span>
  );
}

function DriveGlyphLarge({ badge }: { badge: { tag: string; tone: "hdd" | "ssd" | "nvme" | "usb" } }) {
  return (
    <span className={`xv-pm-drive-hero xv-pm-drive-glyph--${badge.tone}`} aria-hidden="true">
      <svg width="56" height="38" viewBox="0 0 56 38" fill="none">
        <path d="M11 3h34l6 17H5L11 3Z" fill="currentColor" fillOpacity="0.14" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" />
        <rect x="5" y="20" width="46" height="14" rx="3.2" fill="currentColor" fillOpacity="0.22" stroke="currentColor" strokeWidth="1.8" />
        <circle cx="14" cy="27" r="2.2" fill="currentColor" />
        <path d="M24 27h19" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeOpacity="0.5" />
      </svg>
      <span className="xv-pm-drive-hero-tag">{badge.tag}</span>
    </span>
  );
}

export function PartitionsWorkspaceLayout({
  disks,
  selectedDisk,
  selectedPartNum,
  activeTab,
  resizePreview = null,
  onSelectDisk,
  onSelectPartition,
  onChooseAction,
  onOpenClone,
}: PartitionsWorkspaceLayoutProps) {
  const [showProps, setShowProps] = useState(false);
  const [ctxMenu, setCtxMenu] = useState<ContextMenuState | null>(null);

  useEffect(() => {
    if (!ctxMenu) return;
    const close = () => setCtxMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    window.addEventListener("click", close);
    window.addEventListener("scroll", close, true);
    window.addEventListener("resize", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("scroll", close, true);
      window.removeEventListener("resize", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [ctxMenu]);

  const openContextMenu = (
    e: React.MouseEvent,
    disk: DiskInfo,
    part?: PartitionInfo
  ) => {
    e.preventDefault();
    e.stopPropagation();
    if (part) {
      onSelectPartition(disk.fingerprint.deviceId, part.index ?? 1, part.driveLetter);
    } else {
      onSelectDisk(disk.fingerprint.deviceId);
    }
    const menuW = 204;
    const menuH = 296;
    const x = Math.min(e.clientX, Math.max(8, window.innerWidth - menuW - 8));
    const y = Math.min(e.clientY, Math.max(8, window.innerHeight - menuH - 8));
    const partLabel = part
      ? `Disk ${disk.fingerprint.diskNumber} · Part #${part.index ?? 1}${
          part.driveLetter ? ` (${part.driveLetter.replace(":", "")}:)` : ""
        }`
      : `Disk ${disk.fingerprint.diskNumber} · ${formatStyleLabel(disk)}`;
    setCtxMenu({
      x,
      y,
      deviceId: disk.fingerprint.deviceId,
      diskNumber: disk.fingerprint.diskNumber,
      locked: !isSelectableTarget(disk),
      label: partLabel,
    });
  };

  const selectedBadge = selectedDisk ? formatDiskBadge(selectedDisk) : null;
  const selectedIsLocked = selectedDisk ? !isSelectableTarget(selectedDisk) : true;
  const selectedPart = selectedDisk?.partitions.find(
    (p) => (p.index ?? 1) === selectedPartNum
  );

  const sidebarActions: {
    id: PartitionWorkspaceAction | "clone-disk";
    label: string;
    destructive?: boolean;
    requiresWritable?: boolean;
    icon: React.ReactNode;
  }[] = [
    {
      id: "clone-disk",
      label: "Clone Disk",
      icon: (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
          <rect x="2" y="2" width="7" height="7" rx="1.5" />
          <rect x="7" y="7" width="7" height="7" rx="1.5" />
        </svg>
      ),
    },
    {
      id: "create-partition",
      label: "Quick Create",
      requiresWritable: true,
      icon: (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
          <path d="M9.5 1.8 4.2 8.7h4l-1.7 5.5 5.3-6.9h-4l1.7-5.5Z" />
        </svg>
      ),
    },
    {
      id: "format-partition",
      label: "Format Partition",
      requiresWritable: true,
      icon: (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
          <rect x="2.5" y="2.5" width="11" height="11" rx="2" />
          <path d="M2.5 6.5h11M6.5 6.5v7" />
        </svg>
      ),
    },
    {
      id: "resize-partition",
      label: "Resize Partition",
      requiresWritable: true,
      icon: (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
          <path d="M2.5 8h11M5 5.5 2.5 8 5 10.5M11 5.5 13.5 8 11 10.5" />
        </svg>
      ),
    },
    {
      id: "convert-style",
      label: "Convert GPT / MBR",
      requiresWritable: true,
      icon: (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
          <path d="M13 6A5 5 0 0 0 4.3 4.3L3 5.5M3 2.5v3h3" />
          <path d="M3 10a5 5 0 0 0 8.7 1.7l1.3-1.2M13 13.5v-3h-3" />
        </svg>
      ),
    },
    {
      id: "assign-drive-letter",
      label: "Change Drive Letter",
      requiresWritable: true,
      icon: (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
          <path d="M2.5 4h11v8h-11z" />
          <path d="M5.5 9.5 7.5 6l2 3.5M6.2 8.4h2.6" />
        </svg>
      ),
    },
    {
      id: "delete-partition",
      label: "Delete Partition",
      destructive: true,
      requiresWritable: true,
      icon: (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
          <path d="M2.8 4.3h10.4M6 4.3V2.8h4v1.5M4.5 4.3l.6 8.8h5.8l.6-8.8" />
        </svg>
      ),
    },
    {
      id: "clean-disk",
      label: "Clean / Wipe Disk",
      destructive: true,
      requiresWritable: true,
      icon: (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
          <path d="M9.7 2.8 13.2 6.3 6.8 12.7H3.3V9.2L9.7 2.8Z" />
          <path d="M2.5 13.7h11" />
        </svg>
      ),
    },
  ];

  return (
    <div className="xv-pm-shell">
      {/* Main column: hierarchical table + visual disk map */}
      <div className="xv-pm-main">
        {/* Top Table */}
        <div className="xv-pm-table-card">
          <div className="xv-pm-table-scroll">
            <table className="xv-pm-table" aria-label="Disk and partition inventory">
              <thead>
                <tr>
                  <th>Volume</th>
                  <th>FS</th>
                  <th>Size</th>
                  <th>Free</th>
                  <th>Style</th>
                  <th>Status</th>
                  <th>Bus</th>
                </tr>
              </thead>
              <tbody>
                {disks.length === 0 ? (
                  <tr>
                    <td colSpan={7} className="xv-pm-empty">
                      No disks detected. Click <strong>Refresh Disks</strong> above.
                    </td>
                  </tr>
                ) : (
                  disks.flatMap((disk) => {
                    const badge = formatDiskBadge(disk);
                    const isDiskSelected =
                      selectedDisk?.fingerprint.deviceId === disk.fingerprint.deviceId;
                    const locked = !isSelectableTarget(disk);
                    const diskRow = (
                      <tr
                        key={`disk-${disk.fingerprint.uniqueId}`}
                        className={`xv-pm-row-disk ${
                          isDiskSelected ? "xv-pm-row-disk--selected" : ""
                        }`}
                        onClick={() => onSelectDisk(disk.fingerprint.deviceId)}
                        onContextMenu={(e) => openContextMenu(e, disk)}
                      >
                        <td>
                          <div className="xv-pm-disk-cell">
                            <DriveGlyph badge={badge} />
                            <span className="fw-semibold">
                              Disk {disk.fingerprint.diskNumber}
                            </span>
                            {locked && (
                              <span className="xv-pm-lock-pill">LOCKED</span>
                            )}
                          </div>
                        </td>
                        <td className="xv-text-secondary">{formatStyleLabel(disk)}</td>
                        <td className="font-monospace">
                          {formatCompactSize(disk.fingerprint.capacityBytes)}
                        </td>
                        <td className="xv-text-secondary">—</td>
                        <td className="xv-text-secondary">{disk.partitionStyle}</td>
                        <td className="xv-text-secondary">
                          {disk.isSystemDisk ? "System" : disk.isReadOnly ? "Read-Only" : "Healthy"}
                        </td>
                        <td className="xv-text-secondary font-monospace">
                          {formatBusLabel(disk.fingerprint.busType)}
                        </td>
                      </tr>
                    );

                    const partRows =
                      disk.partitions.length === 0
                        ? [
                            <tr
                              key={`unalloc-${disk.fingerprint.uniqueId}`}
                              className="xv-pm-row-part"
                              onClick={() => onSelectDisk(disk.fingerprint.deviceId)}
                              onContextMenu={(e) => openContextMenu(e, disk)}
                            >
                              <td className="xv-pm-part-indent xv-text-secondary">
                                Unallocated
                              </td>
                              <td className="xv-text-secondary">—</td>
                              <td className="font-monospace">
                                {formatCompactSize(disk.fingerprint.capacityBytes)}
                              </td>
                              <td className="font-monospace">
                                {formatCompactSize(disk.fingerprint.capacityBytes)}
                              </td>
                              <td className="xv-text-secondary">{disk.partitionStyle}</td>
                              <td className="xv-text-secondary">Empty</td>
                              <td className="xv-text-secondary">—</td>
                            </tr>,
                          ]
                        : disk.partitions.map((p) => {
                            const idx = p.index ?? 1;
                            const isPartSelected =
                              isDiskSelected && idx === selectedPartNum;
                            const free = freeBytes(p);
                            const letterPrefix = p.driveLetter
                              ? `${p.driveLetter.replace(":", "")} : `
                              : `#${idx} `;
                            const title = p.label
                              ? `${letterPrefix}${p.label}`
                              : `${letterPrefix}${formatRoleLabel(p.role)}`;
                            return (
                              <tr
                                key={`part-${disk.fingerprint.uniqueId}-${p.id}`}
                                className={`xv-pm-row-part ${
                                  isPartSelected ? "xv-pm-row-part--selected" : ""
                                }`}
                                onClick={() =>
                                  onSelectPartition(
                                    disk.fingerprint.deviceId,
                                    idx,
                                    p.driveLetter
                                  )
                                }
                                onContextMenu={(e) => openContextMenu(e, disk, p)}
                              >
                                <td className="xv-pm-part-indent" title={title}>
                                  <span className="xv-pm-part-title">{title}</span>
                                </td>
                                <td className="font-monospace">{p.filesystem}</td>
                                <td className="font-monospace">
                                  {formatCompactSize(p.sizeBytes)}
                                </td>
                                <td className="font-monospace">
                                  {free !== null ? formatCompactSize(free) : "—"}
                                </td>
                                <td className="xv-text-secondary">{disk.partitionStyle}</td>
                                <td className="xv-text-secondary">
                                  {partitionStatusFlags(p)}
                                </td>
                                <td className="xv-text-secondary">
                                  {formatRoleLabel(p.role)}
                                </td>
                              </tr>
                            );
                          });

                    return [diskRow, ...partRows];
                  })
                )}
              </tbody>
            </table>
          </div>
        </div>

        {/* Bottom Visual Disk Map */}
        <div className="xv-pm-map-list" aria-label="Visual disk partition map">
          {disks.map((disk) => {
            const badge = formatDiskBadge(disk);
            const isDiskSelected =
              selectedDisk?.fingerprint.deviceId === disk.fingerprint.deviceId;
            const totalBytes = Math.max(disk.fingerprint.capacityBytes, 1);
            const allocatedBytes = disk.partitions.reduce((sum, p) => sum + p.sizeBytes, 0);
            const existingUnallocBytes = Math.max(0, totalBytes - allocatedBytes);
            const hasDiskResizePreview =
              resizePreview !== null &&
              resizePreview.deviceId === disk.fingerprint.deviceId;

            return (
              <div
                key={`map-${disk.fingerprint.uniqueId}`}
                className={`xv-pm-map-card ${
                  isDiskSelected ? "xv-pm-map-card--selected" : ""
                }`}
                onContextMenu={(e) => openContextMenu(e, disk)}
              >
                <button
                  type="button"
                  className="xv-pm-map-head"
                  onClick={() => onSelectDisk(disk.fingerprint.deviceId)}
                  onContextMenu={(e) => openContextMenu(e, disk)}
                >
                  <DriveGlyph badge={badge} />
                  <div className="xv-pm-map-disk-name">
                    Disk {disk.fingerprint.diskNumber}
                  </div>
                  <div className="xv-pm-map-disk-meta">
                    {formatCompactSize(disk.fingerprint.capacityBytes)}
                  </div>
                  <div className="xv-pm-map-disk-meta">
                    {formatStyleLabel(disk)}
                  </div>
                </button>

                <div className="xv-pm-map-segs">
                  {disk.partitions.length === 0 ? (
                    <button
                      type="button"
                      className="xv-pm-seg xv-pm-seg--unalloc"
                      style={{ flex: "1 1 100%" }}
                      onClick={() => onSelectDisk(disk.fingerprint.deviceId)}
                      onContextMenu={(e) => openContextMenu(e, disk)}
                    >
                      <div className="xv-pm-seg-bar" />
                      <div className="xv-pm-seg-title">Unallocated</div>
                      <div className="xv-pm-seg-meta">
                        {formatCompactSize(disk.fingerprint.capacityBytes)} (100% free)
                      </div>
                      <div className="xv-pm-seg-sub">Uninitialized / Empty</div>
                    </button>
                  ) : (
                    disk.partitions.flatMap((p) => {
                      const idx = p.index ?? 1;
                      const isPartSelected =
                        isDiskSelected && idx === selectedPartNum;
                      const isResizingThis =
                        hasDiskResizePreview && resizePreview?.partitionNumber === idx;

                      const minKeepBytes = 16 * 1024 * 1024;
                      const requestedShrinkBytes =
                        isResizingThis && resizePreview?.mode === "shrink"
                          ? Math.max(0, resizePreview.amountMiB * 1024 * 1024)
                          : 0;
                      const clampedShrinkBytes =
                        requestedShrinkBytes > 0
                          ? Math.min(requestedShrinkBytes, Math.max(0, p.sizeBytes - minKeepBytes))
                          : 0;
                      const isExtendPreview =
                        isResizingThis && resizePreview?.mode === "extend";
                      const effectiveBytes = isExtendPreview
                        ? p.sizeBytes + existingUnallocBytes
                        : p.sizeBytes - clampedShrinkBytes;

                      const pct = Math.max(
                        6,
                        Math.round((effectiveBytes / totalBytes) * 100)
                      );
                      const free = freeBytes(p);
                      const freePct =
                        free !== null && p.sizeBytes > 0
                          ? Math.round((free / p.sizeBytes) * 100)
                          : null;
                      const usedPct =
                        freePct !== null ? Math.max(0, Math.min(100, 100 - freePct)) : 0;
                      const letterPrefix = p.driveLetter
                        ? `${p.driveLetter.replace(":", "")} : `
                        : `#${idx} `;
                      const heading = p.label
                        ? `${letterPrefix}${p.label}`
                        : `${letterPrefix}${formatRoleLabel(p.role)}`;

                      const nodes: React.ReactNode[] = [
                        <button
                          key={`seg-${disk.fingerprint.uniqueId}-${p.id}`}
                          type="button"
                          className={`xv-pm-seg ${
                            isPartSelected ? "xv-pm-seg--selected" : ""
                          } ${isResizingThis ? "xv-pm-seg--preview" : ""} ${
                            p.role === "unallocated" ? "xv-pm-seg--unalloc" : ""
                          }`}
                          style={{ flex: `${pct} 1 110px` }}
                          onClick={() =>
                            onSelectPartition(
                              disk.fingerprint.deviceId,
                              idx,
                              p.driveLetter
                            )
                          }
                          onContextMenu={(e) => openContextMenu(e, disk, p)}
                          title={`${heading} · ${formatCompactSize(p.sizeBytes)} · ${p.filesystem} (Right-click for actions)`}
                        >
                          <div className="xv-pm-seg-bar">
                            <span
                              className={`xv-pm-seg-fill ${
                                isPartSelected
                                  ? "xv-pm-seg-fill--active"
                                  : p.isSystem
                                    ? "xv-pm-seg-fill--system"
                                    : ""
                              }`}
                              style={{ width: `${usedPct}%` }}
                            />
                          </div>
                          <div className="d-flex align-items-center justify-content-between gap-2 w-100 min-w-0">
                            <div className="xv-pm-seg-title">{heading}</div>
                            {clampedShrinkBytes > 0 && (
                              <span className="xv-pm-preview-pill">
                                → {formatCompactSize(effectiveBytes)}
                              </span>
                            )}
                            {isExtendPreview && (
                              <span className="xv-pm-preview-pill">
                                {existingUnallocBytes > 0
                                  ? `→ ${formatCompactSize(effectiveBytes)}`
                                  : "MAX"}
                              </span>
                            )}
                          </div>
                          <div className="xv-pm-seg-meta">
                            {formatCompactSize(effectiveBytes)}
                            {clampedShrinkBytes === 0 && !isExtendPreview && freePct !== null
                              ? ` (${freePct}% free)`
                              : clampedShrinkBytes > 0
                                ? ` (was ${formatCompactSize(p.sizeBytes)})`
                                : isExtendPreview && existingUnallocBytes > 0
                                  ? ` (+${formatCompactSize(existingUnallocBytes)} preview)`
                                  : ""}
                          </div>
                          <div className="xv-pm-seg-sub">
                            {p.filesystem}, {formatRoleLabel(p.role)}
                          </div>
                        </button>,
                      ];

                      if (clampedShrinkBytes > 0) {
                        const unallocPct = Math.max(
                          6,
                          Math.round((clampedShrinkBytes / totalBytes) * 100)
                        );
                        nodes.push(
                          <div
                            key={`preview-unalloc-${disk.fingerprint.uniqueId}-${p.id}`}
                            className="xv-pm-seg xv-pm-seg--unalloc xv-pm-seg--preview-unalloc"
                            style={{ flex: `${unallocPct} 1 92px` }}
                            aria-label="Preview unallocated space created by shrink"
                          >
                            <div className="xv-pm-seg-bar" />
                            <div className="d-flex align-items-center justify-content-between gap-2 w-100 min-w-0">
                              <div className="xv-pm-seg-title">Unallocated</div>
                              <span className="xv-pm-preview-pill xv-pm-preview-pill--amber">
                                Preview
                              </span>
                            </div>
                            <div className="xv-pm-seg-meta">
                              +{formatCompactSize(clampedShrinkBytes)}
                            </div>
                            <div className="xv-pm-seg-sub">Freed after shrink</div>
                          </div>
                        );
                      }

                      return nodes;
                    })
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </div>

      {/* Right Contextual Sidebar */}
      <aside className="xv-pm-sidebar" aria-label="Selected disk inspector and actions">
        {selectedDisk && selectedBadge ? (
          <>
            <div className="xv-pm-hero">
              <DriveGlyphLarge badge={selectedBadge} />
              <div className="xv-pm-hero-title">
                Disk {selectedDisk.fingerprint.diskNumber}
              </div>
              <div className="xv-pm-hero-sub">
                {formatCompactSize(selectedDisk.fingerprint.capacityBytes)},{" "}
                {formatStyleLabel(selectedDisk)}
              </div>
              <div className="xv-pm-hero-model" title={selectedDisk.fingerprint.model}>
                {selectedDisk.fingerprint.model}
              </div>
              <button
                type="button"
                className="xv-pm-props-btn"
                aria-expanded={showProps}
                onClick={() => setShowProps((prev) => !prev)}
              >
                <span aria-hidden="true">i</span>
                <span>{showProps ? "Hide Properties" : "Properties & Health"}</span>
              </button>
            </div>

            {showProps && (
              <div className="xv-pm-props-panel">
                <div className="xv-pm-prop-row">
                  <span>Serial</span>
                  <code title={selectedDisk.fingerprint.serial ?? ""}>
                    {formatDiskSerial(selectedDisk.fingerprint.serial)}
                  </code>
                </div>
                <div className="xv-pm-prop-row">
                  <span>Bus / Media</span>
                  <code>
                    {formatBusLabel(selectedDisk.fingerprint.busType)} ·{" "}
                    {selectedDisk.mediaType.toUpperCase()}
                  </code>
                </div>
                <div className="xv-pm-prop-row">
                  <span>Health</span>
                  <code>{selectedDisk.healthStatus}</code>
                </div>
                {selectedDisk.tempCelsius !== null && (
                  <div className="xv-pm-prop-row">
                    <span>Temperature</span>
                    <code>{selectedDisk.tempCelsius} °C</code>
                  </div>
                )}
                {selectedDisk.wearPercent !== null && (
                  <div className="xv-pm-prop-row">
                    <span>Wear</span>
                    <code>{selectedDisk.wearPercent}%</code>
                  </div>
                )}
                <div className="xv-pm-prop-row">
                  <span>Flags</span>
                  <code>
                    {[
                      selectedDisk.isSystemDisk ? "System" : null,
                      selectedDisk.isBootDisk ? "Boot" : null,
                      selectedDisk.isRemovable ? "Removable" : null,
                      selectedDisk.isExternal ? "External" : null,
                      selectedDisk.isReadOnly ? "Read-Only" : null,
                    ]
                      .filter(Boolean)
                      .join(", ") || "Fixed / Writable"}
                  </code>
                </div>
                {selectedPart && (
                  <div className="xv-pm-prop-row">
                    <span>Selected Part</span>
                    <code>
                      #{selectedPart.index ?? 1} · {selectedPart.filesystem} ·{" "}
                      {formatCompactSize(selectedPart.sizeBytes)}
                    </code>
                  </div>
                )}
              </div>
            )}

            <div className="xv-pm-action-list" role="menu" aria-label="Quick disk actions">
              {sidebarActions.map((act) => {
                const disabled = Boolean(act.requiresWritable && selectedIsLocked);
                const isActive = act.id !== "clone-disk" && activeTab === act.id;
                return (
                  <button
                    key={act.id}
                    type="button"
                    role="menuitem"
                    disabled={disabled}
                    className={`xv-pm-action-item ${
                      isActive ? "xv-pm-action-item--active" : ""
                    } ${act.destructive ? "xv-pm-action-item--danger" : ""}`}
                    onClick={() => {
                      if (act.id === "clone-disk") {
                        onOpenClone();
                      } else {
                        onChooseAction(act.id);
                      }
                    }}
                  >
                    <span className="xv-pm-action-icon">{act.icon}</span>
                    <span className="flex-grow-1 text-start">{act.label}</span>
                    {disabled && <span className="xv-pm-lock-pill">LOCK</span>}
                  </button>
                );
              })}
            </div>
          </>
        ) : (
          <div className="xv-pm-empty">Select a disk to inspect its health and actions.</div>
        )}
      </aside>

      {/* Custom Right-Click Context Menu (portaled to document.body so transforms never clip or shift it) */}
      {ctxMenu &&
        createPortal(
          <div
            className="xv-pm-ctx-menu"
            style={{ left: ctxMenu.x, top: ctxMenu.y }}
            role="menu"
            aria-label={`Actions for ${ctxMenu.label}`}
            onClick={(e) => e.stopPropagation()}
            onContextMenu={(e) => e.preventDefault()}
          >
            <div className="xv-pm-ctx-header">{ctxMenu.label}</div>
            {CONTEXT_MENU_GROUPS.map((item) => (
              <div key={item.id}>
                {item.dividerBefore && <div className="xv-pm-ctx-divider" />}
                <button
                  type="button"
                  role="menuitem"
                  disabled={ctxMenu.locked}
                  className={`xv-pm-ctx-item ${
                    item.destructive ? "xv-pm-ctx-item--danger" : ""
                  }`}
                  onClick={() => {
                    setCtxMenu(null);
                    onChooseAction(item.id);
                  }}
                >
                  <span className="xv-pm-ctx-icon" aria-hidden="true">
                    {item.icon}
                  </span>
                  <span className="flex-grow-1 text-start">{item.label}</span>
                  {ctxMenu.locked && <span className="xv-pm-lock-pill">LOCK</span>}
                </button>
              </div>
            ))}
          </div>,
          document.body
        )}
    </div>
  );
}
