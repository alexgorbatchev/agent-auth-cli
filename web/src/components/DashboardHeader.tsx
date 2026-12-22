import { Badge, Button, Spinner } from "@alexgorbatchev/shadcn";
import type { ReactElement } from "react";
import type { ActivePage, ConnectionIndicatorKind, VoidCallback } from "../types";

export interface IDashboardHeaderProps {
  isHub: boolean;
  version: string;
  machineCount: number;
  connectionKind: ConnectionIndicatorKind;
  connectionLabel: string;
  isGated: boolean;
  activePage: ActivePage;
  isCheckingAll: boolean;
  isCheckAllDisabled: boolean;
  onOpenSsh: VoidCallback;
  onOpenUpgrades: VoidCallback;
  onToggleTokens: VoidCallback;
  onCheckAll: VoidCallback;
}

export function DashboardHeader({
  isHub,
  version,
  machineCount,
  connectionKind,
  connectionLabel,
  isGated,
  activePage,
  isCheckingAll,
  isCheckAllDisabled,
  onOpenSsh,
  onOpenUpgrades,
  onToggleTokens,
  onCheckAll,
}: IDashboardHeaderProps): ReactElement {
  const badgeVariant = connectionKind === "live" ? "success" : connectionKind === "retry" ? "warning" : "outline";
  const scopeLabel = isHub ? `${machineCount} ${machineCount === 1 ? "machine" : "machines"}` : "this machine";
  const maxWidthClass = isHub ? "max-w-[1380px]" : "max-w-[880px]";

  return (
    <header
      data-testid="DashboardHeader"
      className="sticky top-0 z-20 border-b border-border bg-background/90 backdrop-blur-sm"
    >
      <div className={`mx-auto flex min-h-14 flex-wrap items-center gap-2 px-4 py-2 ${maxWidthClass}`}>
        <div className="mr-auto flex min-w-0 items-baseline gap-2">
          <h1 className="m-0 text-base font-semibold tracking-tight">agent-auth</h1>
          <span id="sub" className="truncate text-xs text-muted-foreground">
            {version ? <span className="hidden sm:inline">v{version} · sign-in status for </span> : null}
            {scopeLabel}
          </span>
        </div>

        {!isGated ? (
          <div className="flex flex-wrap items-center gap-2">
            <span id="conn" role="status" aria-live="polite">
              <Badge variant={badgeVariant}>
                <span id="conn-text">{connectionLabel}</span>
              </Badge>
            </span>
            <Button
              id="ssh"
              type="button"
              variant={activePage === "ssh" ? "secondary" : "outline"}
              size="sm"
              aria-current={activePage === "ssh" ? "page" : undefined}
              onClick={onOpenSsh}
            >
              SSH keys
            </Button>
            {isHub ? (
              <Button id="upgrades" type="button" variant="outline" size="sm" onClick={onOpenUpgrades}>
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
              CLI tokens
            </Button>
            <Button
              id="check-all"
              type="button"
              variant="outline"
              size="sm"
              disabled={isCheckAllDisabled || isCheckingAll}
              aria-busy={isCheckingAll || undefined}
              onClick={onCheckAll}
            >
              {isCheckingAll ? <Spinner /> : null}
              {isCheckingAll ? "Checking…" : "Check all"}
            </Button>
          </div>
        ) : null}
      </div>
    </header>
  );
}
