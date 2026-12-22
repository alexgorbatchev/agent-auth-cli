import type { Meta, StoryObj } from "@storybook/react";
import { FleetCodexDialog } from "../FleetCodexDialog";
import { fixture_hubMachines, fixture_noop } from "./fixtures";

const meta: Meta<typeof FleetCodexDialog> = {
  title: "agent-auth-dashboard-ui/components/FleetCodexDialog",
  component: FleetCodexDialog,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    isOpen: false,
    machines: fixture_hubMachines,
    fallbackMachine: "workstation",
    supportedMethods: ["device", "oauth"],
    defaultMethod: "device",
    onClose: fixture_noop,
    onSingleMachineLogin: fixture_noop,
    onUnauthorized: fixture_noop,
  },
};

export { Default as FleetCodexDialog };
