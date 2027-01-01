import type { Meta, StoryObj } from "@storybook/react";
import { UpgradesDialog } from "../UpgradesDialog";
import { fixture_noop } from "./fixtures";

const meta: Meta<typeof UpgradesDialog> = {
  title: "agent-auth-dashboard-ui/components/UpgradesDialog",
  component: UpgradesDialog,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    isOpen: false,
    machines: [],
    onClose: fixture_noop,
    onUnauthorized: fixture_noop,
  },
};

export { Default as UpgradesDialog };
