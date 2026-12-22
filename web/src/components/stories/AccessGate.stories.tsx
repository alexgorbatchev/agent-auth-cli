import type { Meta, StoryObj } from "@storybook/react";
import { AccessGate } from "../AccessGate";
import { fixture_noop } from "./fixtures";

const meta: Meta<typeof AccessGate> = {
  title: "agent-auth-dashboard-ui/components/AccessGate",
  component: AccessGate,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    isHub: false,
    onAuthenticated: fixture_noop,
  },
};

export { Default as AccessGate };
