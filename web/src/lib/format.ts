import { ACTIVE_SESSION_STATUSES, PROVIDER_DISPLAY_NAMES } from "../constants";
import type { IAccountFact, IAccountInfo, ICardUiState, ICellSummary, IMachineView, IProviderCard } from "../types";

export const DEFAULT_CARD_UI_STATE: ICardUiState = {
  isExpanded: false,
  isConfirmingLogout: false,
  busyAction: null,
  inputValue: "",
  selectedMethod: null,
};

export function cardKeyFor(machine: string | null, providerId: string): string {
  return machine ? `${machine}--${providerId}` : providerId;
}

export function displayNameFor(providerId: string): string {
  return PROVIDER_DISPLAY_NAMES[providerId] ?? providerId;
}

export function hostLabelFor(machine: IMachineView): string {
  return machine.display_name || machine.name;
}

export function compareAlpha(left: string, right: string): number {
  return left.localeCompare(right, undefined, { numeric: true, sensitivity: "base" });
}

export function isSessionActive(status: string | undefined): boolean {
  return Boolean(status && ACTIVE_SESSION_STATUSES.has(status));
}

export function formatAgo(iso: string | null | undefined, nowMs: number): string {
  if (!iso) {
    return "never";
  }
  const timestamp = Date.parse(iso);
  if (Number.isNaN(timestamp)) {
    return "just now";
  }
  const seconds = Math.max(0, Math.floor((nowMs - timestamp) / 1000));
  if (seconds < 45) {
    return "just now";
  }
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) {
    return `${minutes}m ago`;
  }
  const hours = Math.floor(minutes / 60);
  if (hours < 24) {
    return `${hours}h ago`;
  }
  const days = Math.floor(hours / 24);
  return `${days}d ago`;
}

export function formatCountdown(expiresAtIso: string, nowMs: number): string {
  const remainingSec = Math.max(0, Math.ceil((Date.parse(expiresAtIso) - nowMs) / 1000));
  const minutes = Math.floor(remainingSec / 60);
  const seconds = remainingSec % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

export function formatMachineMeta(machine: IMachineView, nowMs: number): string {
  const idPrefix = machine.display_name && machine.display_name !== machine.name ? `${machine.name} · ` : "";
  if (machine.state === "online") {
    const versionPart = `agent-auth ${machine.version ?? "?"}`;
    const connectedPart = machine.since ? ` · connected ${formatAgo(machine.since, nowMs)}` : "";
    return `${idPrefix}${versionPart}${connectedPart}`;
  }
  if (machine.since) {
    return `${idPrefix}Offline since ${formatAgo(machine.since, nowMs)} · showing the last status it reported`;
  }
  return `${idPrefix}Offline since the hub started`;
}

export function accountIdentityFor(account: IAccountInfo | null | undefined): string {
  if (!account) {
    return "";
  }
  return account.identity?.value || account.email || account.login || "";
}

export function accountSummaryFor(card: IProviderCard): string {
  const report = card.check.report;
  if (!report || report.status !== "authenticated" || !report.account) {
    return "";
  }
  const parts: string[] = [];
  const identity = accountIdentityFor(report.account);
  if (identity) {
    parts.push(identity);
  }
  if (report.account.host) {
    parts.push(report.account.host);
  }
  if (card.fleet_managed) {
    parts.push("Fleet");
  }
  return parts.join(" · ");
}

export function accountFactsFor(card: IProviderCard): IAccountFact[] {
  const report = card.check.report;
  if (!report || report.status !== "authenticated" || !report.account) {
    return [];
  }
  const account = report.account;
  const rows: IAccountFact[] = [];
  const identity = accountIdentityFor(account);
  if (identity) {
    rows.push({ label: "Account", value: identity });
  }
  if (account.host) {
    rows.push({ label: "Host", value: account.host });
  }
  if (account.plan) {
    rows.push({ label: "Plan", value: account.plan });
  }
  if (account.workspace) {
    rows.push({ label: "Workspace", value: account.workspace });
  }
  if (account.profile) {
    rows.push({ label: "Profile", value: account.profile });
  }
  if (account.auth_method) {
    rows.push({ label: "Signed in with", value: account.auth_method });
  }
  return rows;
}

export function cellSummaryFor(card: IProviderCard, isOnline: boolean): ICellSummary {
  if (!isOnline) {
    return { kind: "offline", label: "Offline", hasTrouble: true };
  }
  if (card.check.state === "checking") {
    return { kind: "busy", label: "Checking", hasTrouble: false };
  }
  if (card.logout.state === "running") {
    return { kind: "busy", label: "Signing out", hasTrouble: false };
  }
  if (card.session && isSessionActive(card.session.status)) {
    return { kind: "busy", label: "Signing in", hasTrouble: false };
  }
  const status = card.check.report?.status;
  if (status === "authenticated") {
    return { kind: "ok", label: "Signed in", hasTrouble: false };
  }
  if (status === "error") {
    return { kind: "bad", label: "Check failed", hasTrouble: true };
  }
  return { kind: "warn", label: "Signed out", hasTrouble: true };
}

export function extractAccessToken(raw: string): string | null {
  const trimmed = raw.trim();
  const fragmentMatch = /(?:^|[#&])token=([^&\s]+)/.exec(trimmed);
  if (fragmentMatch?.[1]) {
    try {
      return decodeURIComponent(fragmentMatch[1]);
    } catch {
      return fragmentMatch[1];
    }
  }
  if (/^[A-Za-z0-9_\-.~]{16,}$/.test(trimmed)) {
    return trimmed;
  }
  return null;
}

export function sanitizeWebUrl(raw: string | null | undefined): string | null {
  if (!raw) {
    return null;
  }
  try {
    const parsed = new URL(raw);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.href;
    }
    return null;
  } catch {
    return null;
  }
}

export async function copyTextToClipboard(value: string): Promise<boolean> {
  if (!navigator.clipboard?.writeText) {
    return false;
  }
  try {
    await navigator.clipboard.writeText(value);
    return true;
  } catch {
    return false;
  }
}
