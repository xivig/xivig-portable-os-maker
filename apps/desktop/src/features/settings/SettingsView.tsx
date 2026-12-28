import {
  playErrorSound,
  playSuccessSound,
  playWarningSound,
} from "../../lib/sound";
import { useAppStore } from "../../stores/appStore";

export function SettingsView() {
  const theme = useAppStore((s) => s.theme);
  const setTheme = useAppStore((s) => s.setTheme);
  const soundEnabled = useAppStore((s) => s.soundEnabled);
  const setSoundEnabled = useAppStore((s) => s.setSoundEnabled);

  return (
    <div className="d-flex flex-column gap-3">
      <div className="xv-deploy-hero">
        <div className="xv-eyebrow mb-1">Preferences</div>
        <h1 className="xv-page-title mb-1">Settings</h1>
        <p className="small xv-text-secondary mb-0">
          Appearance, audio feedback &amp; enforced safety guardrails.
        </p>
      </div>

      <div className="xv-panel p-2 px-3 d-flex flex-column gap-2">
        <div className="xv-section-label mb-0">Appearance</div>
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
          <div>
            <div className="fw-semibold small">Color Theme</div>
            <div className="xv-text-secondary" style={{ fontSize: "0.76rem" }}>
              Obsidian Studio (Dark) or Porcelain Titanium (Light).
            </div>
          </div>
          <div className="xv-segmented" role="group" aria-label="Theme selection">
            <button
              type="button"
              className={`xv-segmented-btn ${
                theme === "dark" ? "xv-segmented-btn--active-safe" : ""
              }`}
              aria-pressed={theme === "dark"}
              onClick={() => setTheme("dark")}
            >
              Dark
            </button>
            <button
              type="button"
              className={`xv-segmented-btn ${
                theme === "light" ? "xv-segmented-btn--active-safe" : ""
              }`}
              aria-pressed={theme === "light"}
              onClick={() => setTheme("light")}
            >
              Light
            </button>
          </div>
        </div>
      </div>

      <div className="xv-panel p-2 px-3 d-flex flex-column gap-2">
        <div className="xv-section-label mb-0">Audio Feedback</div>
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-2">
          <div>
            <div className="fw-semibold small">Completion &amp; Error Chimes</div>
            <div className="xv-text-secondary" style={{ fontSize: "0.76rem" }}>
              Synthesized tones for completed jobs, warnings &amp; errors.
            </div>
          </div>
          <div className="d-flex flex-wrap align-items-center gap-2">
            <div className="xv-segmented" role="group" aria-label="Sound notifications">
              <button
                type="button"
                className={`xv-segmented-btn ${
                  soundEnabled ? "xv-segmented-btn--active-safe" : ""
                }`}
                aria-pressed={soundEnabled}
                onClick={() => {
                  setSoundEnabled(true);
                  playSuccessSound(true);
                }}
              >
                On
              </button>
              <button
                type="button"
                className={`xv-segmented-btn ${
                  !soundEnabled ? "xv-segmented-btn--active-danger" : ""
                }`}
                aria-pressed={!soundEnabled}
                onClick={() => setSoundEnabled(false)}
              >
                Muted
              </button>
            </div>
          </div>
        </div>
        <div className="d-flex flex-wrap gap-2">
          <button
            type="button"
            className="btn btn-sm xv-btn-ghost py-1 px-3"
            onClick={() => playSuccessSound(true)}
          >
            Test Success
          </button>
          <button
            type="button"
            className="btn btn-sm xv-btn-ghost py-1 px-3"
            onClick={() => playWarningSound(true)}
          >
            Test Warning
          </button>
          <button
            type="button"
            className="btn btn-sm xv-btn-ghost py-1 px-3"
            onClick={() => playErrorSound(true)}
          >
            Test Error
          </button>
        </div>
      </div>

      <div className="xv-panel p-2 px-3 d-flex flex-column gap-2">
        <div className="xv-section-label mb-0">Safety Policies</div>
        <div className="row g-2 row-cols-1 row-cols-md-3">
          <div className="col" style={{ minWidth: 0 }}>
            <div className="xv-cmd-item py-2 px-3 h-100 d-flex flex-column gap-2">
              <div className="d-flex justify-content-between align-items-center gap-2">
                <div className="fw-semibold small">Dry-Run Default &amp; Approval</div>
                <span className="xv-badge xv-badge--safe flex-shrink-0">Enforced On</span>
              </div>
              <div className="xv-text-secondary" style={{ fontSize: "0.75rem" }}>
                Typed confirmation (<code>ERASE DISK N</code>) + identity revalidation.
              </div>
            </div>
          </div>
          <div className="col" style={{ minWidth: 0 }}>
            <div className="xv-cmd-item py-2 px-3 h-100 d-flex flex-column gap-2">
              <div className="d-flex justify-content-between align-items-center gap-2">
                <div className="fw-semibold small">Host System Disk Hard-Block</div>
                <span className="xv-badge xv-badge--safe flex-shrink-0">Locked On</span>
              </div>
              <div className="xv-text-secondary" style={{ fontSize: "0.75rem" }}>
                Blocks OS / boot / protected volumes from destructive writes.
              </div>
            </div>
          </div>
          <div className="col" style={{ minWidth: 0 }}>
            <div className="xv-cmd-item py-2 px-3 h-100 d-flex flex-column gap-2">
              <div className="d-flex justify-content-between align-items-center gap-2">
                <div className="fw-semibold small">Allowlisted Privileged Binaries</div>
                <span className="xv-badge xv-badge--info flex-shrink-0">Verified</span>
              </div>
              <div className="xv-text-secondary" style={{ fontSize: "0.75rem" }}>
                Scoped to <code>diskpart</code>, <code>dism</code>, <code>bcdboot</code>,{" "}
                <code>reagentc</code>, <code>robocopy</code> &amp; pinned <code>Ventoy2Disk</code>.
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
