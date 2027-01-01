import { formatDuration } from "@alexgorbatchev/shadcn";
import { ACTIVE_SESSION_STATUSES, PROVIDER_DISPLAY_NAMES } from "../constants";
import type {
  IAccountFact,
  IAccountInfo,
  ICardUiState,
  ICellSummary,
  IMachineView,
  IProviderAccount,
  IProviderCard,
  IProviderCheckState,
  IProviderStatusReport,
  IProviderSwitchReport,
  ISwitchNotice,
} from "../types";

export const DEFAULT_CARD_UI_STATE: ICardUiState = {
  isExpanded: false,
  isConfirmingLogout: false,
  busyAction: null,
  switchNotice: null,
  inputValue: "",
  selectedMethod: null,
};

export function switchResultFor(report: IProviderStatusReport): string {
  const accounts = (report.accounts ?? []).map((account) => JSON.stringify([account.id, account.active])).sort();
  return JSON.stringify([report.status, report.error?.message, accounts]);
}

export function switchReplyExpectation(
  report: IProviderSwitchReport,
  observedChecks: number,
  isStreamInterrupted: boolean,
): ISwitchNotice["expected"] {
  if (report.checked_at) {
    return { checkedAt: report.checked_at };
  }
  // Older connectors omit the stamp. The prior check and one new report are unambiguous.
  return observedChecks > 2 || isStreamInterrupted ? null : { result: switchResultFor(report) };
}

export function switchNoticeAfterCheck(notice: ISwitchNotice, check: IProviderCheckState): ISwitchNotice | null {
  if (notice.expected && "checkedAt" in notice.expected) {
    const expectedAt = notice.expected.checkedAt;
    if (check.checked_at === expectedAt) {
      return { ...notice, checkedAt: expectedAt, expected: null };
    }
    if (check.checked_at === null) {
      return notice.checkedAt === null ? notice : null;
    }
    // These timestamps are UTC. Drop the trailing Z to compare fractional seconds without rounding.
    return check.checked_at.slice(0, -1) > expectedAt.slice(0, -1) ? null : notice;
  }
  if (check.checked_at === notice.checkedAt) {
    return notice;
  }
  // An HTTP rejection emits no report. Bind it to the card current when it arrives.
  // Older hub agents omit the switch timestamp, so match their report by its account state.
  if (notice.checkedAt === undefined || (check.report && notice.expected?.result === switchResultFor(check.report))) {
    return { ...notice, checkedAt: check.checked_at, expected: null };
  }
  return null;
}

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

export function isFleetSyncSource(card: IProviderCard): boolean {
  const report = card.check.report;
  if (
    !card.descriptor.available ||
    card.sync_mode === "none" ||
    card.fleet_managed ||
    report?.status !== "authenticated"
  ) {
    return false;
  }
  if (!card.descriptor.supports_accounts) {
    return true;
  }
  const accounts = report.accounts;
  return (
    accounts?.length === 1 &&
    accounts[0]?.active === true &&
    Boolean(report.account && report.account.credential_type !== "environment_token") &&
    (card.descriptor.id !== "airlift" || report.account?.profile === accounts[0].id)
  );
}

/** Rounds up, so a deadline reads 0:00 only once it has passed. */
export function formatCountdown(expiresAtIso: string, nowMs: number): string {
  const remainingSeconds = Math.ceil((Date.parse(expiresAtIso) - nowMs) / 1000);
  return formatDuration(remainingSeconds * 1000, { style: "clock" });
}

export function errorMessageFor(error: unknown): string {
  return error instanceof Error ? error.message : "Something went wrong.";
}

export function accountIdentityFor(account: IAccountInfo | null | undefined): string {
  if (!account) {
    return "";
  }
  return account.identity?.value || account.email || account.login || "";
}

export function accountRowsFor(accounts: readonly IProviderAccount[]) {
  const rows = accounts.map((account) => ({
    account,
    label: account.account.identity?.value || account.account.profile || account.id,
  }));
  const labelCounts = new Map<string, number>();
  for (const { label } of rows) {
    labelCounts.set(label, (labelCounts.get(label) ?? 0) + 1);
  }
  return rows.map(({ account, label }) => {
    const duplicate = (labelCounts.get(label) ?? 0) > 1;
    const detail = duplicate ? account.id : account.account.profile;
    return {
      account,
      label,
      detail: detail === label ? undefined : detail,
      name: duplicate && account.id !== label ? `${label} (${account.id})` : label,
      duplicate,
    };
  });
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
    parts.push("Fleet-managed");
  }
  // Keep the separator with the following part so wrapped subtitles never end on a dangling dot.
  return parts.join(" ·\u00a0");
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
