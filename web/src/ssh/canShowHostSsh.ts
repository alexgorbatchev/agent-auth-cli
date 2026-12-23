import type { IMachineView } from "../types";

/** SSH details belong to a host selection; a selected provider cell never shows them. */
export function canShowHostSsh(machine: IMachineView | null | undefined, selectedKey: string | null): boolean {
  return Boolean(machine && selectedKey === null && machine.ssh_enabled && machine.state === "online");
}
