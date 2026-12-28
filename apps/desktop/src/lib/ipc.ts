import { invoke } from "@tauri-apps/api/core";
import packageJson from "../../package.json";
import type {
  AppInfo,
  ApprovalPlanRequest,
  AuditChainStatus,
  BackupArchiveSummary,
  BackupCreateReport,
  BackupRestoreReport,
  CloneExecutionReport,
  CloneMigrationPlan,
  CloneMode,
  FastCloneReport,
  IncompleteRestoreTx,
  MultiCloneExecutionReport,
  MultiCloneMigrationPlan,
  MultibootAddReport,
  MultibootAddRequest,
  MultibootCategoryInfo,
  MultibootDriveStatus,
  PrepareMultibootReport,
  RawDiskClonePlan,
  RawDiskCloneReport,
  RestoreConflictReport,
  StaleMountCleanupReport,
  VentoyBootloaderStatus,
  WindowsOobeOptions,
  CompatibilityCheck,
  DeploymentPlan,
  DiskInfo,
  DryRunExecutionReport,
  ExecutionStep,
  ImageMetadata,
  InstallMethod,
  IssuedApproval,
  JobHistoryRecord,
  LocalImageInspection,
  PartitionAction,
  PartitionInfo,
  PartitionOperationPlan,
  PartitionOperationResult,
  PlannedCommand,
  RecoveryDiagnosis,
  SystemTelemetry,
} from "../types";

const MIB = 1024 * 1024;
const GIB = 1024 * MIB;

export const SIMULATED_DISKS: DiskInfo[] = [
  {
    fingerprint: {
      diskNumber: 0,
      deviceId: "\\\\.\\PHYSICALDRIVE0",
      model: "WD Blue SN580 1TB",
      serial: "WDS100T3B0E-SIM001",
      capacityBytes: 1_000_204_886_016,
      busType: "nvme",
      uniqueId: "e8f2c104-9c12-4a8e-a101-000000000000",
    },
    mediaType: "ssd",
    healthStatus: "healthy",
    tempCelsius: 36,
    wearPercent: 2,
    partitionStyle: "GPT",
    isSystemDisk: true,
    isBootDisk: true,
    isExternal: false,
    isRemovable: false,
    isReadOnly: false,
    partitions: [
      {
        id: "p0-1",
        index: 1,
        label: "EFI",
        filesystem: "FAT32",
        role: "efi",
        offsetBytes: MIB,
        sizeBytes: 100 * MIB,
        usedBytes: 50 * MIB,
        driveLetter: null,
        partitionGuid: "c12a7328-f81f-11d2-ba4b-00a0c93ec93b",
        isBoot: false,
        isSystem: true,
      },
      {
        id: "p0-2",
        index: 2,
        label: "MSR",
        filesystem: "RAW",
        role: "msr",
        offsetBytes: 101 * MIB,
        sizeBytes: 16 * MIB,
        usedBytes: 16 * MIB,
        driveLetter: null,
        partitionGuid: "e3c9e316-0b5c-4db8-817d-f92df00215ae",
        isBoot: false,
        isSystem: false,
      },
      {
        id: "p0-3",
        index: 3,
        label: "Windows Host",
        filesystem: "NTFS",
        role: "os",
        offsetBytes: 277 * MIB,
        sizeBytes: 998_800_000_000,
        usedBytes: 335_400_000_000,
        driveLetter: "C:",
        partitionGuid: "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7",
        isBoot: true,
        isSystem: false,
      },
      {
        id: "p0-4",
        index: 4,
        label: "WinRE",
        filesystem: "NTFS",
        role: "recovery",
        offsetBytes: 999_090_455_552,
        sizeBytes: 1_095_000_000,
        usedBytes: 730_000_000,
        driveLetter: null,
        partitionGuid: "de94bba4-06d1-4d40-a16a-bfd50179d6ac",
        isBoot: false,
        isSystem: false,
      },
    ],
  },
  {
    fingerprint: {
      diskNumber: 1,
      deviceId: "\\\\.\\PHYSICALDRIVE1",
      model: "Samsung SSD 850 EVO",
      serial: "S2R6NX0H-SIM240",
      capacityBytes: 257_762_459_648,
      busType: "sata",
      uniqueId: "e8f2c104-9c12-4a8e-a101-000000000001",
    },
    mediaType: "ssd",
    healthStatus: "healthy",
    tempCelsius: 32,
    wearPercent: 8,
    partitionStyle: "GPT",
    isSystemDisk: false,
    isBootDisk: false,
    isExternal: false,
    isRemovable: false,
    isReadOnly: false,
    partitions: [
      {
        id: "p1-1",
        index: 1,
        label: "EFI",
        filesystem: "FAT32",
        role: "efi",
        offsetBytes: MIB,
        sizeBytes: 512 * MIB,
        usedBytes: 40 * MIB,
        driveLetter: null,
        partitionGuid: "c12a7328-f81f-11d2-ba4b-00a0c93ec93b",
        isBoot: false,
        isSystem: false,
      },
      {
        id: "p1-2",
        index: null,
        label: "Unallocated",
        filesystem: "UNALLOCATED",
        role: "unallocated",
        offsetBytes: 513 * MIB,
        sizeBytes: 257_224_540_160,
        usedBytes: 0,
        driveLetter: null,
        partitionGuid: null,
        isBoot: false,
        isSystem: false,
      },
    ],
  },
  {
    fingerprint: {
      diskNumber: 2,
      deviceId: "\\\\.\\PHYSICALDRIVE2",
      model: "Crucial X9 Pro Portable",
      serial: "CT500X9P-SIM500",
      capacityBytes: 536_870_912_000,
      busType: "usb",
      uniqueId: "e8f2c104-9c12-4a8e-a101-000000000002",
    },
    mediaType: "ssd",
    healthStatus: "healthy",
    tempCelsius: 39,
    wearPercent: 1,
    partitionStyle: "GPT",
    isSystemDisk: false,
    isBootDisk: false,
    isExternal: true,
    isRemovable: true,
    isReadOnly: false,
    partitions: [
      {
        id: "p2-1",
        index: 1,
        label: "EFI",
        filesystem: "FAT32",
        role: "efi",
        offsetBytes: MIB,
        sizeBytes: GIB,
        usedBytes: 60 * MIB,
        driveLetter: null,
        partitionGuid: "c12a7328-f81f-11d2-ba4b-00a0c93ec93b",
        isBoot: false,
        isSystem: false,
      },
      {
        id: "p2-2",
        index: 2,
        label: "OS Target",
        filesystem: "NTFS",
        role: "os",
        offsetBytes: GIB + MIB,
        sizeBytes: 535_796_121_600,
        usedBytes: 0,
        driveLetter: "E:",
        partitionGuid: "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7",
        isBoot: false,
        isSystem: false,
      },
    ],
  },
  {
    fingerprint: {
      diskNumber: 3,
      deviceId: "\\\\.\\PHYSICALDRIVE3",
      model: "WD Elements USB HDD",
      serial: "WDE1000-SIMMBR",
      capacityBytes: 1_000_204_886_016,
      busType: "usb",
      uniqueId: "e8f2c104-9c12-4a8e-a101-000000000003",
    },
    mediaType: "hdd",
    healthStatus: "healthy",
    tempCelsius: 34,
    wearPercent: null,
    partitionStyle: "MBR",
    isSystemDisk: false,
    isBootDisk: false,
    isExternal: true,
    isRemovable: true,
    isReadOnly: false,
    partitions: [
      {
        id: "p3-1",
        index: 1,
        label: "LEGACY_DATA",
        filesystem: "FAT32",
        role: "data",
        offsetBytes: MIB,
        sizeBytes: 1_000_203_837_440,
        usedBytes: 120_000_000_000,
        driveLetter: "F:",
        partitionGuid: null,
        isBoot: false,
        isSystem: false,
      },
    ],
  },
];

export const SIMULATED_IMAGES: ImageMetadata[] = [
  {
    id: "img-win11",
    fileName: "Win11_24H2_English_x64.iso",
    osFamily: "windows",
    displayName: "Windows 11 24H2",
    format: "ESD",
    splitPartCount: 1,
    sizeBytes: 5_819_596_800,
    sha256: "8f3a1c2d4e5f60718293a4b5c6d7e8f90123456789abcdef0123456789abc91e",
    sha256Verified: true,
    hasEfiBootLoader: true,
    hasBootWim: true,
    editions: [
      {
        index: 1,
        name: "Windows 11 Home",
        description: "Windows 11 Home (x64)",
        architecture: "x64",
        expandedSizeBytes: 19_800_000_000,
        version: "10.0.26100",
      },
      {
        index: 6,
        name: "Windows 11 Pro",
        description: "Windows 11 Pro (x64)",
        architecture: "x64",
        expandedSizeBytes: 21_400_000_000,
        version: "10.0.26100",
      },
    ],
  },
  {
    id: "img-win10-swm",
    fileName: "Win10_22H2_Split_x64.iso",
    osFamily: "windows",
    displayName: "Windows 10 22H2 (Split WIM)",
    format: "SWM",
    splitPartCount: 2,
    sizeBytes: 4_724_464_025,
    sha256: "3c11aa22bb33cc44dd55ee66ff77889900112233445566778899aabbccddeeff",
    sha256Verified: true,
    hasEfiBootLoader: true,
    hasBootWim: true,
    editions: [
      {
        index: 1,
        name: "Windows 10 Pro",
        description: "Windows 10 Pro (x64 split WIM)",
        architecture: "x64",
        expandedSizeBytes: 16_900_000_000,
        version: "10.0.19045",
      },
    ],
  },
  {
    id: "img-ubuntu",
    fileName: "ubuntu-24.04.1-desktop-amd64.iso",
    osFamily: "linux",
    displayName: "Ubuntu 24.04 LTS",
    format: "ISO",
    splitPartCount: 1,
    sizeBytes: 6_206_226_432,
    sha256: "4b10aa22bb33cc44dd55ee66ff77889900112233445566778899aabbccdd7d22",
    sha256Verified: true,
    hasEfiBootLoader: true,
    hasBootWim: false,
    editions: [
      {
        index: 1,
        name: "Ubuntu 24.04.1 LTS Desktop",
        description: "Native Linux desktop installation (amd64)",
        architecture: "x64",
        expandedSizeBytes: 14_500_000_000,
        version: "24.04.1",
      },
    ],
  },
];

export function formatIpcError(err: unknown): string {
  if (err instanceof Error) return err.message;
  if (typeof err === "string") return err;
  if (err && typeof err === "object") {
    const obj = err as { kind?: string; message?: string };
    if (obj.message) return obj.kind ? `${obj.kind}: ${obj.message}` : obj.message;
    try {
      return JSON.stringify(err);
    } catch {
      return "Unknown IPC error";
    }
  }
  return "Unknown IPC error";
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function buildSimulatedPlan(
  image: ImageMetadata,
  editionIndex: number,
  disk: DiskInfo,
  installMethod: InstallMethod
): DeploymentPlan {
  const edition =
    image.editions.find((e) => e.index === editionIndex) ?? image.editions[0]!;
  const isWindows = image.osFamily === "windows";
  const efiBytes = isWindows ? 100 * MIB : 512 * MIB;
  const msrBytes = isWindows ? 16 * MIB : 0;
  const recoveryBytes = isWindows ? GIB : 0;
  const osBytes = Math.max(
    GIB,
    disk.fingerprint.capacityBytes - (MIB + efiBytes + msrBytes + recoveryBytes + MIB)
  );

  const afterPartitions: PartitionInfo[] = [];
  let cursor = MIB;
  let nextIdx = 1;

  if (msrBytes > 0) {
    afterPartitions.push({
      id: "plan-msr",
      index: nextIdx++,
      label: "MSR",
      filesystem: "RAW",
      role: "msr",
      offsetBytes: cursor,
      sizeBytes: msrBytes,
      usedBytes: 0,
      driveLetter: null,
      partitionGuid: null,
      isBoot: false,
      isSystem: false,
    });
    cursor += msrBytes;
  }

  afterPartitions.push({
    id: "plan-efi",
    index: nextIdx++,
    label: "EFI",
    filesystem: "FAT32",
    role: "efi",
    offsetBytes: cursor,
    sizeBytes: efiBytes,
    usedBytes: 0,
    driveLetter: null,
    partitionGuid: null,
    isBoot: false,
    isSystem: true,
  });
  cursor += efiBytes;

  afterPartitions.push({
    id: "plan-os",
    index: nextIdx++,
    label: isWindows ? "Windows OS" : "Linux Root (/)",
    filesystem: isWindows ? "NTFS" : "EXT4",
    role: "os",
    offsetBytes: cursor,
    sizeBytes: osBytes,
    usedBytes: 0,
    driveLetter: isWindows ? "W:" : null,
    partitionGuid: null,
    isBoot: true,
    isSystem: false,
  });
  cursor += osBytes;

  if (recoveryBytes > 0) {
    afterPartitions.push({
      id: "plan-recovery",
      index: nextIdx,
      label: "Recovery",
      filesystem: "NTFS",
      role: "recovery",
      offsetBytes: cursor,
      sizeBytes: recoveryBytes,
      usedBytes: 0,
      driveLetter: null,
      partitionGuid: null,
      isBoot: false,
      isSystem: false,
    });
  }

  const isShaNotChecked =
    !image.sha256Verified && image.sha256.trim().toLowerCase() === "not-checked";
  const checks: CompatibilityCheck[] = [
    {
      code: "image-integrity",
      severity: image.sha256Verified
        ? "pass"
        : isShaNotChecked
          ? "warning"
          : "error",
      message: image.sha256Verified
        ? "Image SHA-256 checksum verified."
        : isShaNotChecked
          ? "Image SHA-256 not yet checked — integrity and origin are unverified. Optionally enter an expected SHA-256 before Real Deploy."
          : "Image SHA-256 checksum is unverified or mismatched.",
    },
    {
      code: "efi-bootloader",
      severity: image.hasEfiBootLoader ? "pass" : "error",
      message: image.hasEfiBootLoader
        ? "UEFI bootloader present in installation media."
        : "Missing UEFI bootloader (bootx64.efi).",
    },
  ];

  let compatible =
    (image.sha256Verified || isShaNotChecked) && image.hasEfiBootLoader;
  if (disk.isSystemDisk || disk.isBootDisk) {
    compatible = false;
    checks.push({
      code: "disk-protected",
      severity: "error",
      message: "Host system/boot disk is hard-blocked from deployment.",
    });
  } else if (disk.isExternal || disk.fingerprint.busType === "usb") {
    checks.push({
      code: "external-caveat",
      severity: "warning",
      message:
        "External disk target: conventional OS install only; cross-PC portability is not guaranteed.",
    });
  } else {
    checks.push({
      code: "disk-eligible",
      severity: "pass",
      message: "Target disk is eligible for deployment.",
    });
  }

  if (disk.partitionStyle === "MBR") {
    checks.push({
      code: "mbr-to-gpt",
      severity: "warning",
      message:
        "Target disk uses MBR; UEFI deployment requires converting to GPT (destructive).",
    });
  }

  const recommendedBytes = isWindows ? 64 * GIB : 32 * GIB;
  const requiredBytes = Math.max(32 * GIB, edition.expandedSizeBytes + 8 * GIB);
  if (disk.fingerprint.capacityBytes < requiredBytes) {
    compatible = false;
    checks.push({
      code: "disk-capacity",
      severity: "error",
      message: `Target capacity (${(disk.fingerprint.capacityBytes / GIB).toFixed(2)} GiB) is below required minimum (${(requiredBytes / GIB).toFixed(1)} GiB).`,
    });
  } else if (disk.fingerprint.capacityBytes < recommendedBytes) {
    checks.push({
      code: "disk-capacity-tight",
      severity: "warning",
      message: `Target capacity (${(disk.fingerprint.capacityBytes / GIB).toFixed(2)} GiB) meets install minimum (${(requiredBytes / GIB).toFixed(1)} GiB) but is below the recommended ${(recommendedBytes / GIB).toFixed(0)} GiB.`,
    });
  } else {
    checks.push({
      code: "disk-capacity",
      severity: "pass",
      message: `Target capacity (${(disk.fingerprint.capacityBytes / GIB).toFixed(2)} GiB) meets recommended requirement (${(recommendedBytes / GIB).toFixed(0)} GiB).`,
    });
  }

  const steps: ExecutionStep[] = [
    {
      order: 1,
      kind: "revalidate-disk-identity",
      description: `Revalidate target identity: ${disk.fingerprint.model} (${disk.fingerprint.deviceId})`,
      destructive: false,
      targetRole: null,
    },
  ];
  const destructiveSummary: string[] = [];
  let order = 2;

  if (installMethod === "single_boot" || disk.partitionStyle === "MBR") {
    destructiveSummary.push(
      `Erase existing partition table on ${disk.fingerprint.model} (${disk.fingerprint.deviceId})`
    );
    steps.push({
      order: order++,
      kind: "delete-partitions",
      description: `Remove existing partitions on ${disk.fingerprint.model}`,
      destructive: true,
      targetRole: null,
    });
  }

  if (disk.partitionStyle !== "GPT") {
    destructiveSummary.push(`Convert partition style from ${disk.partitionStyle} to GPT`);
    steps.push({
      order: order++,
      kind: "convert-partition-table",
      description: "Convert target disk partition table to GPT",
      destructive: true,
      targetRole: null,
    });
  }

  for (const part of afterPartitions) {
    steps.push({
      order: order++,
      kind: "create-partition",
      description: `Create ${part.label} partition`,
      destructive: true,
      targetRole: part.role,
    });
    if (part.filesystem !== "RAW") {
      destructiveSummary.push(`Format ${part.label} as ${part.filesystem}`);
      steps.push({
        order: order++,
        kind: "format-partition",
        description: `Format ${part.label} as ${part.filesystem}`,
        destructive: true,
        targetRole: part.role,
      });
    }
  }

  steps.push(
    {
      order: order++,
      kind: "apply-image",
      description: `Apply ${edition.name} (index ${edition.index}) from ${image.fileName}`,
      destructive: true,
      targetRole: "os",
    },
    {
      order: order++,
      kind: "configure-bootloader",
      description: isWindows
        ? "Install UEFI boot files to target ESP via BCDBoot"
        : "Configure GRUB EFI bootloader and filesystem UUIDs",
      destructive: false,
      targetRole: "efi",
    },
    {
      order,
      kind: "verify-installation",
      description: "Verify partition layout, EFI boot files, and OS directory integrity",
      destructive: false,
      targetRole: null,
    }
  );

  return {
    planId: `plan-d${disk.fingerprint.diskNumber}-${image.id}-idx${edition.index}`,
    profileId: isWindows ? "windows-uefi-gpt" : "linux-uefi-gpt",
    imageId: image.id,
    editionIndex: edition.index,
    editionName: edition.name,
    installMethod,
    targetFingerprint: disk.fingerprint,
    compatibility: { compatible, checks },
    beforePartitions: disk.partitions,
    afterPartitions,
    steps,
    destructiveSummary,
    requiresExternalCaveatAck: disk.isExternal || disk.fingerprint.busType === "usb",
    dryRunOnly: true,
  };
}

export async function getAppInfo(): Promise<AppInfo> {
  if (!isTauriRuntime()) {
    return {
      name: "Xivig OS Studio",
      version: packageJson.version,
      backendMode: "mock",
      platform: "browser-preview",
      tauriAvailable: false,
    };
  }
  return invoke<AppInfo>("get_app_info");
}

export async function getSystemTelemetry(): Promise<SystemTelemetry | null> {
  if (!isTauriRuntime()) return null;
  return invoke<SystemTelemetry>("get_system_telemetry");
}

export async function listDisks(): Promise<DiskInfo[]> {
  if (!isTauriRuntime()) return [];
  return invoke<DiskInfo[]>("list_disks");
}

export async function listImages(): Promise<ImageMetadata[]> {
  if (!isTauriRuntime()) return [];
  return invoke<ImageMetadata[]>("list_images");
}

export async function getJobHistory(): Promise<JobHistoryRecord[]> {
  if (!isTauriRuntime()) return [];
  return invoke<JobHistoryRecord[]>("get_job_history");
}

export async function getRecoveryDiagnoses(): Promise<RecoveryDiagnosis[]> {
  if (!isTauriRuntime()) return [];
  return invoke<RecoveryDiagnosis[]>("get_recovery_diagnoses");
}

export async function pickIsoFile(): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  return invoke<string | null>("pick_iso_file");
}

export async function inspectIsoFile(path: string): Promise<LocalImageInspection> {
  return invoke<LocalImageInspection>("inspect_iso_file", { path });
}

export async function computeImageSha256(path: string): Promise<string> {
  return invoke<string>("compute_image_sha256", { path });
}

export async function dismountIso(path: string): Promise<void> {
  return invoke<void>("dismount_iso", { path });
}

export async function issueDestructiveApproval(params: {
  planRequest: ApprovalPlanRequest;
  typedConfirmation: string;
  externalCaveatAck: boolean;
}): Promise<IssuedApproval> {
  return invoke<IssuedApproval>("issue_destructive_approval", {
    planRequest: params.planRequest,
    typedConfirmation: params.typedConfirmation,
    externalCaveatAck: params.externalCaveatAck,
  });
}

export async function getAuditChainStatus(): Promise<AuditChainStatus> {
  if (!isTauriRuntime()) {
    return {
      totalRecords: 0,
      chainedRecords: 0,
      legacyUnhashedRecords: 0,
      valid: true,
      error: null,
    };
  }
  return invoke<AuditChainStatus>("get_audit_chain_status");
}

export async function isExperimentalToolsEnabled(): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  return invoke<boolean>("is_experimental_tools_enabled");
}

export async function isOsMigrationRealEnabled(): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  try {
    return await invoke<boolean>("is_os_migration_real_enabled");
  } catch {
    return isExperimentalToolsEnabled();
  }
}

export async function isPartitionUtilityRealEnabled(): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  return invoke<boolean>("is_partition_utility_real_enabled");
}

export async function runWindowsReal(params: {
  localImage: ImageMetadata;
  sourceImagePath: string;
  expectedSha256?: string | null;
  mountedIsoPath?: string | null;
  editionIndex: number;
  deviceId: string;
  installMethod: InstallMethod;
  typedConfirmation: string;
  approvalId: string;
  compactOs?: boolean;
  oobeOptions?: WindowsOobeOptions | null;
}): Promise<DryRunExecutionReport> {
  return invoke<DryRunExecutionReport>("run_windows_real", {
    localImage: params.localImage,
    sourceImagePath: params.sourceImagePath,
    expectedSha256: params.expectedSha256 ?? null,
    mountedIsoPath: params.mountedIsoPath ?? null,
    editionIndex: params.editionIndex,
    deviceId: params.deviceId,
    installMethod: params.installMethod,
    typedConfirmation: params.typedConfirmation,
    approvalId: params.approvalId,
    compactOs: params.compactOs,
    oobeOptions: params.oobeOptions ?? null,
  });
}

export async function cleanupStaleDriveMounts(): Promise<StaleMountCleanupReport> {
  return invoke<StaleMountCleanupReport>("cleanup_stale_drive_mounts");
}

export async function cancelActiveJob(): Promise<void> {
  if (!isTauriRuntime()) return;
  return invoke<void>("cancel_active_job");
}

export async function planPartitionAction(params: {
  deviceId: string;
  action: PartitionAction;
}): Promise<PartitionOperationPlan> {
  return invoke<PartitionOperationPlan>("plan_partition_action", {
    deviceId: params.deviceId,
    action: params.action,
  });
}

export async function executePartitionAction(params: {
  deviceId: string;
  action: PartitionAction;
  dryRun: boolean;
  typedConfirmation: string;
  approvalId?: string;
}): Promise<PartitionOperationResult> {
  return invoke<PartitionOperationResult>("execute_partition_action", {
    deviceId: params.deviceId,
    action: params.action,
    dryRun: params.dryRun,
    typedConfirmation: params.typedConfirmation,
    approvalId: params.approvalId ?? null,
  });
}

export async function planCloneMigration(params: {
  sourceDeviceId: string;
  targetDeviceId: string;
  mode: CloneMode;
}): Promise<CloneMigrationPlan> {
  return invoke<CloneMigrationPlan>("plan_clone_migration", {
    sourceDeviceId: params.sourceDeviceId,
    targetDeviceId: params.targetDeviceId,
    mode: params.mode,
  });
}

export async function runCloneMigration(params: {
  sourceDeviceId: string;
  targetDeviceId: string;
  mode: CloneMode;
  dryRun: boolean;
  typedConfirmation: string;
  approvalId?: string;
}): Promise<CloneExecutionReport> {
  return invoke<CloneExecutionReport>("run_clone_migration", {
    sourceDeviceId: params.sourceDeviceId,
    targetDeviceId: params.targetDeviceId,
    mode: params.mode,
    dryRun: params.dryRun,
    typedConfirmation: params.typedConfirmation,
    approvalId: params.approvalId ?? null,
  });
}

export async function planRawDiskClone(params: {
  sourceDeviceId: string;
  targetDeviceId: string;
  verifyReadback: boolean;
}): Promise<RawDiskClonePlan> {
  return invoke<RawDiskClonePlan>("plan_raw_disk_clone", {
    sourceDeviceId: params.sourceDeviceId,
    targetDeviceId: params.targetDeviceId,
    verifyReadback: params.verifyReadback,
  });
}

export async function runRawDiskClone(params: {
  sourceDeviceId: string;
  targetDeviceId: string;
  verifyReadback: boolean;
  liveOsAck: boolean;
  dryRun: boolean;
  typedConfirmation: string;
  approvalId?: string;
}): Promise<RawDiskCloneReport> {
  return invoke<RawDiskCloneReport>("run_raw_disk_clone", {
    sourceDeviceId: params.sourceDeviceId,
    targetDeviceId: params.targetDeviceId,
    verifyReadback: params.verifyReadback,
    liveOsAck: params.liveOsAck,
    dryRun: params.dryRun,
    typedConfirmation: params.typedConfirmation,
    approvalId: params.approvalId ?? null,
  });
}

export async function planMultiCloneMigration(params: {
  sourceDeviceId: string;
  targetDeviceIds: string[];
  mode: CloneMode;
  maxConcurrency: number;
}): Promise<MultiCloneMigrationPlan> {
  return invoke<MultiCloneMigrationPlan>("plan_multi_clone_migration", {
    sourceDeviceId: params.sourceDeviceId,
    targetDeviceIds: params.targetDeviceIds,
    mode: params.mode,
    maxConcurrency: params.maxConcurrency,
  });
}

export async function runMultiCloneMigration(params: {
  sourceDeviceId: string;
  targetDeviceIds: string[];
  mode: CloneMode;
  maxConcurrency: number;
  dryRun: boolean;
  typedConfirmation: string;
  approvalId?: string;
}): Promise<MultiCloneExecutionReport> {
  return invoke<MultiCloneExecutionReport>("run_multi_clone_migration", {
    sourceDeviceId: params.sourceDeviceId,
    targetDeviceIds: params.targetDeviceIds,
    mode: params.mode,
    maxConcurrency: params.maxConcurrency,
    dryRun: params.dryRun,
    typedConfirmation: params.typedConfirmation,
    approvalId: params.approvalId ?? null,
  });
}

export async function generateDeploymentPlan(params: {
  image: ImageMetadata;
  editionIndex: number;
  disk: DiskInfo;
  installMethod: InstallMethod;
}): Promise<DeploymentPlan> {
  if (!isTauriRuntime()) {
    return buildSimulatedPlan(
      params.image,
      params.editionIndex,
      params.disk,
      params.installMethod
    );
  }
  return invoke<DeploymentPlan>("generate_deployment_plan", {
    imageId: params.image.id,
    editionIndex: params.editionIndex,
    deviceId: params.disk.fingerprint.deviceId,
    installMethod: params.installMethod,
  });
}

export async function runWindowsDryRun(params: {
  image: ImageMetadata;
  editionIndex: number;
  disk: DiskInfo;
  installMethod: InstallMethod;
}): Promise<DryRunExecutionReport> {
  if (!isTauriRuntime()) {
    const plan = buildSimulatedPlan(
      params.image,
      params.editionIndex,
      params.disk,
      params.installMethod
    );
    const efiMb = 100;
    const recoveryMb = 1024;
    const sourcePath =
      params.image.format === "WIM"
        ? "M:\\sources\\install.wim"
        : params.image.format === "ESD"
          ? "M:\\sources\\install.esd"
          : "M:\\sources\\install.swm";

    const dismArgs = ["/Apply-Image", `/ImageFile:${sourcePath}`];
    if (params.image.format === "SWM") {
      dismArgs.push("/SWMFile:M:\\sources\\install*.swm");
    }
    dismArgs.push(`/Index:${plan.editionIndex}`, "/ApplyDir:W:\\", "/Verify");

    const bcdArgs = [
      "W:\\Windows",
      "/s",
      "S:",
      "/f",
      "UEFI",
      "/l",
      "en-US",
      ...(plan.requiresExternalCaveatAck ? ["/p"] : []),
    ];

    const commands: PlannedCommand[] = [
      {
        program: "diskpart.exe",
        args: ["/s", `<temp>\\${plan.planId}.txt`],
        stage: "partition-layout",
        destructive: true,
      },
      {
        program: "dism.exe",
        args: dismArgs,
        stage: "apply-image",
        destructive: true,
      },
      {
        program: "bcdboot.exe",
        args: bcdArgs,
        stage: "configure-bootloader",
        destructive: false,
      },
      {
        program: "reagentc.exe",
        args: ["/Setreimage", "/Path", "R:\\Recovery\\WindowsRE", "/Target", "W:\\Windows"],
        stage: "configure-recovery",
        destructive: false,
      },
    ];

    const diskpartScript = [
      `REM Xivig OS Studio Generated GPT Script (plan: ${plan.planId})`,
      `REM Verified Target: ${plan.targetFingerprint.model} | serial=${plan.targetFingerprint.serial ?? "N/A"} | unique_id=${plan.targetFingerprint.uniqueId}`,
      `select disk ${plan.targetFingerprint.diskNumber}`,
      "clean",
      "convert gpt",
      `create partition efi size=${efiMb}`,
      "format quick fs=fat32 label=EFI",
      "assign letter=S",
      "create partition primary",
      `shrink minimum=${recoveryMb}`,
      "format quick fs=ntfs label=Windows",
      "assign letter=W",
      "create partition primary",
      "format quick fs=ntfs label=Recovery",
      "assign letter=R",
      "set id=de94bba4-06d1-4d40-a16a-bfd50179d6ac override",
      "gpt attributes=0x8000000000000001",
      "exit",
    ].join("\n");

    return {
      planId: plan.planId,
      status: "completed",
      identityRevalidated: true,
      commands,
      diskpartScript,
      verificationPassed: true,
      notes: [
        "Dry-run simulation complete — zero bytes were written to any disk.",
        "Verification checks passed: 7/7",
        ...(plan.requiresExternalCaveatAck
          ? [
              "BCDBoot includes /p to preserve host firmware boot order for external disk targets.",
            ]
          : []),
      ],
    };
  }

  return invoke<DryRunExecutionReport>("run_windows_dry_run", {
    imageId: params.image.id,
    editionIndex: params.editionIndex,
    deviceId: params.disk.fingerprint.deviceId,
    installMethod: params.installMethod,
  });
}

export async function runLinuxDryRun(params: {
  image: ImageMetadata;
  editionIndex: number;
  disk: DiskInfo;
  installMethod: InstallMethod;
}): Promise<DryRunExecutionReport> {
  if (!isTauriRuntime()) {
    const plan = buildSimulatedPlan(
      params.image,
      params.editionIndex,
      params.disk,
      params.installMethod
    );
    const dev = `/dev/target-d${plan.targetFingerprint.diskNumber}`;
    const grubArgs = [
      "--target=x86_64-efi",
      "--efi-directory=/boot/efi",
      "--bootloader-id=ubuntu",
      ...(plan.requiresExternalCaveatAck ? ["--removable", "--no-nvram"] : []),
    ];

    const commands: PlannedCommand[] = [
      { program: "mkfs.fat", args: ["-F", "32", "-n", "EFI", `${dev}p1`], stage: "format-esp", destructive: true },
      { program: "mkfs.ext4", args: ["-F", "-L", "ROOT", `${dev}p2`], stage: "format-root", destructive: true },
      { program: "unsquashfs", args: ["-f", "-d", "/mnt/target", "/mnt/iso/casper/filesystem.squashfs"], stage: "apply-rootfs", destructive: true },
      { program: "update-initramfs", args: ["-u", "-k", "all"], stage: "configure-initramfs", destructive: false },
      { program: "grub-install", args: grubArgs, stage: "configure-grub", destructive: false },
    ];

    const fstab = [
      "# Generated by Xivig OS Studio (UUID-based mounts — never /dev/sdX)",
      "UUID=SIM-ESP-UUID-0001  /boot/efi  vfat  umask=0077  0  1",
      "UUID=SIM-ROOT-UUID-0002  /  ext4  defaults  0  1",
    ].join("\n");

    return {
      planId: plan.planId,
      status: "completed",
      identityRevalidated: true,
      commands,
      diskpartScript: fstab,
      verificationPassed: true,
      notes: [
        "Linux dry-run simulation complete — zero bytes were written to any disk.",
        "Verification checks passed: 7/7",
        ...(plan.requiresExternalCaveatAck
          ? ["GRUB includes --removable and --no-nvram for external USB boot independence."]
          : []),
      ],
    };
  }

  return invoke<DryRunExecutionReport>("run_linux_dry_run", {
    imageId: params.image.id,
    editionIndex: params.editionIndex,
    deviceId: params.disk.fingerprint.deviceId,
    installMethod: params.installMethod,
  });
}

export async function getMultibootCategories(): Promise<MultibootCategoryInfo[]> {
  if (!isTauriRuntime()) {
    return [
      { id: "Linux-ISOs", label: "Linux", color: "#f59e42" },
      { id: "Tiny-Distros", label: "Tiny", color: "#6ee7b7" },
      { id: "Anonymous-Browsers", label: "Anon", color: "#818cf8" },
      { id: "AntiVirus-Utilities", label: "Antivirus", color: "#f87171" },
      { id: "System-Tools", label: "System", color: "#4f8ef7" },
      { id: "Penetration-Testing", label: "PenTest", color: "#e879f9" },
      { id: "Windows-Installers", label: "Windows", color: "#38bdf8" },
      { id: "Windows-PE", label: "WinPE", color: "#fb923c" },
      { id: "Windows-On-VHD", label: "WinVHD", color: "#2dd4bf" },
      { id: "Other-OS", label: "Other", color: "#94a3b8" },
    ];
  }
  return invoke<MultibootCategoryInfo[]>("get_multiboot_categories");
}

export async function pickMultibootImages(): Promise<string[]> {
  if (!isTauriRuntime()) return [];
  return invoke<string[]>("pick_multiboot_images");
}

export async function scanMultibootDrive(
  driveRoot: string
): Promise<MultibootDriveStatus> {
  return invoke<MultibootDriveStatus>("scan_multiboot_drive", { driveRoot });
}

export async function checkVentoyStatus(
  deviceId: string
): Promise<VentoyBootloaderStatus> {
  return invoke<VentoyBootloaderStatus>("check_ventoy_status", { deviceId });
}

export async function pickAndSaveVentoyExe(): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  return invoke<string | null>("pick_and_save_ventoy_exe");
}

export async function prepareMultibootDrive(params: {
  deviceId: string;
  driveRoot: string;
  fsName: string;
  supportSecureBoot: boolean;
  updateOnly: boolean;
}): Promise<PrepareMultibootReport> {
  return invoke<PrepareMultibootReport>("prepare_multiboot_drive", {
    deviceId: params.deviceId,
    driveRoot: params.driveRoot,
    fsName: params.fsName,
    supportSecureBoot: params.supportSecureBoot,
    updateOnly: params.updateOnly,
  });
}

export async function initMultibootLayout(
  driveRoot: string
): Promise<MultibootDriveStatus> {
  return invoke<MultibootDriveStatus>("init_multiboot_layout", { driveRoot });
}

export async function addMultibootImages(params: {
  driveRoot: string;
  requests: MultibootAddRequest[];
  dryRun: boolean;
  oobeOptions?: WindowsOobeOptions | null;
}): Promise<MultibootAddReport> {
  return invoke<MultibootAddReport>("add_multiboot_images", {
    driveRoot: params.driveRoot,
    requests: params.requests,
    dryRun: params.dryRun,
    oobeOptions: params.oobeOptions ?? null,
  });
}

export async function removeMultibootImage(params: {
  driveRoot: string;
  category: string;
  fileName: string;
}): Promise<MultibootDriveStatus> {
  return invoke<MultibootDriveStatus>("remove_multiboot_image", {
    driveRoot: params.driveRoot,
    category: params.category,
    fileName: params.fileName,
  });
}

export async function pickBackupSaveZip(
  defaultName?: string
): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  return invoke<string | null>("pick_backup_save_zip", {
    defaultName: defaultName ?? null,
  });
}

export async function pickBackupOpenZip(): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  return invoke<string | null>("pick_backup_open_zip");
}

export async function pickRestoreImageOrZip(): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  return invoke<string | null>("pick_restore_image_or_zip");
}

export async function fastCloneDriveFiles(params: {
  srcDriveRoot: string;
  dstDriveRoot: string;
  verify: boolean;
  dryRun: boolean;
}): Promise<FastCloneReport> {
  return invoke<FastCloneReport>("fast_clone_drive_files", {
    srcDriveRoot: params.srcDriveRoot,
    dstDriveRoot: params.dstDriveRoot,
    verify: params.verify,
    dryRun: params.dryRun,
  });
}

export async function inspectBackupZip(
  zipPath: string
): Promise<BackupArchiveSummary> {
  return invoke<BackupArchiveSummary>("inspect_backup_zip", { zipPath });
}

export async function previewBackupRestoreConflicts(
  zipPath: string,
  dstDriveRoot: string
): Promise<RestoreConflictReport> {
  return invoke<RestoreConflictReport>("preview_backup_restore_conflicts", {
    zipPath,
    dstDriveRoot,
  });
}

export async function scanIncompleteRestoreTxs(): Promise<IncompleteRestoreTx[]> {
  if (!isTauriRuntime()) return [];
  return invoke<IncompleteRestoreTx[]>("scan_incomplete_restore_txs");
}

export async function recoverRestoreTx(
  dstDriveRoot: string,
  txDirName: string,
  expectedMetaSha256: string,
  expectedJournalSha256: string
): Promise<string> {
  return invoke<string>("recover_restore_tx", {
    dstDriveRoot,
    txDirName,
    expectedMetaSha256,
    expectedJournalSha256,
  });
}

export async function createDriveBackup(params: {
  srcDriveRoot: string;
  destZip: string;
  label: string;
  fsName: string;
  verify: boolean;
  dryRun: boolean;
}): Promise<BackupCreateReport> {
  return invoke<BackupCreateReport>("create_drive_backup", {
    srcDriveRoot: params.srcDriveRoot,
    destZip: params.destZip,
    label: params.label,
    fsName: params.fsName,
    verify: params.verify,
    dryRun: params.dryRun,
  });
}

export async function restoreDriveBackup(params: {
  zipPath: string;
  dstDriveRoot: string;
  verify: boolean;
  dryRun: boolean;
}): Promise<BackupRestoreReport> {
  return invoke<BackupRestoreReport>("restore_drive_backup", {
    zipPath: params.zipPath,
    dstDriveRoot: params.dstDriveRoot,
    verify: params.verify,
    dryRun: params.dryRun,
  });
}
