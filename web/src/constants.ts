export const PROVIDER_DISPLAY_NAMES: Record<string, string> = {
  codex: "Codex",
  claude: "Claude Code",
  agy: "Antigravity",
  opencode: "OpenCode",
  remarkable: "reMarkable",
  gh: "GitHub CLI",
  "issue-tracker": "Issue Tracker",
  twg: "Atlassian TWG",
  gws: "Google Workspace",
  gcloud: "Google Cloud",
  docker: "Docker Hub",
  npm: "npm",
  vercel: "Vercel",
  amp: "Amp",
  fly: "Fly.io",
  aws: "AWS",
  airlift: "Airlift",
  "android-fleet": "Android Fleet",
};

export const METHOD_LABELS: Record<string, string> = {
  pairing: "Device pairing",
  device: "Device code",
  oauth: "Browser sign-in",
  api_key: "API key",
};

export const INPUT_LABELS: Record<string, string> = {
  code: "Copy the whole code the page shows after you approve, and paste it here",
  code_or_url: "Paste the code from the approval page, or the full page address",
  callback_url_optional: "If the browser could not open the local callback page, paste its address here",
  secret: "Paste the API key you created in the console",
};

export const UPGRADE_STATUS_LABELS: Record<string, string> = {
  sign_in: "Waiting for sign-in",
  waiting_hub: "Waiting for hub",
  rolled_back: "Rolled back",
  unmanaged: "Updater required",
  unknown: "Version unknown",
  current: "Installed",
  queued: "Queued",
  installing: "Installing",
  offline: "Offline",
  manual: "Manual",
  ahead: "Ahead",
  failed: "Failed",
};

export const TOKEN_DAY_OPTIONS = [1, 7, 30, 90, 365] as const;

export const SSH_LIFETIME_OPTIONS = [
  { value: "0", label: "Agent default" },
  { value: "3600", label: "1 hour" },
  { value: "28800", label: "8 hours" },
  { value: "86400", label: "1 day" },
] as const;

export const ACTIVE_SESSION_STATUSES = new Set<string>(["starting", "awaiting_input", "exchanging"]);
