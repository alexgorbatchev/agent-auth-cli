import { Fzf } from "fzf";
import type { IProviderDescriptor } from "../types";
import { compareAlpha, displayNameFor } from "./format";

interface IProviderMatches {
  ids: string[];
  total: number;
}

type SearchableProvider = Pick<IProviderDescriptor, "id" | "available" | "aliases">;

export function filterProviders(
  descriptors: readonly SearchableProvider[],
  query: string,
  isHub: boolean,
): IProviderMatches {
  const labels = new Map<string, Set<string>>();
  for (const { id, available, aliases } of descriptors) {
    if (!available) {
      continue;
    }
    const names = labels.get(id) ?? new Set([id, displayNameFor(id)]);
    for (const alias of aliases ?? []) {
      names.add(alias);
    }
    labels.set(id, names);
  }

  const ids = [...labels.keys()].sort((left, right) =>
    isHub
      ? compareAlpha(left, right)
      : compareAlpha(displayNameFor(left), displayNameFor(right)) || compareAlpha(left, right),
  );
  const text = query.trim().toLowerCase();
  if (!text) {
    return { ids, total: ids.length };
  }

  // Match each word within a single name. Joining the ID and name would
  // let a query match the same letters twice, e.g. "xx" in "codex Codex".
  const fields = [...labels].flatMap(([id, names]) => [...names].map((name) => ({ id, name })));
  const finder = new Fzf(fields, { selector: (field) => field.name, casing: "case-insensitive", sort: false });
  const scores = new Map(ids.map((id) => [id, 0]));
  for (const word of text.split(/\s+/u)) {
    const best = new Map<string, number>();
    for (const { item, score } of finder.find(word)) {
      best.set(item.id, Math.max(best.get(item.id) ?? 0, score));
    }
    for (const [id, total] of scores) {
      const score = best.get(id);
      if (score === undefined) {
        scores.delete(id);
      } else {
        scores.set(id, total + score);
      }
    }
    if (scores.size === 0) {
      break;
    }
  }
  const ranked = [...scores].sort(([left, a], [right, b]) => Number(right === text) - Number(left === text) || b - a);
  return { ids: ranked.map(([id]) => id), total: ids.length };
}
