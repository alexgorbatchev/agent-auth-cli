import { expect, test } from "bun:test";
import type { IMachineView } from "../../types";
import { sshTargets } from "../sshTargets";

const MACHINE: IMachineView = {
  name: "desktop",
  display_name: "Desktop",
  state: "online",
  ssh_enabled: true,
  providers: [],
  since: null,
  version: null,
};

test("six online machines without SSH access explain the missing inventory", () => {
  const machines = Array.from({ length: 6 }, (_, index) => ({
    ...MACHINE,
    display_name: null,
    name: `host-${index}`,
    ssh_enabled: false,
  }));
  expect(sshTargets(true, machines, false)).toEqual({
    targets: [],
    notices: [
      "SSH access is disabled on host-0, host-1, host-2, host-3, host-4, host-5. Set AGENT_AUTH_SSH_SOCKET to the absolute path of a local agent socket and restart the dashboard service to enable access.",
    ],
  });
});

test("connection state takes precedence over stale capability flags", () => {
  expect(
    sshTargets(
      true,
      [
        MACHINE,
        { ...MACHINE, name: "build", display_name: null, state: "waiting", ssh_enabled: false },
        { ...MACHINE, name: "runner", display_name: null, state: "offline" },
      ],
      false,
    ),
  ).toEqual({
    targets: [{ machine: "desktop", hostLabel: "Desktop", apiMachine: "desktop" }],
    notices: ["Waiting for a connection from build.", "Offline: runner."],
  });
});

test("standalone inventory uses only the local opt-in", () => {
  expect(sshTargets(false, [MACHINE], true)).toEqual({
    targets: [{ machine: "local", hostLabel: "This machine", apiMachine: null }],
    notices: [],
  });
  expect(sshTargets(false, [], false).targets).toEqual([]);
});
