export interface WindowsOobeFormState {
  bypassOnlineAccount: boolean;
  createLocalAccount: boolean;
  localAccountUsername: string;
}

export const DEFAULT_WINDOWS_OOBE_STATE: WindowsOobeFormState = {
  bypassOnlineAccount: false,
  createLocalAccount: false,
  localAccountUsername: "",
};

export function toWindowsOobePayload(state: WindowsOobeFormState): {
  bypassOnlineAccount: boolean;
  localAccountUsername: string | null;
} | null {
  const user = state.createLocalAccount
    ? state.localAccountUsername.trim()
    : "";
  if (!state.bypassOnlineAccount && !user) return null;
  return {
    bypassOnlineAccount: state.bypassOnlineAccount,
    localAccountUsername: user || null,
  };
}

interface Props {
  idPrefix: string;
  value: WindowsOobeFormState;
  onChange: (next: WindowsOobeFormState) => void;
  disabled?: boolean;
  mode: "deploy" | "multiboot";
}

export function WindowsOobeOptionsCard({
  idPrefix,
  value,
  onChange,
  disabled = false,
  mode,
}: Props) {
  return (
    <div
      className="rounded-3 p-2 px-3 d-flex flex-column gap-1"
      style={{
        backgroundColor: "var(--xv-surface-2, rgba(99, 102, 241, 0.05))",
        border: "1px solid var(--xv-border-subtle)",
      }}
    >
      <div className="d-flex flex-wrap align-items-center justify-content-between gap-2">
        <span className="xv-section-label mb-0 text-nowrap">
          Windows User Experience (Win11 OOBE)
        </span>
        <span className="xv-badge xv-badge--info text-nowrap" style={{ fontSize: "0.66rem" }}>
          {mode === "deploy"
            ? "Panther\\unattend.xml"
            : "Ventoy auto_install"}
        </span>
      </div>

      <label className="form-check small d-flex align-items-start gap-2 mb-0" style={{ cursor: disabled ? "not-allowed" : "pointer" }}>
        <input
          id={`${idPrefix}-oobe-bypass`}
          type="checkbox"
          className="form-check-input mt-1 flex-shrink-0"
          checked={value.bypassOnlineAccount}
          disabled={disabled}
          onChange={(e) =>
            onChange({ ...value, bypassOnlineAccount: e.target.checked })
          }
        />
        <span>
          <strong>Remove requirement for an online Microsoft account</strong>{" "}
          <span className="xv-text-secondary">
            (sets <code>HideOnlineAccountScreens</code> + <code>BypassNRO</code>)
          </span>
        </span>
      </label>

      <div className="d-flex flex-wrap align-items-center gap-2">
        <label className="form-check small d-flex align-items-center gap-2 mb-0" style={{ cursor: disabled ? "not-allowed" : "pointer" }}>
          <input
            id={`${idPrefix}-oobe-local`}
            type="checkbox"
            className="form-check-input mt-0 flex-shrink-0"
            checked={value.createLocalAccount}
            disabled={disabled}
            onChange={(e) =>
              onChange({ ...value, createLocalAccount: e.target.checked })
            }
          />
          <span>
            <strong>Create a local account with username</strong>
          </span>
        </label>
        {value.createLocalAccount && (
          <input
            id={`${idPrefix}-oobe-username`}
            type="text"
            className="form-control form-control-sm font-monospace"
            style={{ maxWidth: 200 }}
            maxLength={20}
            placeholder="e.g. AdminPC"
            value={value.localAccountUsername}
            disabled={disabled}
            onChange={(e) =>
              onChange({ ...value, localAccountUsername: e.target.value })
            }
          />
        )}
      </div>

      <div className="xv-text-secondary" style={{ fontSize: "0.7rem" }}>
        {mode === "deploy"
          ? "Written atomically to Windows\\Panther\\unattend.xml after DISM apply (local Admin account, blank password)."
          : "Writes ventoy/unattend/<iso>.xml and merges auto_install into ventoy.json for added Windows-Installers ISOs (keeps setup interactive — never auto-wipes disks)."}
      </div>
    </div>
  );
}
