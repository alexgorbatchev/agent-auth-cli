import type { Meta, StoryObj } from "@storybook/react";
import { ProviderMark } from "../ProviderMark";

const meta: Meta<typeof ProviderMark> = {
  title: "agent-auth-dashboard-ui/components/ProviderMark",
  component: ProviderMark,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    providerId: "codex",
    size: "md",
  },
};

export { Default as ProviderMark };
