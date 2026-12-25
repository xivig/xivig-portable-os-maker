import type { AppInfo } from "../../types";

interface AboutViewProps {
  appInfo: AppInfo | null;
}

export function AboutView({ appInfo }: AboutViewProps) {
  return (
    <div className="d-flex flex-column gap-4">
      <div>
        <div className="xv-eyebrow">Platform</div>
        <h1 className="xv-page-title">About Xivig PortableOS</h1>
      </div>

      <div className="xv-hero-card d-flex flex-column gap-3">
        <div className="d-flex align-items-center gap-3">
          <div className="xv-brand-logo-wrap xv-brand-logo-wrap--lg">
            <img
              src="/app-icon.png"
              alt="Xivig PortableOS"
              className="xv-brand-logo"
            />
          </div>
          <div>
            <div className="fw-bold fs-4 lh-1">
              Xivig PortableOS{" "}
              <span className="xv-version-pill align-middle">
                v{appInfo?.version ?? "1.0.0"}
              </span>
            </div>
            <div className="small xv-text-secondary mt-1">
              Conventional Windows and native Linux deployment utility for internal and
              external storage devices.
            </div>
          </div>
        </div>

        <div className="d-flex flex-wrap gap-2">
          <span className="xv-badge xv-badge--safe">Tauri 2 + Rust</span>
          <span className="xv-badge xv-badge--info">React + TypeScript</span>
          <span className="xv-badge">Bootstrap 5 + Zustand</span>
          <span className="xv-badge font-monospace">
            Backend: {appInfo?.backendMode ?? "mock"}
          </span>
        </div>
      </div>

      <div className="xv-panel">
        <div className="xv-section-label">Scope Clarification</div>
        <div className="xv-card" style={{ borderColor: "rgba(245, 158, 11, 0.34)" }}>
          <div className="small fw-semibold mb-1" style={{ color: "var(--xv-amber)" }}>
            External Disk Deployment Policy
          </div>
          <div className="small xv-text-secondary">
            Installing a conventional Windows installation onto an external disk is
            supported subject to hardware and boot compatibility. Operating it as a
            portable Windows To Go environment across different computers is{" "}
            <strong>not</strong> supported or promised.
          </div>
        </div>
      </div>
    </div>
  );
}
