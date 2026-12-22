import type { Meta, StoryObj } from "@storybook/react";
import { SshSummary } from "../SshSummary";
import { fixture_noop, fixture_sshInventory } from "./fixtures";

const meta: Meta<typeof SshSummary> = {
  title: "agent-auth-dashboard-ui/components/SshSummary",
  component: SshSummary,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    isHub: false,
    inventory: fixture_sshInventory,
    isLoading: false,
    errorMessage: "",
    onRefresh: fixture_noop,
    onManage: fixture_noop,
    onUnlockKey: fixture_noop,
    onUnloadKey: fixture_noop,
  },
};

export { Default as SshSummary };
