export type BackendMode = "mock" | "windows-native";
export type OsFamily = "windows" | "linux";

export interface AppInfo {
  name: string;
  version: string;
  backendMode: BackendMode;
  platform: string;
  tauriAvailable: boolean;
}

export type NavSection =
  | "dashboard"
  | "deploy"
  | "clone"
  | "partitions"
  | "multiboot"
  | "backup"
  | "images"
  | "devices"
  | "history"
  | "recovery"
  | "settings"
  | "about";

export type InstallMethod = "single_boot" | "dual_boot" | "manual_partition";

export type BusType = "nvme" | "sata" | "usb" | "sas" | "scsi" | "virtual" | "unknown";
export type MediaType = "ssd" | "hdd" | "virtual" | "unknown";
export type HealthStatus = "healthy" | "warning" | "unhealthy" | "unknown";
export type PartitionStyle = "GPT" | "MBR" | "UNINITIALIZED" | "UNKNOWN";
export type FilesystemType =
  | "FAT"
  | "FAT32"
  | "NTFS"
  | "EXFAT"
  | "REFS"
  | "APFS"
  | "HFS_PLUS"
  | "EXT2"
  | "EXT3"
  | "EXT4"
  | "BTRFS"
  | "XFS"
  | "ZFS"
  | "SWAP"
  | "F2FS"
  | "SQUASHFS"
  | "RAW"
  | "UNALLOCATED"
  | "UNKNOWN";
export type PartitionRole =
  | "efi"
  | "msr"
  | "os"
  | "recovery"
  | "data"
  | "swap"
  | "unallocated";

export interface DiskFingerprint {
  diskNumber: number;
  deviceId: string;
  model: string;
  serial: string | null;
  capacityBytes: number;
  busType: BusType;
  uniqueId: string;
}

export interface PartitionInfo {
  id: string;
  index: number | null;
  label: string;
  filesystem: FilesystemType;
  role: PartitionRole;
  offsetBytes: number;
  sizeBytes: number;
  usedBytes: number;
  driveLetter: string | null;
  partitionGuid: string | null;
  isBoot: boolean;
  isSystem: boolean;
}

export interface DiskInfo {
  fingerprint: DiskFingerprint;
  mediaType: MediaType;
  healthStatus: HealthStatus;
  tempCelsius: number | null;
  wearPercent: number | null;
  partitionStyle: PartitionStyle;
  isSystemDisk: boolean;
  isBootDisk: boolean;
  isExternal: boolean;
  isRemovable: boolean;
  isReadOnly: boolean;
  partitions: PartitionInfo[];
}

export type ImageFormat = "WIM" | "ESD" | "SWM" | "ISO";
export type CpuArchitecture = "x64" | "x86" | "arm64" | "unknown";

export interface ImageEdition {
  index: number;
  name: string;
  description: string;
  architecture: CpuArchitecture;
  expandedSizeBytes: number;
  version: string | null;
}

export interface ImageMetadata {
  id: string;
  fileName: string;
  osFamily: OsFamily;
  displayName: string;
  format: ImageFormat;
  splitPartCount: number;
  sizeBytes: number;
  sha256: string;
  sha256Verified: boolean;
  hasEfiBootLoader: boolean;
  hasBootWim: boolean;
  editions: ImageEdition[];
}

export type CheckSeverity = "pass" | "warning" | "error";

export interface CompatibilityCheck {
  code: string;
  severity: CheckSeverity;
  message: string;
}

export interface CompatibilityReport {
  compatible: boolean;
  checks: CompatibilityCheck[];
}

export type ExecutionStepKind =
  | "revalidate-disk-identity"
  | "convert-partition-table"
  | "delete-partitions"
  | "create-partition"
  | "format-partition"
  | "apply-image"
  | "configure-bootloader"
  | "configure-recovery"
  | "verify-installation";

export interface ExecutionStep {
  order: number;
  kind: ExecutionStepKind;
  description: string;
  destructive: boolean;
  targetRole: PartitionRole | null;
}

export interface DeploymentPlan {
  planId: string;
  profileId: string;
  imageId: string;
  editionIndex: number;
  editionName: string;
  installMethod: InstallMethod;
  targetFingerprint: DiskFingerprint;
  compatibility: CompatibilityReport;
  beforePartitions: PartitionInfo[];
  afterPartitions: PartitionInfo[];
  steps: ExecutionStep[];
  destructiveSummary: string[];
  requiresExternalCaveatAck: boolean;
  dryRunOnly: boolean;
}

export interface PlannedCommand {
  program: string;
  args: string[];
  stage: string;
  destructive: boolean;
}

export interface DryRunExecutionReport {
  planId: string;
  status:
    | "planned"
    | "cancelled-safely"
    | "revalidating"
    | "executing"
    | "verifying"
    | "completed"
    | "recovery-required";
  identityRevalidated: boolean;
  commands: PlannedCommand[];
  diskpartScript: string;
  verificationPassed: boolean;
  notes: string[];
}

export interface SystemTelemetry {
  hostname: string;
  osName: string;
  osVersion: string;
  cpuName: string;
  cpuCores: number;
  cpuLoadPercent: number;
  memoryTotalBytes: number;
  memoryUsedBytes: number;
  uptimeSeconds: number;
  isElevated: boolean;
  isWinpe: boolean;
  sampledAtUtc: string;
}

export interface JobHistoryRecord {
  jobId: string;
  planId: string;
  targetModel: string;
  targetDeviceId: string;
  targetSerial: string | null;
  editionName: string;
  status: string;
  dryRun: boolean;
  timestampUtc: string;
  summary: string;
}

export interface StaleMountCleanupReport {
  removedExplorerLetters: string[];
  mountvolRan: boolean;
  warnings: string[];
  message: string;
}

export interface RecoveryDiagnosis {
  jobId: string;
  targetModel: string;
  diskMayBeModified: boolean;
  recommendedAction: string;
  explanation: string;
}

export interface LocalImageInspection {
  metadata: ImageMetadata;
  sourceImagePath: string;
  mountedIsoPath: string | null;
}

export type CloneMode = "disk-clone" | "os-migration";

export interface CloneMigrationPlan {
  planId: string;
  mode: CloneMode;
  sourceFingerprint: DiskFingerprint;
  targetFingerprint: DiskFingerprint;
  sourceOsDrive: string;
  sourceUsedBytes: number;
  requiredTargetBytes: number;
  allocatedLetters?: [string, string, string];
  compatible: boolean;
  warnings: string[];
  errors: string[];
  diskpartScript: string;
  commands: PlannedCommand[];
  requiresExternalCaveatAck: boolean;
  confirmationPhrase: string;
}

export interface MultiCloneMigrationPlan {
  batchId: string;
  mode: CloneMode;
  sourceFingerprint: DiskFingerprint;
  sourceOsDrive: string;
  sourceUsedBytes: number;
  maxConcurrency: number;
  allCompatible: boolean;
  allocatedLetters: [string, string, string][];
  targets: CloneMigrationPlan[];
  warnings: string[];
  errors: string[];
  requiresExternalCaveatAck: boolean;
  confirmationPhrase: string;
}

export interface MultiTargetOutcome {
  planId: string;
  targetFingerprint: DiskFingerprint;
  allocatedLetters: [string, string, string];
  status: string;
  dryRun: boolean;
  identityRevalidated: boolean;
  commandsRun: PlannedCommand[];
  outputs: string[];
  error: string | null;
  elapsedSeconds: number;
}

export interface MultiCloneExecutionReport {
  batchId: string;
  mode: CloneMode;
  dryRun: boolean;
  maxConcurrency: number;
  completedCount: number;
  failedCount: number;
  skippedCount: number;
  outcomes: MultiTargetOutcome[];
}

export interface WinPeEnvironmentStatus {
  isWinpe: boolean;
  consistencyTier: string;
  warning: string | null;
}

export interface GptRelocationSummary {
  sectorSize: number;
  primaryHeaderLba: number;
  newBackupHeaderLba: number;
  newBackupEntryLba: number;
  newLastUsableLba: number;
  partitionEntryCount: number;
  partitionEntrySize: number;
  entryArrayCrc32Hex: string;
  primaryHeaderCrc32Hex: string;
  backupHeaderCrc32Hex: string;
  protectiveMbrUpdated: boolean;
}

export interface DiskSectorGeometry {
  logicalSectorSize: number;
  physicalSectorSize: number;
}

export interface RawDiskClonePlan {
  planId: string;
  planDigest?: string | null;
  sourceFingerprint: DiskFingerprint;
  targetFingerprint: DiskFingerprint;
  sourcePartitionStyle: PartitionStyle;
  sourcePartitionCount: number;
  sourceCapacityBytes: number;
  targetCapacityBytes: number;
  sourceSectorGeometry?: DiskSectorGeometry | null;
  targetSectorGeometry?: DiskSectorGeometry | null;
  chunkSizeBytes: number;
  requiresGptRelocation: boolean;
  verifyReadback: boolean;
  environment: WinPeEnvironmentStatus;
  requiresLiveOsAck: boolean;
  requiresExternalCaveatAck: boolean;
  compatible: boolean;
  warnings: string[];
  errors: string[];
  cleanupDiskpartScript: string;
  confirmationPhrase: string;
}

export interface RawDiskCloneReport {
  planId: string;
  dryRun: boolean;
  status: string;
  identityRevalidated: boolean;
  bytesCopied: number;
  bytesVerified: number;
  sourceSha256: string;
  targetSha256: string | null;
  copyVerified: boolean;
  layoutVerified: boolean;
  bootVerified?: boolean;
  verificationPassed: boolean;
  gptRelocation: GptRelocationSummary | null;
  postClonePartitionCount: number | null;
  elapsedSeconds: number;
  notes: string[];
}

export interface MultiCloneProgressEvent {
  batchId: string;
  planId: string;
  diskNumber: number;
  stage: string;
  stageLabel: string;
  percent: number;
  activeProgram: string;
  message: string;
  elapsedSeconds: number;
  done: boolean;
  error: string | null;
}

export interface CloneExecutionReport {
  planId: string;
  mode: CloneMode;
  dryRun: boolean;
  status: string;
  identityRevalidated: boolean;
  commandsRun: PlannedCommand[];
  outputs: string[];
}

export interface DeploymentProgressEvent {
  jobId: string;
  stage: string;
  stageLabel: string;
  percent: number;
  activeProgram: string;
  message: string;
  elapsedSeconds: number;
  done: boolean;
  error: string | null;
}

export type PartitionFs =
  | "ntfs"
  | "fat32"
  | "exfat"
  | "refs"
  | "apfs"
  | "hfs-plus"
  | "ext2"
  | "ext3"
  | "ext4"
  | "btrfs"
  | "xfs"
  | "zfs"
  | "swap"
  | "f2fs"
  | "squashfs";
export type PartitionCreateKind = "primary" | "efi" | "msr" | "recovery";

export type PartitionAction =
  | { type: "convert-style"; style: PartitionStyle }
  | { type: "clean-disk" }
  | {
      type: "create-partition";
      kind: PartitionCreateKind;
      size_mb: number | null;
      filesystem: PartitionFs | null;
      label: string | null;
      drive_letter: string | null;
    }
  | {
      type: "format-partition";
      partition_number: number;
      filesystem: PartitionFs;
      label: string | null;
      quick: boolean;
    }
  | { type: "delete-partition"; partition_number: number }
  | {
      type: "resize-partition";
      partition_number: number;
      shrink_mb: number | null;
      extend: boolean;
    }
  | {
      type: "assign-drive-letter";
      partition_number: number;
      drive_letter: string;
    }
  | {
      type: "remove-drive-letter";
      partition_number: number;
      drive_letter: string;
    };

export type PartitionRiskLevel =
  | "read-only"
  | "reversible-config"
  | "structural-modification"
  | "data-destructive";

export interface PartitionOperationPlan {
  planId: string;
  targetFingerprint: DiskFingerprint;
  summary: string;
  destructive: boolean;
  riskLevel?: PartitionRiskLevel;
  confirmationPhrase: string;
  warnings: string[];
  diskpartScript: string;
  command: PlannedCommand;
}

export interface PartitionOperationResult {
  planId: string;
  dryRun: boolean;
  summary: string;
  output: string;
  diskpartScript: string;
  verified?: boolean;
  verificationNote?: string;
}

export interface IssuedApproval {
  approvalId: string;
  planId: string;
  operationKind: string;
  planDigest: string;
  targetUniqueId: string;
  targetDeviceId: string;
  expiresAtUnix: number;
  externalCaveatAcknowledged: boolean;
}

export type ApprovalPlanRequest =
  | {
      kind: "windows-deploy";
      local_image: ImageMetadata;
      edition_index: number;
      device_id: string;
      install_method: InstallMethod;
    }
  | {
      kind: "clone-migrate";
      source_device_id: string;
      target_device_id: string;
      mode: CloneMode;
    }
  | {
      kind: "multi-clone-migrate";
      source_device_id: string;
      target_device_ids: string[];
      mode: CloneMode;
      max_concurrency: number;
    }
  | {
      kind: "raw-disk-clone";
      source_device_id: string;
      target_device_id: string;
      verify_readback: boolean;
      live_os_ack: boolean;
    }
  | {
      kind: "partition-op";
      device_id: string;
      action: PartitionAction;
    };

export interface AuditChainStatus {
  totalRecords: number;
  chainedRecords: number;
  legacyUnhashedRecords: number;
  valid: boolean;
  error: string | null;
}

export interface MultibootCategoryInfo {
  id: string;
  label: string;
  color: string;
}

export interface MultibootInstalledItem {
  category: string;
  fileName: string;
  sizeBytes: number;
  relativePath: string;
}

export interface MultibootDriveStatus {
  driveRoot: string;
  hasXivigDir: boolean;
  hasVentoyDir: boolean;
  hasVentoyJson: boolean;
  installedCount: number;
  totalImageBytes: number;
  items: MultibootInstalledItem[];
}

export interface VentoyBootloaderStatus {
  ventoyExePath: string | null;
  hasVtoyEfiPartition: boolean;
  partitionCount: number;
  isBootableLayout: boolean;
}

export interface PrepareMultibootReport {
  diskNumber: number;
  driveRoot: string;
  ventoyExeUsed: string;
  updateOnly: boolean;
  secureBootEnabled: boolean;
  filesystem: string;
  vtoyEfiVerified: boolean;
  driveStatus: MultibootDriveStatus;
  summary: string;
}

export interface WindowsOobeOptions {
  bypassOnlineAccount: boolean;
  localAccountUsername: string | null;
  localAccountPassword?: string | null;
  accountIsAdmin?: boolean;
  allowBlankPassword?: boolean;
}

export interface MultibootAddRequest {
  sourcePath: string;
  category: string | null;
}

export interface MultibootCopyOutcome {
  fileName: string;
  category: string;
  ok: boolean;
  skipped: boolean;
  bytesCopied: number;
  message: string;
}

export interface MultibootAddReport {
  driveRoot: string;
  dryRun: boolean;
  addedCount: number;
  skippedCount: number;
  failedCount: number;
  outcomes: MultibootCopyOutcome[];
  driveStatus: MultibootDriveStatus;
}

export interface MultibootProgressEvent {
  fileName: string;
  fileIndex: number;
  totalFiles: number;
  percent: number;
  bytesDone?: number;
  totalBytes?: number;
  speedMbps?: number | null;
  etaSeconds?: number | null;
  message: string;
  done: boolean;
  error: string | null;
}

export interface BackupArchiveSummary {
  archivePath: string;
  format: string;
  label: string;
  fs: string;
  hasVentoy: boolean;
  hasXivig: boolean;
  fileCount: number;
  totalBytes: number;
  archiveSizeBytes: number;
  manifestEntries: number;
}

export type BackupVerification =
  | { state: "not-requested" }
  | { state: "pending" }
  | { state: "verified"; files_checked: number; bytes_checked: number }
  | { state: "failed"; mismatched_paths: string[]; total_mismatches: number };

export interface RestoreConflictReport {
  archivePath: string;
  targetRoot: string;
  totalArchiveFiles: number;
  conflictingCount: number;
  conflictingPaths: string[];
  truncated: boolean;
}

export interface IncompleteRestoreTx {
  txDirName: string;
  targetRoot: string;
  diskNumber: number | null;
  diskModel: string | null;
  recordCount: number;
  affectedFiles: number;
  txCompleted: boolean;
  journalValid: boolean;
  metaSha256?: string | null;
  journalSha256?: string | null;
  statusSummary: string;
}

export interface BackupCreateReport {
  archivePath: string;
  dryRun: boolean;
  fileCount: number;
  totalBytes: number;
  archiveSizeBytes: number;
  verified: boolean;
  verification?: BackupVerification;
  hasVentoy: boolean;
  hasXivig: boolean;
  summary: string;
}

export interface BackupRestoreReport {
  archivePath: string;
  targetRoot: string;
  dryRun: boolean;
  restoredFiles: number;
  verifiedFiles: number;
  mismatchedFiles: string[];
  totalBytes: number;
  summary: string;
}

export interface FastCloneReport {
  sourceRoot: string;
  targetRoot: string;
  dryRun: boolean;
  copiedFiles: number;
  verifiedFiles: number;
  mismatchedFiles: string[];
  totalBytes: number;
  summary: string;
}

export interface BackupProgressEvent {
  stage: string;
  percent: number;
  bytesDone?: number;
  totalBytes?: number;
  speedMbps?: number | null;
  etaSeconds?: number | null;
  message: string;
  done: boolean;
  error: string | null;
}
