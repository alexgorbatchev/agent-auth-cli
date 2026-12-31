import { describe, expect, test } from "bun:test";
import {
  accountSummaryFor,
  cardKeyFor,
  cellSummaryFor,
  displayNameFor,
  errorMessageFor,
  extractAccessToken,
  formatCountdown,
  sanitizeWebUrl,
} from "../format";
import { getProviderLogoSvg } from "../providerIcons";
import type { IProviderCard } from "../../types";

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

  test("namespaces Antigravity SVG IDs per instance", () => {
    const first = getProviderLogoSvg("agy", "one");
    const second = getProviderLogoSvg("agy", "two");
    expect(first).toContain("ag_one_");
    expect(second).toContain("ag_two_");
  });
});
