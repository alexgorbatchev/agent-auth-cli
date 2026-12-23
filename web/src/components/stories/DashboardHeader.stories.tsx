import type { Meta, StoryObj } from "@storybook/react";
import { DashboardHeader } from "../DashboardHeader";
import { fixture_noop } from "./fixtures";

const meta: Meta<typeof DashboardHeader> = {
  title: "agent-auth-dashboard-ui/components/DashboardHeader",
  component: DashboardHeader,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    isHub: false,
    version: "2.8.0",
    machineCount: 1,
    streamState: "open",
    onRetryStream: fixture_noop,
    isGated: false,
    activePage: "main",
    isCheckingAll: false,
    isCheckAllDisabled: false,
    theme: "system",
    onThemeChange: fixture_noop,
    onOpenSsh: fixture_noop,
    onOpenUpgrades: fixture_noop,
    onToggleTokens: fixture_noop,
    onCheckAll: fixture_noop,
  },
};

export { Default as DashboardHeader };
