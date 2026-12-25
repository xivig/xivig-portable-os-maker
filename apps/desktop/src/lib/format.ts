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

export function isSelectableTarget(disk: {
  isSystemDisk: boolean;
  isBootDisk: boolean;
  isReadOnly: boolean;
}): boolean {
  return !disk.isSystemDisk && !disk.isBootDisk && !disk.isReadOnly;
}
