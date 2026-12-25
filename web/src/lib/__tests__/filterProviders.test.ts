import { describe, expect, test } from "bun:test";
import { filterProviders } from "../filterProviders";

const PROVIDERS = [
  { id: "issue-tracker", available: true, aliases: ["issue-tracker-cli"] },
  { id: "gws", available: true },
  { id: "gh", available: true },
  { id: "codex", available: true },
  { id: "gcloud", available: true },
  { id: "agy", available: true, aliases: ["antigravity"] },
  { id: "unknown", available: false },
];

describe("filterProviders", () => {
  test("keeps display name order locally and ID order on the fleet for a blank query", () => {
    expect(filterProviders(PROVIDERS, "   ", false)).toEqual({
      ids: ["agy", "codex", "gh", "gcloud", "gws", "issue-tracker"],
      total: 6,
    });
    expect(filterProviders(PROVIDERS, "", true)).toEqual({
      ids: ["agy", "codex", "gcloud", "gh", "gws", "issue-tracker"],
      total: 6,
    });
  });

  test("matches ordered letters regardless of case, spaces or punctuation in the name", () => {
    expect(filterProviders(PROVIDERS, "  IsTRk  ", false)).toEqual({ ids: ["issue-tracker"], total: 6 });
    expect(filterProviders(PROVIDERS, "CdX", true).ids).toEqual(["codex"]);
    expect(filterProviders(PROVIDERS, "gwp", true).ids).toEqual(["gws"]);
    expect(filterProviders(PROVIDERS, "dcx", false).ids).toEqual([]);
    expect(filterProviders(PROVIDERS, "xx", false).ids).toEqual([]);
  });

  test("requires every word, including words found only in aliases", () => {
    expect(filterProviders(PROVIDERS, "CLI   tracker", false).ids).toEqual(["issue-tracker"]);
    expect(filterProviders(PROVIDERS, "cloud google", true).ids).toEqual(["gcloud"]);
    expect(filterProviders(PROVIDERS, "issue google", true).ids).toEqual([]);
  });

  test("ranks exact IDs first and close matches ahead of gaps, breaking ties in the usual order", () => {
    const tools = ["abacus", "alphabet", "ab", "about"].map((id) => ({ id, available: true }));
    expect(filterProviders(tools, "ab", true).ids).toEqual(["ab", "abacus", "about", "alphabet"]);
  });

  test("counts each installed provider once across hosts and keeps aliases from every host", () => {
    const hosts = [...PROVIDERS, { id: "codex", available: true, aliases: ["custom"] }, ...PROVIDERS];
    expect(filterProviders(hosts, "custom", true)).toEqual({ ids: ["codex"], total: 6 });
    expect(filterProviders(hosts, "unknown", true)).toEqual({ ids: [], total: 6 });
    expect(filterProviders([], "gh", false)).toEqual({ ids: [], total: 0 });
  });
});
