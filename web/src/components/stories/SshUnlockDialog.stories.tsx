import type { Meta, StoryObj } from "@storybook/react";
import { SshUnlockDialog } from "../SshUnlockDialog";
import { fixture_noop, fixture_sshUnlockRows } from "./fixtures";

const meta: Meta<typeof SshUnlockDialog> = {
  title: "agent-auth-dashboard-ui/components/SshUnlockDialog",
  component: SshUnlockDialog,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    isOpen: false,
    isHub: true,
    title: "Work key",
    fingerprint: "SHA256:examplefingerprint1234567890",
    rows: fixture_sshUnlockRows,
    onClose: fixture_noop,
    onUnlocked: fixture_noop,
    onUnauthorized: fixture_noop,
  },
};

export { Default as SshUnlockDialog };
