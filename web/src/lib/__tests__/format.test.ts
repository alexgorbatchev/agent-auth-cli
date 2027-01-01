import { describe, expect, test } from "bun:test";
import {
  accountRowsFor,
  accountSummaryFor,
  cardKeyFor,
  cellSummaryFor,
  displayNameFor,
  errorMessageFor,
  extractAccessToken,
  formatCountdown,
  isFleetSyncSource,
  sanitizeWebUrl,
  switchNoticeAfterCheck,
  switchReplyExpectation,
  switchResultFor,
} from "../format";
import { getProviderLogoSvg } from "../providerIcons";
import type { IProviderCard, IProviderStatusReport, ISwitchNotice } from "../../types";

const SIGNED_IN_CARD: IProviderCard = {
  descriptor: {
    id: "codex",
    available: true,
    default_method: "device",
    supported_methods: ["device", "oauth"],
    supports_logout: true,
  },
  check: {
    state: "idle",
    checked_at: "2026-12-21T18:00:00Z",
    report: {
      status: "authenticated",
      account: { email: "dana@example.com" },
      error: null,
    },
  },
  session: null,
  logout: { state: "idle", error: null },
  fleet_capable: true,
  fleet_managed: false,
  sync_mode: "none",
};

describe("format helpers", () => {
  test("extracts access tokens from fragments and raw strings", () => {
    expect(extractAccessToken("http://127.0.0.1:7878/#token=abcdefghijklmnop")).toBe("abcdefghijklmnop");
    expect(extractAccessToken("abcdefghijklmnop")).toBe("abcdefghijklmnop");
    expect(extractAccessToken("short")).toBeNull();
  });

  test("sanitizes web URLs to http and https only", () => {
    expect(sanitizeWebUrl("https://example.com/auth")).toBe("https://example.com/auth");
    expect(sanitizeWebUrl("javascript:alert(1)")).toBeNull();
    expect(sanitizeWebUrl(null)).toBeNull();
  });

  test("formats card keys, display names, and countdowns", () => {
    expect(cardKeyFor(null, "codex")).toBe("codex");
    expect(cardKeyFor("workstation", "codex")).toBe("workstation--codex");
    expect(displayNameFor("aws")).toBe("AWS");
    expect(displayNameFor("airlift")).toBe("Airlift");
    expect(displayNameFor("android-fleet")).toBe("Android Fleet");
    expect(formatCountdown("2026-12-21T18:15:00Z", Date.parse("2026-12-21T18:00:00Z"))).toBe("15:00");
    expect(formatCountdown("2026-12-21T18:15:00Z", Date.parse("2026-12-21T18:14:59.900Z"))).toBe("0:01");
    expect(formatCountdown("2026-12-21T18:15:00Z", Date.parse("2026-12-21T18:20:00Z"))).toBe("0:00");
  });

  test("words failures from errors and hides anything else", () => {
    expect(errorMessageFor(new Error("Token limit reached"))).toBe("Token limit reached");
    expect(errorMessageFor({ code: 500 })).toBe("Something went wrong.");
  });

  test("summarizes online and offline provider cells", () => {
    expect(cellSummaryFor(SIGNED_IN_CARD, true).kind).toBe("ok");
    expect(cellSummaryFor(SIGNED_IN_CARD, false).kind).toBe("offline");
  });

  test("labels fleet management in the signed-in account summary", () => {
    expect(accountSummaryFor({ ...SIGNED_IN_CARD, fleet_managed: true })).toBe("dana@example.com ·\u00a0Fleet-managed");
  });

  test("includes native selectors in matching account labels and keeps unique profile details", () => {
    const identity = { value: "dana@example.com" };
    const accounts = [
      { id: "user-personal", active: true, account: { identity } },
      { id: "user-work", active: false, account: { identity } },
      { id: "ops", active: false, account: { identity: { ...identity, value: "ops@example.com" }, profile: "ops" } },
      { id: "fallback", active: false, account: {} },
    ];
    expect(accountRowsFor(accounts).map(({ name, detail }) => [name, detail])).toEqual([
      ["dana@example.com (user-personal)", "user-personal"],
      ["dana@example.com (user-work)", "user-work"],
      ["ops@example.com", "ops"],
      ["fallback", undefined],
    ]);
  });

  test("orders switch feedback by the published check even when reports agree", () => {
    const active = (id: string): IProviderStatusReport => ({
      status: "authenticated",
      accounts: [{ id, active: true, account: {} }],
    });
    const prior = { state: "idle" as const, checked_at: "2026-01-01T00:00:00.0001Z", report: active("alice") };
    const switched = { ...prior, checked_at: "2026-01-01T00:00:00.0002Z", report: active("bob") };
    const later = { ...switched, checked_at: "2026-01-01T00:00:00.00021Z" };
    const notice: ISwitchNotice = {
      kind: "success",
      message: "GitHub CLI switched to bob.",
      accountId: "bob",
      checkedAt: prior.checked_at,
      expected: { checkedAt: switched.checked_at },
    };
    expect(switchNoticeAfterCheck(notice, prior)).toBe(notice);
    expect(switchNoticeAfterCheck(notice, { ...prior, checked_at: "2026-01-01T00:00:00Z" })).toBe(notice);
    expect(switchNoticeAfterCheck(notice, later)).toBeNull();
    const published = switchNoticeAfterCheck(notice, switched);
    expect(published).toEqual({ ...notice, checkedAt: switched.checked_at, expected: null });
    expect(switchNoticeAfterCheck(published!, later)).toBeNull();
    expect(switchNoticeAfterCheck(notice, { ...later, checked_at: null, report: null })).toBeNull();
  });

  test("announces a rejected switch after an intervening check and clears it on the next check", () => {
    const failure: ISwitchNotice = {
      kind: "error",
      message: "Provider busy",
      accountId: "bob",
      checkedAt: undefined,
      expected: null,
    };
    const current = { state: "idle" as const, checked_at: "current", report: null };
    const visible = switchNoticeAfterCheck(failure, current);
    expect(visible).toEqual({ ...failure, checkedAt: "current" });
    expect(switchNoticeAfterCheck(visible!, current)).toBe(visible);
    expect(switchNoticeAfterCheck(visible!, { ...current, checked_at: "next" })).toBeNull();
  });

  test("does not match an older agent's unconfirmed result to a list with the target removed", () => {
    const active = { id: "alice", active: true, account: {} };
    const report: IProviderStatusReport = { status: "authenticated", accounts: [active] };
    const unconfirmed = {
      ...report,
      accounts: [...(report.accounts ?? []), { id: "bob", active: false, account: {} }],
    };
    const notice: ISwitchNotice = {
      kind: "error",
      message: "Could not confirm the selected account.",
      accountId: "bob",
      checkedAt: "before",
      expected: { result: switchResultFor(unconfirmed) },
    };
    const next = { state: "idle" as const, checked_at: "after", report };
    expect(switchNoticeAfterCheck(notice, next)).toBeNull();
    expect(switchNoticeAfterCheck(notice, { ...next, report: unconfirmed })).toEqual({
      ...notice,
      checkedAt: "after",
      expected: null,
    });
  });

  test("only matches a legacy switch reply while its check can be identified", () => {
    const report: IProviderStatusReport = {
      status: "authenticated",
      accounts: [{ id: "bob", active: true, account: {} }],
    };
    const olderReply = { result: switchResultFor(report) };
    expect(switchReplyExpectation(report, 1, false)).toEqual(olderReply);
    expect(switchReplyExpectation(report, 2, false)).toEqual(olderReply);
    expect(switchReplyExpectation(report, 3, false)).toBeNull();
    expect(switchReplyExpectation(report, 2, true)).toBeNull();
    expect(switchReplyExpectation({ ...report, checked_at: "switch-check" }, 3, true)).toEqual({
      checkedAt: "switch-check",
    });
  });

  test("offers fleet sync only from an eligible signed-in source", () => {
    const card: IProviderCard = {
      ...SIGNED_IN_CARD,
      descriptor: { ...SIGNED_IN_CARD.descriptor, id: "gh", supports_accounts: true },
      sync_mode: "lease",
    };
    const work = { id: "work", active: true, account: { login: "work" } };
    const personal = { id: "personal", active: false, account: { login: "personal" } };
    const report = { status: "authenticated" as const, account: work.account, accounts: [work] };
    card.check = { ...card.check, report };
    expect(isFleetSyncSource(card)).toBe(true);
    expect(isFleetSyncSource({ ...card, fleet_managed: true })).toBe(false);
    card.check.report = { ...report, accounts: [work, personal] };
    expect(isFleetSyncSource(card)).toBe(false);
    card.check.report = { ...report, account: { ...work.account, credential_type: "environment_token" } };
    expect(isFleetSyncSource(card)).toBe(false);
    card.check.report = { status: "authenticated", account: work.account };
    expect(isFleetSyncSource(card)).toBe(false);
  });

  test("namespaces Antigravity SVG IDs per instance", () => {
    const first = getProviderLogoSvg("agy", "one");
    const second = getProviderLogoSvg("agy", "two");
    expect(first).toContain("ag_one_");
    expect(second).toContain("ag_two_");
  });
});
