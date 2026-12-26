import {
  Button,
  ConnectionStatus,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  type StreamState,
} from "@alexgorbatchev/shadcn";
import {
  ArrowUpCircleIcon,
  CheckIcon,
  KeyRoundIcon,
  MonitorIcon,
  MoonIcon,
  RefreshCwIcon,
  SunIcon,
  TerminalIcon,
} from "lucide-react";
import type { ReactElement } from "react";
import type { ActivePage, DashboardThemeMode, ThemeChangeCallback, VoidCallback } from "../types";

export interface IDashboardHeaderProps {
  isHub: boolean;
  version: string;
  machineCount: number;
  streamState: StreamState;
  onRetryStream: VoidCallback;
  isGated: boolean;
  activePage: ActivePage;
  isCheckingAll: boolean;
  isCheckAllDisabled: boolean;
  theme: DashboardThemeMode;
  onThemeChange: ThemeChangeCallback;
  onOpenSsh: VoidCallback;
  onOpenUpgrades: VoidCallback;
  onToggleTokens: VoidCallback;
  onCheckAll: VoidCallback;
}

interface IThemeOption {
  value: DashboardThemeMode;
  label: string;
}

const THEME_OPTIONS: readonly IThemeOption[] = [
  { value: "system", label: "System" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

function renderThemeIcon(theme: DashboardThemeMode): ReactElement {
  if (theme === "light") {
    return <SunIcon size={14} />;
  }
  if (theme === "dark") {
    return <MoonIcon size={14} />;
  }
  return <MonitorIcon size={14} />;
}

export function DashboardHeader({
  isHub,
  version,
  machineCount,
  streamState,
  onRetryStream,
  isGated,
  activePage,
  isCheckingAll,
  isCheckAllDisabled,
  theme,
  onThemeChange,
  onOpenSsh,
  onOpenUpgrades,
  onToggleTokens,
  onCheckAll,
}: IDashboardHeaderProps): ReactElement {
  const scopeLabel = isHub ? `${machineCount} ${machineCount === 1 ? "machine" : "machines"}` : "this machine";
  const maxWidthClass = isHub ? "max-w-[1380px]" : "max-w-[880px]";

  return (
    <header
      data-testid="DashboardHeader"
      className="sticky top-0 z-20 border-b border-border bg-background/90 backdrop-blur-sm"
    >
      {/* Below 940px the views get a row of their own: a hub that is reconnecting would cover the title. */}
      <div
        className={`mx-auto flex flex-wrap items-center gap-x-1.5 gap-y-2 px-3 py-2 sm:gap-x-2 sm:px-4 min-[940px]:min-h-14 min-[940px]:flex-nowrap ${maxWidthClass}`}
      >
        {/* The title line is cut short before it pushes the buttons onto another row. */}
        <div className="order-1 mr-auto min-w-0 grow basis-32 sm:basis-40">
          <div className="flex w-fit max-w-full items-baseline gap-1 sm:gap-2">
            <h1 className="m-0 shrink-0 text-base font-semibold tracking-tight">agent-auth</h1>
            <span id="sub" className="truncate text-xs text-muted-foreground">
              {version ? <span className="hidden sm:inline">v{version} · sign-in status for </span> : null}
              {scopeLabel}
            </span>
          </div>
        </div>

        {!isGated ? (
          <>
            <span className="order-2 flex shrink-0">
              <ConnectionStatus
                id="conn"
                state={streamState}
                labels={{ idle: "Connecting", open: "Live" }}
                onRetry={onRetryStream}
              />
            </span>

            <nav
              aria-label="Dashboard views"
              className="order-4 flex basis-full items-center gap-1.5 sm:gap-2 min-[940px]:order-3 min-[940px]:basis-auto"
            >
              <Button
                id="ssh"
                type="button"
                variant={activePage === "ssh" ? "secondary" : "outline"}
                size="sm"
                aria-current={activePage === "ssh" ? "page" : undefined}
                onClick={onOpenSsh}
              >
                <KeyRoundIcon data-icon="inline-start" size={14} />
                SSH keys
              </Button>
              {isHub ? (
                <Button id="upgrades" type="button" variant="outline" size="sm" onClick={onOpenUpgrades}>
                  <ArrowUpCircleIcon data-icon="inline-start" size={14} />
                  Upgrades
                </Button>
              ) : null}
              <Button
                id="tokens"
                type="button"
                variant={activePage === "tokens" ? "secondary" : "outline"}
                size="sm"
                aria-current={activePage === "tokens" ? "page" : undefined}
                onClick={onToggleTokens}
              >
                <TerminalIcon data-icon="inline-start" size={14} />
                <span className="sm:hidden">Tokens</span>
                <span className="hidden sm:inline">CLI tokens</span>
              </Button>
            </nav>
          </>
        ) : null}

        <div className="order-3 flex shrink-0 items-center gap-1.5 sm:gap-2 min-[940px]:order-4">
          {!isGated ? (
            <Button
              id="check-all"
              type="button"
              variant="outline"
              size="sm"
              aria-label="Check all"
              disabled={isCheckAllDisabled}
              loading={isCheckingAll}
              onClick={onCheckAll}
            >
              <RefreshCwIcon size={14} />
              <span className="hidden sm:inline">Check all</span>
            </Button>
          ) : null}

          <DropdownMenu>
            <DropdownMenuTrigger
              render={<Button id="theme-toggle" type="button" variant="outline" size="sm" aria-label="Theme" />}
            >
              {renderThemeIcon(theme)}
              <span className="hidden sm:inline">Theme</span>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              {THEME_OPTIONS.map((option) => (
                <DropdownMenuItem key={option.value} onClick={() => onThemeChange(option.value)}>
                  <span className="flex w-full items-center justify-between gap-3">
                    <span className="inline-flex items-center gap-2">
                      {renderThemeIcon(option.value)}
                      <span>{option.label}</span>
                    </span>
                    {theme === option.value ? <CheckIcon size={12} /> : null}
                  </span>
                </DropdownMenuItem>
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </div>
    </header>
  );
}
