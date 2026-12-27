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
      <div>
        <div className="xv-eyebrow">Preferences</div>
        <h1 className="xv-page-title">Settings</h1>
        <p className="small xv-text-secondary mb-0 mt-1">
          Customize appearance and review enforced deployment safety policies.
        </p>
      </div>

      <div className="xv-panel d-flex flex-column gap-3">
        <div className="xv-section-label mb-0">Appearance</div>
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-3">
          <div>
            <div className="fw-semibold">Color Theme</div>
            <div className="small xv-text-secondary">
              Switch between Obsidian Studio (Dark) and Porcelain Titanium (Light).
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

      <div className="xv-panel d-flex flex-column gap-3">
        <div className="xv-section-label mb-0">Audio Feedback</div>
        <div className="d-flex flex-wrap justify-content-between align-items-center gap-3">
          <div>
            <div className="fw-semibold">Completion &amp; Error Chimes</div>
            <div className="small xv-text-secondary">
              Play synthesized chimes when deployments, clones, or partition operations
              complete, warn before erasing, or stop with an error.
            </div>
          </div>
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
        <div className="d-flex flex-wrap gap-2">
          <button
            type="button"
            className="btn btn-sm xv-btn-ghost"
            onClick={() => playSuccessSound(true)}
          >
            Test Success Chime
          </button>
          <button
            type="button"
            className="btn btn-sm xv-btn-ghost"
            onClick={() => playWarningSound(true)}
          >
            Test Warning Alert
          </button>
          <button
            type="button"
            className="btn btn-sm xv-btn-ghost"
            onClick={() => playErrorSound(true)}
          >
            Test Error Tone
          </button>
        </div>
      </div>

      <div className="xv-panel d-flex flex-column gap-3">
        <div className="xv-section-label mb-0">Safety Policies</div>
        <div className="xv-cmd-item d-flex flex-wrap justify-content-between align-items-center gap-3">
          <div>
            <div className="fw-semibold">Dry-Run Default &amp; Explicit Approval</div>
            <div className="small xv-text-secondary">
              Real Mode requires typed disk confirmation (<code>ERASE DISK N</code>) and
              pre-write identity revalidation.
            </div>
          </div>
          <span className="xv-badge xv-badge--safe">Enforced On</span>
        </div>
        <div className="xv-cmd-item d-flex flex-wrap justify-content-between align-items-center gap-3">
          <div>
            <div className="fw-semibold">Host System Disk Hard-Block</div>
            <div className="small xv-text-secondary">
              Blocks selection, partitioning, or formatting of the active OS / boot disk.
            </div>
          </div>
          <span className="xv-badge xv-badge--safe">Locked On</span>
        </div>
        <div className="xv-cmd-item d-flex flex-wrap justify-content-between align-items-center gap-3">
          <div>
            <div className="fw-semibold">Allowlisted Privileged Binaries</div>
            <div className="small xv-text-secondary">
              Only validated invocations of <code>diskpart</code>, <code>dism</code>,{" "}
              <code>bcdboot</code>, <code>reagentc</code>, and <code>robocopy</code> are
              permitted.
            </div>
          </div>
          <span className="xv-badge xv-badge--info">Verified</span>
        </div>
      </div>
    </div>
  );
}
