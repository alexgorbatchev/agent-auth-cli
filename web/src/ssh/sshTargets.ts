import { hostLabelFor } from "../lib/format";
import type { IMachineView } from "../types";

interface ISshHostQueryTarget {
  machine: string;
  hostLabel: string;
  apiMachine: string | null;
}

interface ISshTargets {
  targets: ISshHostQueryTarget[];
  notices: string[];
}

export function sshTargets(isHub: boolean, machines: IMachineView[], isLocalSshEnabled: boolean): ISshTargets {
  const notices: string[] = [];
  const targets: ISshHostQueryTarget[] = [];
  const disabled: string[] = [];
  const waiting: string[] = [];
  const offline: string[] = [];
  if (isHub) {
    for (const machine of machines) {
      const hostLabel = hostLabelFor(machine);
      if (machine.state === "waiting") {
        waiting.push(hostLabel);
      } else if (machine.state !== "online") {
        offline.push(hostLabel);
      } else if (!machine.ssh_enabled) {
        disabled.push(hostLabel);
      } else {
        targets.push({ machine: machine.name, hostLabel, apiMachine: machine.name });
      }
    }
  } else if (isLocalSshEnabled) {
    targets.push({ machine: "local", hostLabel: "This machine", apiMachine: null });
  } else {
    disabled.push("this machine");
  }
  if (waiting.length) {
    notices.push(`Waiting for a connection from ${waiting.join(", ")}.`);
  }
  if (offline.length) {
    notices.push(`Offline: ${offline.join(", ")}.`);
  }
  if (disabled.length) {
    notices.push(
      `SSH access is disabled on ${disabled.join(", ")}. Set AGENT_AUTH_SSH_SOCKET to the absolute path of a local agent socket and restart the dashboard service to enable access.`,
    );
  }

  return { targets, notices };
}
