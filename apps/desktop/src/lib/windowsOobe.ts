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
