import type { Meta, StoryObj } from "@storybook/react";
import { ProviderCard } from "../ProviderCard";
import { fixture_cardUiStateIdle, fixture_noop, fixture_providerCardSignedIn } from "./fixtures";

const meta: Meta<typeof ProviderCard> = {
  title: "agent-auth-dashboard-ui/components/ProviderCard",
  component: ProviderCard,
  tags: ["!test"],
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  args: {
    card: fixture_providerCardSignedIn,
    machine: null,
    isHub: false,
    isOnline: true,
    hasCodexFleet: false,
    hasSyncTargets: false,
    uiState: fixture_cardUiStateIdle,
    nowMs: Date.parse("2026-12-21T18:00:10Z"),
    onToggleExpand: fixture_noop,
    onCheck: fixture_noop,
    onLogin: fixture_noop,
    onOpenFleetLogin: fixture_noop,
    onOpenFleetSync: fixture_noop,
    onInputChange: fixture_noop,
    onSubmitSession: fixture_noop,
    onCancelSession: fixture_noop,
    onDismissSession: fixture_noop,
    onRequestLogout: fixture_noop,
    onCancelLogout: fixture_noop,
    onConfirmLogout: fixture_noop,
    onToastError: fixture_noop,
  },
};

export { Default as ProviderCard };
