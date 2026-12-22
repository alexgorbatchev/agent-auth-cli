import type { Meta, StoryObj } from "@storybook/react";
import { DashboardApp } from "../DashboardApp";

const meta: Meta<typeof DashboardApp> = {
  title: "agent-auth-dashboard-ui/components/DashboardApp",
  component: DashboardApp,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    initialIsHub: false,
  },
};

export { Default as DashboardApp };
