import { expect, test } from "bun:test";
import { sshInventorySummary } from "../sshInventorySummary";

test("no inventory replies do not imply an empty key list", () => {
  expect(sshInventorySummary(0, 0, 6)).toBe("No key data from 6 machines");
  expect(sshInventorySummary(0, 0, 1)).toBe("No key data from 1 machine");
  expect(sshInventorySummary(0, 0, 0)).toBe("No machines in this view");
});

test("only successful inventories contribute to the key count", () => {
  expect(sshInventorySummary(0, 1, 1)).toBe("0 keys across 1 machine");
  expect(sshInventorySummary(1, 2, 6)).toBe("1 key across 2 of 6 machines");
  expect(sshInventorySummary(2, 6, 6)).toBe("2 keys across 6 machines");
});
