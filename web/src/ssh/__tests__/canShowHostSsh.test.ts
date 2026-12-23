import { expect, test } from "bun:test";
import type { IMachineView } from "../../types";
import { canShowHostSsh } from "../canShowHostSsh";

const MACHINE: IMachineView = {
  name: "desktop",
  display_name: "Desktop",
  state: "online",
  ssh_enabled: true,
  providers: [],
  since: null,
  version: null,
};

test("a selected provider hides the host's SSH keys", () => {
  expect(canShowHostSsh(MACHINE, "desktop--gh")).toBe(false);
  expect(canShowHostSsh(MACHINE, "desktop--aws")).toBe(false);
});

test("a selected host shows its SSH keys only while online with SSH enabled", () => {
  expect(canShowHostSsh(MACHINE, null)).toBe(true);
  expect(canShowHostSsh({ ...MACHINE, state: "offline" }, null)).toBe(false);
  expect(canShowHostSsh({ ...MACHINE, ssh_enabled: false }, null)).toBe(false);
  expect(canShowHostSsh(null, null)).toBe(false);
});
