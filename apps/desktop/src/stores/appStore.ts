import { create } from "zustand";
import {
  formatIpcError,
  getJobHistory,
  getRecoveryDiagnoses,
  getSystemTelemetry,
  isTauriRuntime,
  listDisks,
  listImages,
} from "../lib/ipc";
import { isSoundEnabled, setSoundEnabled as persistSoundEnabled } from "../lib/sound";
import type {
  DiskInfo,
  ImageMetadata,
  InstallMethod,
  JobHistoryRecord,
  NavSection,
  RecoveryDiagnosis,
  SystemTelemetry,
} from "../types";

export const DEPLOYMENT_WORKFLOW_STEPS = [
  "Select image",
  "Inspect image",
  "Select disk",
  "Inspect disk",
  "Compatibility",
  "Generate plan",
  "Approve changes",
  "Revalidate disk",
  "Execute",
  "Verify",
] as const;

export type ThemeMode = "dark" | "light";
export type MultibootSubTab = "bootloader" | "distros" | "browse" | "installed";
export type BackupSubTab = "overview" | "backup" | "restore" | "tools";

interface AppStoreState {
  activeSection: NavSection;
  multibootSubTab: MultibootSubTab;
  backupSubTab: BackupSubTab;
  theme: ThemeMode;
  soundEnabled: boolean;
  tauriAvailable: boolean;
  telemetry: SystemTelemetry | null;
  telemetryError: string | null;
  isPollingTelemetry: boolean;
  disks: DiskInfo[];
  images: ImageMetadata[];
  localImagePaths: Record<string, string>;
  mountedIsoPaths: Record<string, string>;
  history: JobHistoryRecord[];
  recoveryItems: RecoveryDiagnosis[];
  isScanningDisks: boolean;
  isManualRefreshing: boolean;
  isRefreshingAudit: boolean;
  isDeploying: boolean;
  lastScanError: string | null;
  selectedDeviceId: string;
  selectedImageId: string;
  selectedEditionIndex: number;
  selectedPartitionId: string | null;
  installMethod: InstallMethod;
  planApproved: boolean;
  readOnlyGuardEnabled: boolean;
  setActiveSection: (section: NavSection) => void;
  setMultibootSubTab: (tab: MultibootSubTab) => void;
  setBackupSubTab: (tab: BackupSubTab) => void;
  setTheme: (theme: ThemeMode) => void;
  toggleTheme: () => void;
  setSoundEnabled: (enabled: boolean) => void;
  refreshTelemetry: (opts?: { silent?: boolean }) => Promise<void>;
  refreshDisks: (opts?: { silent?: boolean }) => Promise<void>;
  refreshImages: () => Promise<void>;
  refreshAuditData: () => Promise<void>;
  refreshDashboardManual: () => Promise<void>;
  setIsDeploying: (busy: boolean) => void;
  setSelectedDeviceId: (deviceId: string) => void;
  setSelectedImageId: (imageId: string) => void;
  addLocalImage: (
    metadata: ImageMetadata,
    sourceImagePath: string,
    mountedIsoPath?: string | null
  ) => void;
  setSelectedEditionIndex: (editionIndex: number) => void;
  setSelectedPartitionId: (partitionId: string | null) => void;
  setInstallMethod: (method: InstallMethod) => void;
  setPlanApproved: (approved: boolean) => void;
}

function loadInitialTheme(): ThemeMode {
  try {
    const saved = window.localStorage.getItem("xivig-theme");
    return saved === "light" ? "light" : "dark";
  } catch {
    return "dark";
  }
}

function persistTheme(theme: ThemeMode): void {
  try {
    window.localStorage.setItem("xivig-theme", theme);
  } catch {
    // Ignore storage errors in restricted previews.
  }
}

export const useAppStore = create<AppStoreState>((set, get) => ({
  activeSection: "dashboard",
  multibootSubTab: "bootloader",
  backupSubTab: "overview",
  theme: loadInitialTheme(),
  soundEnabled: isSoundEnabled(),
  tauriAvailable: isTauriRuntime(),
  telemetry: null,
  telemetryError: null,
  isPollingTelemetry: false,
  disks: [],
  images: [],
  localImagePaths: {},
  mountedIsoPaths: {},
  history: [],
  recoveryItems: [],
  isScanningDisks: false,
  isManualRefreshing: false,
  isRefreshingAudit: false,
  isDeploying: false,
  lastScanError: null,
  selectedDeviceId: "",
  selectedImageId: "",
  selectedEditionIndex: 1,
  selectedPartitionId: null,
  installMethod: "manual_partition",
  planApproved: false,
  readOnlyGuardEnabled: true,
  setActiveSection: (activeSection) => set({ activeSection }),
  setMultibootSubTab: (multibootSubTab) =>
    set({ activeSection: "multiboot", multibootSubTab }),
  setBackupSubTab: (backupSubTab) =>
    set({ activeSection: "backup", backupSubTab }),
  setTheme: (theme) => {
    persistTheme(theme);
    set({ theme });
  },
  toggleTheme: () =>
    set((state) => {
      const next: ThemeMode = state.theme === "dark" ? "light" : "dark";
      persistTheme(next);
      return { theme: next };
    }),
  setSoundEnabled: (soundEnabled) => {
    persistSoundEnabled(soundEnabled);
    set({ soundEnabled });
  },
  refreshTelemetry: async (opts) => {
    if (!isTauriRuntime() || get().isPollingTelemetry) {
      return;
    }
    if (!opts?.silent) {
      set({ isPollingTelemetry: true, tauriAvailable: true });
    } else {
      set({ tauriAvailable: true });
    }
    try {
      const telemetry = await getSystemTelemetry();
      set({ telemetry, telemetryError: null, isPollingTelemetry: false });
    } catch (err) {
      set({
        telemetryError: formatIpcError(err),
        isPollingTelemetry: false,
      });
    }
  },
  refreshDisks: async (opts) => {
    if (!isTauriRuntime() || get().isScanningDisks) {
      return;
    }
    if (!opts?.silent) {
      set({ isScanningDisks: true, lastScanError: null });
    }
    try {
      const disks = await listDisks();
      const prev = get().disks;
      const diskSig = (arr: DiskInfo[]) =>
        arr
          .map(
            (d) =>
              `${d.fingerprint.uniqueId}|${d.fingerprint.diskNumber}|${d.partitionStyle}|${d.isReadOnly}|${d.partitions
                .map((p) => `${p.index}:${p.driveLetter ?? ""}:${p.filesystem}:${p.sizeBytes}:${p.label}`)
                .join(",")}`
          )
          .join(";");
      const unchanged = opts?.silent && diskSig(prev) === diskSig(disks);
      const currentSelected = get().selectedDeviceId;
      const stillExists = disks.some(
        (d) => d.fingerprint.deviceId === currentSelected
      );
      const fallbackDisk =
        disks.find((d) => !d.isSystemDisk && !d.isBootDisk) ?? disks[0];
      if (unchanged) {
        set({ isScanningDisks: false, lastScanError: null });
      } else {
        set({
          disks,
          isScanningDisks: false,
          lastScanError: null,
          selectedDeviceId: stillExists
            ? currentSelected
            : (fallbackDisk?.fingerprint.deviceId ?? ""),
          selectedPartitionId: stillExists
            ? get().selectedPartitionId
            : (fallbackDisk?.partitions[0]?.id ?? null),
        });
      }
    } catch (err) {
      set((state) => ({
        disks: state.disks,
        isScanningDisks: false,
        lastScanError: formatIpcError(err),
      }));
    }
  },
  refreshDashboardManual: async () => {
    if (get().isManualRefreshing) return;
    set({ isManualRefreshing: true });
    try {
      await Promise.all([
        get().refreshTelemetry(),
        get().refreshDisks(),
        get().refreshAuditData(),
      ]);
    } finally {
      set({ isManualRefreshing: false });
    }
  },
  refreshImages: async () => {
    if (!isTauriRuntime()) {
      return;
    }
    try {
      const images = await listImages();
      const currentId = get().selectedImageId;
      const first = images[0];
      const exists = images.some((i) => i.id === currentId);
      set({
        images,
        selectedImageId: exists ? currentId : (first?.id ?? ""),
        selectedEditionIndex: exists
          ? get().selectedEditionIndex
          : (first?.editions[0]?.index ?? 1),
      });
    } catch {
      set({ images: [] });
    }
  },
  refreshAuditData: async () => {
    if (!isTauriRuntime() || get().isRefreshingAudit) {
      return;
    }
    set({ isRefreshingAudit: true });
    try {
      const [history, recoveryItems] = await Promise.all([
        getJobHistory(),
        getRecoveryDiagnoses(),
      ]);
      set({ history, recoveryItems, isRefreshingAudit: false });
    } catch {
      // Preserve last loaded real audit records on transient error.
      set({ isRefreshingAudit: false });
    }
  },
  setIsDeploying: (isDeploying) => set({ isDeploying }),
  setSelectedDeviceId: (selectedDeviceId) => {
    set((state) => {
      const disk = state.disks.find(
        (d) => d.fingerprint.deviceId === selectedDeviceId
      );
      return {
        selectedDeviceId,
        selectedPartitionId: disk?.partitions[0]?.id ?? null,
        planApproved: false,
      };
    });
  },
  setSelectedImageId: (selectedImageId) => {
    set((state) => {
      const image = state.images.find((i) => i.id === selectedImageId);
      const firstEdition = image?.editions[0]?.index ?? 1;
      return {
        selectedImageId,
        selectedEditionIndex: firstEdition,
        planApproved: false,
      };
    });
  },
  addLocalImage: (metadata, sourceImagePath, mountedIsoPath) => {
    set((state) => {
      const filtered = state.images.filter((i) => i.id !== metadata.id);
      const nextMounted = { ...state.mountedIsoPaths };
      if (mountedIsoPath) {
        nextMounted[metadata.id] = mountedIsoPath;
      }
      return {
        images: [metadata, ...filtered],
        localImagePaths: {
          ...state.localImagePaths,
          [metadata.id]: sourceImagePath,
        },
        mountedIsoPaths: nextMounted,
        selectedImageId: metadata.id,
        selectedEditionIndex: metadata.editions[0]?.index ?? 1,
        planApproved: false,
      };
    });
  },
  setSelectedEditionIndex: (selectedEditionIndex) =>
    set({ selectedEditionIndex, planApproved: false }),
  setSelectedPartitionId: (selectedPartitionId) => set({ selectedPartitionId }),
  setInstallMethod: (installMethod) => set({ installMethod, planApproved: false }),
  setPlanApproved: (planApproved) => set({ planApproved }),
}));
