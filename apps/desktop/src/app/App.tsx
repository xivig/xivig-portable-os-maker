import { useEffect, useState } from "react";
import { Sidebar } from "../components/Sidebar";
import { BackupRestoreView } from "../features/backup/BackupRestoreView";
import { CloneMigrateView } from "../features/clone/CloneMigrateView";
import { DashboardView } from "../features/dashboard/DashboardView";
import { DeployView } from "../features/deployment/DeployView";
import { DevicesView } from "../features/devices/DevicesView";
import { ImagesView } from "../features/images/ImagesView";
import { HistoryView } from "../features/jobs/HistoryView";
import { MultibootView } from "../features/multiboot/MultibootView";
import { PartitionsView } from "../features/partitions/PartitionsView";
import { RecoveryView } from "../features/recovery/RecoveryView";
import { AboutView } from "../features/settings/AboutView";
import { SettingsView } from "../features/settings/SettingsView";
import { getAppInfo } from "../lib/ipc";
import { useAppStore } from "../stores/appStore";
import type { AppInfo, NavSection } from "../types";

const SECTION_META: Record<NavSection, { title: string; subtitle: string }> = {
  dashboard: {
    title: "Dashboard",
    subtitle: "Live hardware telemetry & connected storage overview",
  },
  deploy: {
    title: "Deploy OS",
    subtitle: "Guided UEFI / GPT Windows & native Linux deployment studio",
  },
  clone: {
    title: "Clone & Migrate",
    subtitle: "Used-space migration & isolated bootloader provisioning",
  },
  partitions: {
    title: "Partition Utility",
    subtitle: "Safe DiskPart manager for GPT/MBR, create, format, resize & clean",
  },
  multiboot: {
    title: "XIVIG MULTIBOOT INSTALLER",
    subtitle: "XIVIG ISO/IMG/VHD(x) category manager & Ventoy config",
  },
  backup: {
    title: "Backup & Restore",
    subtitle: "Fast xivig-file-backup-v1 .zip archives with SHA-256 verification",
  },
  images: {
    title: "Images",
    subtitle: "ISO, WIM, ESD & split SWM inspection workspace",
  },
  devices: {
    title: "Devices & Disks",
    subtitle: "Hardware identity, partition tables & health policy",
  },
  history: {
    title: "Deployment History",
    subtitle: "Tamper-evident local audit trail (jobs.jsonl)",
  },
  recovery: {
    title: "Recovery",
    subtitle: "Interrupted job checkpoints & disk state advisor",
  },
  settings: {
    title: "Settings",
    subtitle: "Theme preferences & enforced safety guardrails",
  },
  about: {
    title: "About Xivig OS Studio",
    subtitle: "Platform architecture, engine stack & release scope",
  },
};

export default function App() {
  const activeSection = useAppStore((s) => s.activeSection);
  const theme = useAppStore((s) => s.theme);
  const toggleTheme = useAppStore((s) => s.toggleTheme);
  const refreshTelemetry = useAppStore((s) => s.refreshTelemetry);
  const refreshDisks = useAppStore((s) => s.refreshDisks);
  const refreshImages = useAppStore((s) => s.refreshImages);
  const refreshAuditData = useAppStore((s) => s.refreshAuditData);
  const [appInfo, setAppInfo] = useState<AppInfo | null>(null);

  useEffect(() => {
    document.documentElement.setAttribute("data-bs-theme", theme);
  }, [theme]);

  useEffect(() => {
    let active = true;
    void getAppInfo().then((info) => {
      if (active) {
        setAppInfo(info);
      }
    });
    void refreshTelemetry();
    void refreshDisks();
    void refreshImages();
    void refreshAuditData();

    const telemetryTimer = window.setInterval(() => {
      if (document.visibilityState === "visible") {
        void refreshTelemetry({ silent: true });
      }
    }, 6000);

    // Hot-plug detection: silently detect newly plugged/unplugged disks every 6s
    // and immediately when the app window regains focus (never toggles Refresh button UI).
    const diskTimer = window.setInterval(() => {
      if (document.visibilityState === "visible" && !useAppStore.getState().isDeploying) {
        void refreshDisks({ silent: true });
      }
    }, 6000);

    const onFocus = () => {
      if (!useAppStore.getState().isDeploying) {
        void refreshDisks({ silent: true });
      }
    };
    window.addEventListener("focus", onFocus);

    return () => {
      active = false;
      window.clearInterval(telemetryTimer);
      window.clearInterval(diskTimer);
      window.removeEventListener("focus", onFocus);
    };
  }, [refreshTelemetry, refreshDisks, refreshImages, refreshAuditData]);

  const meta = SECTION_META[activeSection];

  return (
    <div className="xv-layout">
      <Sidebar version={appInfo?.version} />

      <div className="xv-workspace">
        <header className="xv-topbar">
          <div className="d-flex flex-column">
            <span className="xv-topbar-title">{meta.title}</span>
            <span className="xv-topbar-sub d-none d-sm-block">{meta.subtitle}</span>
          </div>

          <div className="d-flex flex-wrap align-items-center gap-2">
            <span className="xv-badge xv-badge--safe">
              <span
                className="xv-status-dot xv-status-dot--live"
                style={{ backgroundColor: "var(--xv-accent-bright)" }}
              />
              Live + Dry-Run Guard
            </span>
            <span className="xv-badge xv-badge--info d-none d-md-inline-flex font-monospace">
              Backend: {appInfo?.backendMode ?? "windows-native"}
            </span>
            <button
              type="button"
              className="xv-theme-toggle"
              onClick={toggleTheme}
              aria-label={
                theme === "dark" ? "Switch to light mode" : "Switch to dark mode"
              }
            >
              {theme === "dark" ? (
                <>
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <circle cx="12" cy="12" r="4" />
                    <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41" />
                  </svg>
                  <span>Light</span>
                </>
              ) : (
                <>
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z" />
                  </svg>
                  <span>Dark</span>
                </>
              )}
            </button>
          </div>
        </header>

        <main className="xv-content">
          <div key={activeSection} className="xv-view-enter">
            {activeSection === "dashboard" && <DashboardView />}
            {activeSection === "deploy" && <DeployView />}
            {activeSection === "clone" && <CloneMigrateView />}
            {activeSection === "partitions" && <PartitionsView />}
            {activeSection === "multiboot" && <MultibootView />}
            {activeSection === "backup" && <BackupRestoreView />}
            {activeSection === "images" && <ImagesView />}
            {activeSection === "devices" && <DevicesView />}
            {activeSection === "history" && <HistoryView />}
            {activeSection === "recovery" && <RecoveryView />}
            {activeSection === "settings" && <SettingsView />}
            {activeSection === "about" && <AboutView appInfo={appInfo} />}
          </div>
        </main>
      </div>
    </div>
  );
}
