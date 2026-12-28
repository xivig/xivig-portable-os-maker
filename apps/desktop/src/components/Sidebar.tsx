import { useState, type ReactNode } from "react";
import packageJson from "../../package.json";
import {
  useAppStore,
  type BackupSubTab,
  type MultibootSubTab,
} from "../stores/appStore";
import type { NavSection } from "../types";

const NAV_ICONS: Record<NavSection, ReactNode> = {
  dashboard: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <rect x="3" y="3" width="7" height="7" rx="1.6" />
      <rect x="14" y="3" width="7" height="7" rx="1.6" />
      <rect x="14" y="14" width="7" height="7" rx="1.6" />
      <rect x="3" y="14" width="7" height="7" rx="1.6" />
    </svg>
  ),
  deploy: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <rect x="2" y="3" width="20" height="14" rx="2" />
      <path d="M12 7v6" />
      <path d="m9 10 3 3 3-3" />
      <path d="M8 21h8" />
      <path d="M12 17v4" />
    </svg>
  ),
  clone: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <rect x="9" y="9" width="13" height="13" rx="2" />
      <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" />
    </svg>
  ),
  partitions: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <rect x="3" y="5" width="18" height="14" rx="2" />
      <path d="M9 5v14M16 5v14" />
    </svg>
  ),
  multiboot: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <path d="M12 2v12" />
      <path d="m8 6 4-4 4 4" />
      <rect x="5" y="14" width="14" height="7" rx="2" />
      <path d="M9 17.5h.01M12 17.5h.01M15 17.5h.01" />
    </svg>
  ),
  backup: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <rect x="2" y="3" width="20" height="5" rx="1.4" />
      <path d="M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8" />
      <path d="M9.5 12.5h5" />
    </svg>
  ),
  images: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="12" r="9" />
      <circle cx="12" cy="12" r="2.5" />
    </svg>
  ),
  devices: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <rect x="3" y="6" width="18" height="12" rx="2" />
      <path d="M7 14h.01M11 14h6" />
    </svg>
  ),
  history: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <path d="M3 12a9 9 0 1 0 3-6.7L3 8" />
      <path d="M3 3v5h5" />
      <path d="M12 7v5l3 2" />
    </svg>
  ),
  recovery: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10Z" />
      <path d="m9 12 2 2 4-4" />
    </svg>
  ),
  settings: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.68.26 1.15.92 1.15 1.65s-.47 1.39-1.15 1.65V15Z" />
    </svg>
  ),
  about: (
    <svg className="xv-nav-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="12" r="9" />
      <path d="M12 16v-4M12 8h.01" />
    </svg>
  ),
};

const PRIMARY_NAV: { id: NavSection; label: string }[] = [
  { id: "dashboard", label: "Dashboard" },
  { id: "deploy", label: "Deploy OS" },
  { id: "clone", label: "Clone & Migrate" },
  { id: "partitions", label: "Partitions" },
  { id: "multiboot", label: "Multiboot USB" },
  { id: "backup", label: "Backup & Restore" },
  { id: "images", label: "Images" },
  { id: "devices", label: "Devices & Disks" },
];

const ADDITIONAL_NAV: { id: NavSection; label: string }[] = [
  { id: "history", label: "Deployment History" },
  { id: "recovery", label: "Recovery" },
  { id: "settings", label: "Settings" },
  { id: "about", label: "About Xivig OS Studio" },
];

const MULTIBOOT_SUBITEMS: { id: MultibootSubTab; label: string }[] = [
  { id: "bootloader", label: "Bootloader & Layout" },
  { id: "distros", label: "Choose a Distribution" },
  { id: "browse", label: "Queue & Add ISOs" },
  { id: "installed", label: "Installed ISOs" },
];

const BACKUP_SUBITEMS: { id: BackupSubTab; label: string }[] = [
  { id: "overview", label: "Quick Operations" },
  { id: "backup", label: "Backup Drive (.zip)" },
  { id: "restore", label: "Restore / Write" },
  { id: "tools", label: "Clone, Format & Audit" },
];

interface SidebarProps {
  version?: string;
}

export function Sidebar({ version }: SidebarProps) {
  const {
    activeSection,
    multibootSubTab,
    backupSubTab,
    setActiveSection,
    setMultibootSubTab,
    setBackupSubTab,
    telemetry,
  } = useAppStore();
  const [expandedMenus, setExpandedMenus] = useState<Record<"multiboot" | "backup", boolean>>({
    multiboot: false,
    backup: false,
  });

  const toggleParentMenu = (id: "multiboot" | "backup") => {
    if (activeSection !== id) {
      setActiveSection(id);
      setExpandedMenus({
        multiboot: id === "multiboot",
        backup: id === "backup",
      });
    } else {
      setExpandedMenus((prev) => ({
        multiboot: id === "multiboot" ? !prev.multiboot : false,
        backup: id === "backup" ? !prev.backup : false,
      }));
    }
  };

  return (
    <aside className="xv-sidebar" aria-label="Main navigation">
      <div className="xv-brand">
        <div className="xv-brand-logo-wrap">
          <img
            src="/app-icon.png"
            alt="Xivig OS Studio"
            className="xv-brand-logo"
          />
        </div>
        <div className="min-w-0">
          <div className="xv-brand-title">Xivig</div>
          <div className="xv-brand-sub">
            <span>OS Studio</span>
            <span className="xv-version-pill">v{version ?? packageJson.version}</span>
          </div>
        </div>
      </div>

      <nav className="flex-grow-1 d-flex flex-column gap-1">
        <div className="xv-nav-group-label">Workspace</div>
        {PRIMARY_NAV.map((item) => {
          const active = activeSection === item.id;
          if (item.id === "multiboot" || item.id === "backup") {
            const menuId = item.id;
            const isOpen = expandedMenus[menuId];
            const subItems =
              menuId === "multiboot" ? MULTIBOOT_SUBITEMS : BACKUP_SUBITEMS;
            return (
              <div key={menuId} className="d-flex flex-column gap-1">
                <button
                  type="button"
                  className={`xv-nav-item ${active ? "xv-nav-item--active" : ""} ${
                    isOpen ? "xv-nav-item--expanded" : ""
                  }`}
                  aria-expanded={isOpen}
                  aria-current={active && !isOpen ? "page" : undefined}
                  onClick={() => toggleParentMenu(menuId)}
                >
                  <span className="xv-nav-icon-box">{NAV_ICONS[menuId]}</span>
                  <span className="text-truncate flex-grow-1">{item.label}</span>
                  <svg
                    className={`xv-nav-chevron ${isOpen ? "xv-nav-chevron--open" : ""}`}
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2.1"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  >
                    <path d="m9 18 6-6-6-6" />
                  </svg>
                </button>
                {isOpen && (
                  <div className="xv-nav-sublist" role="group" aria-label={`${item.label} submenu`}>
                    {subItems.map((sub) => {
                      const subActive =
                        active &&
                        (item.id === "multiboot"
                          ? multibootSubTab === sub.id
                          : backupSubTab === sub.id);
                      return (
                        <button
                          key={sub.id}
                          type="button"
                          className={`xv-nav-subitem ${subActive ? "xv-nav-subitem--active" : ""}`}
                          aria-current={subActive ? "page" : undefined}
                          onClick={() =>
                            item.id === "multiboot"
                              ? setMultibootSubTab(sub.id as MultibootSubTab)
                              : setBackupSubTab(sub.id as BackupSubTab)
                          }
                        >
                          <span className="xv-nav-sublabel">{sub.label}</span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            );
          }
          return (
            <button
              key={item.id}
              type="button"
              className={`xv-nav-item ${active ? "xv-nav-item--active" : ""}`}
              aria-current={active ? "page" : undefined}
              onClick={() => setActiveSection(item.id)}
            >
              <span className="xv-nav-icon-box">{NAV_ICONS[item.id]}</span>
              <span className="text-truncate">{item.label}</span>
            </button>
          );
        })}

        <div className="xv-nav-group-label mt-3">Administration</div>
        {ADDITIONAL_NAV.map((item) => {
          const active = activeSection === item.id;
          return (
            <button
              key={item.id}
              type="button"
              className={`xv-nav-item ${active ? "xv-nav-item--active" : ""}`}
              aria-current={active ? "page" : undefined}
              onClick={() => setActiveSection(item.id)}
            >
              <span className="xv-nav-icon-box">{NAV_ICONS[item.id]}</span>
              <span className="text-truncate">{item.label}</span>
            </button>
          );
        })}
      </nav>

      <div className="xv-guard-card mt-3">
        <div className="d-flex align-items-center justify-content-between gap-2">
          <div className="d-flex align-items-center gap-2 small">
            <span
              className="xv-status-dot xv-status-dot--live"
              style={{
                backgroundColor: telemetry?.isElevated
                  ? "var(--xv-accent-bright)"
                  : "var(--xv-amber)",
              }}
            />
            <span className="fw-semibold xv-text-primary">Safety Guard</span>
          </div>
          <span
            className="font-monospace fw-bold"
            style={{ fontSize: "0.62rem", color: "var(--xv-accent-bright)" }}
          >
            {telemetry?.isElevated ? "ELEVATED" : "GUARDED"}
          </span>
        </div>
        <div className="xv-text-secondary mt-1" style={{ fontSize: "0.71rem" }}>
          Identity lock &amp; system disk block
        </div>
      </div>
    </aside>
  );
}
