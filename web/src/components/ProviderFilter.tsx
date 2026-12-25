import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
  InputGroupText,
  Kbd,
} from "@alexgorbatchev/shadcn";
import { SearchIcon, XIcon } from "lucide-react";
import { useRef, type ReactElement } from "react";
import { useEventListener } from "usehooks-ts";
import type { StringCallback } from "../types";

export interface IProviderFilterProps {
  query: string;
  count: number;
  total: number;
  onQueryChange: StringCallback;
}

export function ProviderFilter({ query, count, total, onQueryChange }: IProviderFilterProps): ReactElement {
  const inputRef = useRef<HTMLInputElement>(null);
  useEventListener("keydown", (event) => {
    if (
      event.key !== "/" ||
      event.defaultPrevented ||
      event.isComposing ||
      event.altKey ||
      event.ctrlKey ||
      event.metaKey ||
      event.shiftKey ||
      (event.target instanceof HTMLElement &&
        (event.target.isContentEditable ||
          event.target.closest("input, textarea, select, [role=textbox], [role=combobox], [role=dialog], [role=menu]")))
    ) {
      return;
    }
    event.preventDefault();
    inputRef.current?.select();
  });

  function clear(): void {
    onQueryChange("");
    inputRef.current?.focus();
  }

  return (
    <div data-testid="ProviderFilter">
      <InputGroup>
        <InputGroupInput
          ref={inputRef}
          id="provider-filter"
          role="searchbox"
          aria-label="Filter providers"
          aria-keyshortcuts="/"
          placeholder="Filter providers"
          inputMode="search"
          autoComplete="off"
          autoCapitalize="off"
          spellCheck={false}
          value={query}
          onValueChange={onQueryChange}
          onKeyDown={(event) => {
            if (event.key === "Escape" && !event.nativeEvent.isComposing) {
              event.preventDefault();
              clear();
            }
          }}
        />
        <InputGroupAddon>
          <SearchIcon aria-hidden />
        </InputGroupAddon>
        <InputGroupAddon align="inline-end">
          <InputGroupText>
            <span role="status" aria-label="Matching providers" className="text-xs whitespace-nowrap tabular-nums">
              {query.trim() ? `${count} of ${total}` : `${total} ${total === 1 ? "provider" : "providers"}`}
            </span>
          </InputGroupText>
          {query ? (
            <InputGroupButton size="icon-sm" aria-label="Clear provider filter" onClick={clear}>
              <XIcon aria-hidden />
            </InputGroupButton>
          ) : (
            <span className="hidden sm:inline-flex" aria-hidden="true">
              <Kbd>/</Kbd>
            </span>
          )}
        </InputGroupAddon>
      </InputGroup>
    </div>
  );
}
