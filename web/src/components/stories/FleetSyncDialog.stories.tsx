import type { Meta, StoryObj } from "@storybook/react";
import { FleetSyncDialog } from "../FleetSyncDialog";
import { fixture_hubMachines, fixture_noop } from "./fixtures";

const meta: Meta<typeof FleetSyncDialog> = {
  title: "agent-auth-dashboard-ui/components/FleetSyncDialog",
  component: FleetSyncDialog,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    isOpen: false,
    providerId: "gh",
    preferredSource: "workstation",
    machines: fixture_hubMachines,
    onClose: fixture_noop,
    onUnauthorized: fixture_noop,
  },
};

export { Default as FleetSyncDialog };
