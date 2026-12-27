export function formatBytesGiB(bytes: number): string {
  const gib = bytes / 1024 ** 3;
  if (gib >= 100) return `${gib.toFixed(1)} GiB`;
  if (gib >= 1) return `${gib.toFixed(2)} GiB`;
  const mib = bytes / 1024 ** 2;
  return `${mib.toFixed(0)} MiB`;
}

export function formatBusLabel(bus: string): string {
  switch (bus) {
    case "nvme":
      return "NVMe";
    case "sata":
      return "SATA";
    case "usb":
      return "USB";
    case "sas":
      return "SAS";
    case "scsi":
      return "SCSI";
    case "virtual":
      return "Virtual";
    default:
      return "Unknown";
  }
}

export function formatDiskSerial(
  serial: string | null | undefined,
  fallback = "N/A",
): string {
  const trimmed = serial?.trim();
  if (!trimmed) return fallback;
  const stripped = trimmed.replace(/^[0_]+/, "");
  if (stripped.length > 0) return stripped;
  return trimmed.includes("0") ? "0" : trimmed;
}

export function isSelectableTarget(disk: {
  isSystemDisk: boolean;
  isBootDisk: boolean;
  isReadOnly: boolean;
}): boolean {
  return !disk.isSystemDisk && !disk.isBootDisk && !disk.isReadOnly;
}
