import type { Meta, StoryObj } from "@storybook/react";
import { SshPage } from "../SshPage";
import { fixture_hubMachines, fixture_noop } from "./fixtures";

const meta: Meta<typeof SshPage> = {
  title: "agent-auth-dashboard-ui/components/SshPage",
  component: SshPage,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    isHub: true,
    machines: fixture_hubMachines,
    isLocalSshEnabled: true,
    filterMachine: null,
    onRefreshMachines: () => Promise.resolve(),
    onBack: fixture_noop,
    onClearFilter: fixture_noop,
    onUnauthorized: fixture_noop,
  },
};

export { Default as SshPage };
