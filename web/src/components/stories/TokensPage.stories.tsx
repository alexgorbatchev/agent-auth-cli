import type { Meta, StoryObj } from "@storybook/react";
import { TokensPage } from "../TokensPage";
import { fixture_noop } from "./fixtures";

const meta: Meta<typeof TokensPage> = {
  title: "agent-auth-dashboard-ui/components/TokensPage",
  component: TokensPage,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    isHub: false,
    sampleMachine: "workstation",
    onBack: fixture_noop,
    onToastError: fixture_noop,
    onUnauthorized: fixture_noop,
  },
};

export { Default as TokensPage };
