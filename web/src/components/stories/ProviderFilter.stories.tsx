import type { Meta, StoryObj } from "@storybook/react";
import { useState } from "react";
import { expect } from "storybook/test";
import { ProviderFilter } from "../ProviderFilter";
import { fixture_noop } from "./fixtures";

const meta: Meta<typeof ProviderFilter> = {
  title: "agent-auth-dashboard-ui/components/ProviderFilter",
  component: ProviderFilter,
  args: { query: "", count: 3, total: 3, onQueryChange: fixture_noop },
  render: function Render(args) {
    const [query, setQuery] = useState(args.query);
    return <ProviderFilter {...args} query={query} count={query ? 1 : args.total} onQueryChange={setQuery} />;
  },
};

export default meta;
type Story = StoryObj<typeof meta>;

const Default: Story = {
  play: async ({ canvas, userEvent }) => {
    const field = canvas.getByRole("searchbox", { name: "Filter providers" });
    await userEvent.keyboard("/");
    await expect(field).toHaveFocus();
    await userEvent.keyboard("cdx");
    await expect(canvas.getByRole("status")).toHaveTextContent("1 of 3");
    await userEvent.keyboard("{Escape}");
    await expect(field).toHaveValue("");
    await userEvent.type(field, "gh");
    await userEvent.click(canvas.getByRole("button", { name: "Clear provider filter" }));
    await expect(field).toHaveFocus();
    await expect(field).toHaveValue("");
  },
};

export { Default as ProviderFilter };
