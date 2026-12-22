import type { Meta, StoryObj } from "@storybook/react";
import { HubMatrix } from "../HubMatrix";
import { fixture_hubMachines, fixture_noop, fixture_sshInventory } from "./fixtures";

const meta: Meta<typeof HubMatrix> = {
  title: "agent-auth-dashboard-ui/components/HubMatrix",
  component: HubMatrix,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    machines: fixture_hubMachines,
    hasCodexFleet: true,
    selectedKey: "workstation--codex",
    selectedMachine: "workstation",
    selectedProvider: null,
    uiStates: {},
    signInQueue: null,
    nowMs: Date.parse("2026-12-21T18:00:10Z"),
    sshInventory: fixture_sshInventory,
    isSshLoading: false,
    sshError: "",
    onSelectCell: fixture_noop,
    onSelectMachine: fixture_noop,
    onSelectProvider: fixture_noop,
    onStartQueue: fixture_noop,
    onSkipQueue: fixture_noop,
    onStopQueue: fixture_noop,
    onToggleExpand: fixture_noop,
    onCheck: fixture_noop,
    onLogin: fixture_noop,
    onOpenFleetLogin: fixture_noop,
    onOpenFleetSync: fixture_noop,
    onInputChange: fixture_noop,
    onSubmitSession: fixture_noop,
    onCancelSession: fixture_noop,
    onDismissSession: fixture_noop,
    onRequestLogout: fixture_noop,
    onCancelLogout: fixture_noop,
    onConfirmLogout: fixture_noop,
    onToastError: fixture_noop,
    onRefreshSsh: fixture_noop,
    onManageSsh: fixture_noop,
    onUnlockSshKey: fixture_noop,
    onUnloadSshKey: fixture_noop,
  },
};

export { Default as HubMatrix };
