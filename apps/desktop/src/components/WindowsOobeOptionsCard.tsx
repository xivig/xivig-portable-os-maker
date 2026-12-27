import { useEffect, useRef, useState } from "react";

export interface WindowsOobeFormState {
  bypassOnlineAccount: boolean;
  createLocalAccount: boolean;
  localAccountUsername: string;
  localAccountPassword: string;
  accountIsAdmin: boolean;
  allowBlankPassword: boolean;
}

export const DEFAULT_WINDOWS_OOBE_STATE: WindowsOobeFormState = {
  bypassOnlineAccount: false,
  createLocalAccount: false,
  localAccountUsername: "",
  localAccountPassword: "",
  accountIsAdmin: true,
  allowBlankPassword: false,
};

export function toWindowsOobePayload(state: WindowsOobeFormState): {
  bypassOnlineAccount: boolean;
  localAccountUsername: string | null;
  localAccountPassword: string | null;
  accountIsAdmin: boolean;
  allowBlankPassword: boolean;
} | null {
  const user = state.createLocalAccount
    ? state.localAccountUsername.trim()
    : "";
  if (!state.bypassOnlineAccount && !user) return null;
  return {
    bypassOnlineAccount: state.bypassOnlineAccount,
    localAccountUsername: user || null,
    localAccountPassword:
      user && !state.allowBlankPassword && state.localAccountPassword
        ? state.localAccountPassword
        : null,
    accountIsAdmin: state.accountIsAdmin,
    allowBlankPassword: Boolean(user && state.allowBlankPassword),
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
  const [showPassword, setShowPassword] = useState(false);
  const latestRef = useRef({ value, onChange });
  latestRef.current = { value, onChange };

  // Clear password from React state if the user navigates away or closes the view.
  useEffect(() => {
    return () => {
      const cur = latestRef.current;
      if (cur.value.localAccountPassword) {
        cur.onChange({ ...cur.value, localAccountPassword: "" });
      }
    };
  }, []);

  const handleGeneratePassword = () => {
    const alphabet =
      "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#$%&*-_";
    // Rejection sampling eliminates modulo bias when mapping CSPRNG bytes to the alphabet.
    const limit = Math.floor(256 / alphabet.length) * alphabet.length;
    const chars: string[] = [];
    const buf = new Uint8Array(32);
    while (chars.length < 16) {
      crypto.getRandomValues(buf);
      for (let i = 0; i < buf.length && chars.length < 16; i += 1) {
        const b = buf[i];
        if (b !== undefined && b < limit) {
          const ch = alphabet[b % alphabet.length];
          if (ch !== undefined) chars.push(ch);
        }
      }
    }
    setShowPassword(true);
    onChange({
      ...value,
      allowBlankPassword: false,
      localAccountPassword: chars.join(""),
    });
  };

  return (
    <div
      className="rounded-3 p-2 px-3 d-flex flex-column gap-2"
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
            (compatibility-tested <code>HideOnlineAccountScreens</code> + <code>BypassNRO</code>)
          </span>
        </span>
      </label>

      <div className="d-flex flex-column gap-1">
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
              <strong>Create a local account</strong>
            </span>
          </label>
          {value.createLocalAccount && (
            <>
              <input
                id={`${idPrefix}-oobe-username`}
                type="text"
                className="form-control form-control-sm font-monospace"
                style={{ maxWidth: 170 }}
                maxLength={20}
                placeholder="Username"
                value={value.localAccountUsername}
                disabled={disabled}
                onChange={(e) =>
                  onChange({ ...value, localAccountUsername: e.target.value })
                }
              />
              <select
                id={`${idPrefix}-oobe-role`}
                className="form-select form-select-sm"
                style={{ maxWidth: 145 }}
                value={value.accountIsAdmin ? "admin" : "user"}
                disabled={disabled}
                onChange={(e) =>
                  onChange({ ...value, accountIsAdmin: e.target.value === "admin" })
                }
              >
                <option value="admin">Administrator</option>
                <option value="user">Standard User</option>
              </select>
            </>
          )}
        </div>

        {value.createLocalAccount && (
          <div className="d-flex flex-wrap align-items-center gap-2 ps-4">
            <input
              id={`${idPrefix}-oobe-password`}
              type={showPassword ? "text" : "password"}
              className="form-control form-control-sm font-monospace"
              style={{ maxWidth: 190 }}
              placeholder={value.allowBlankPassword ? "Blank password (opt-in)" : "Set password (required)"}
              value={value.localAccountPassword}
              disabled={disabled || value.allowBlankPassword}
              autoComplete="new-password"
              onChange={(e) =>
                onChange({ ...value, localAccountPassword: e.target.value })
              }
            />
            <button
              type="button"
              className="btn btn-sm btn-outline-secondary py-0 px-2"
              disabled={disabled || value.allowBlankPassword}
              onClick={() => setShowPassword((v) => !v)}
            >
              {showPassword ? "Hide" : "Show"}
            </button>
            <button
              type="button"
              className="btn btn-sm btn-outline-primary py-0 px-2"
              disabled={disabled}
              onClick={handleGeneratePassword}
              title="Generate an unbiased random 16-character one-time password"
            >
              Generate
            </button>
            {value.localAccountPassword && (
              <button
                type="button"
                className="btn btn-sm btn-outline-secondary py-0 px-2"
                disabled={disabled}
                onClick={() => {
                  setShowPassword(false);
                  onChange({ ...value, localAccountPassword: "" });
                }}
                title="Clear password from memory"
              >
                Clear
              </button>
            )}
            <label className="form-check small d-flex align-items-center gap-1 mb-0" style={{ cursor: disabled ? "not-allowed" : "pointer" }}>
              <input
                id={`${idPrefix}-oobe-blank-ack`}
                type="checkbox"
                className="form-check-input mt-0 flex-shrink-0"
                checked={value.allowBlankPassword}
                disabled={disabled}
                onChange={(e) =>
                  onChange({
                    ...value,
                    allowBlankPassword: e.target.checked,
                    localAccountPassword: e.target.checked ? "" : value.localAccountPassword,
                  })
                }
              />
              <span className="xv-text-secondary" style={{ fontSize: "0.72rem" }}>
                Allow blank password (insecure)
              </span>
            </label>
          </div>
        )}
      </div>

      <div className="xv-text-secondary" style={{ fontSize: "0.7rem" }}>
        {mode === "deploy"
          ? "Written atomically to Windows\\Panther\\unattend.xml after DISM apply. Warning: Windows Setup requires the password in plaintext inside unattend.xml until setup finishes — never share or back up that file, and rotate the password after first login. Never logged to audit history."
          : "Writes ventoy/unattend/<iso>.xml and merges auto_install into ventoy.json (never auto-wipes disks). Warning: Windows Setup requires the password in plaintext inside that XML on the USB drive — treat the USB as sensitive and avoid copying/backing up ventoy/unattend/."}
      </div>
    </div>
  );
}
