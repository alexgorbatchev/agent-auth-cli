import {
  Badge,
  Button,
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
  Spinner,
} from "@alexgorbatchev/shadcn";
import { LockIcon, LockOpenIcon, RefreshCwIcon, SlidersHorizontalIcon } from "lucide-react";
import type { ReactElement } from "react";
import type { ISshInventory, ISshKeyEntry, VoidCallback } from "../types";

export type SshKeyRowActionCallback = (key: ISshKeyEntry) => void;

export interface ISshSummaryProps {
  isHub: boolean;
  inventory: ISshInventory | null;
  isLoading: boolean;
  errorMessage: string;
  onRefresh: VoidCallback;
  onManage: VoidCallback;
  onUnlockKey: SshKeyRowActionCallback;
  onUnloadKey: SshKeyRowActionCallback;
}

export function SshSummary({
  isHub,
  inventory,
  isLoading,
  errorMessage,
  onRefresh,
  onManage,
  onUnlockKey,
  onUnloadKey,
}: ISshSummaryProps): ReactElement {
  const keys = inventory?.keys ?? [];
  const loadedCount = keys.filter((entry) => entry.loaded).length;
  const statusSummary = errorMessage
    ? errorMessage
    : !inventory
      ? "Loading…"
      : !inventory.available
        ? "Agent unavailable"
        : `${loadedCount}/${keys.length} loaded`;

  return (
    <section id="ssh-summary" data-testid="SshSummary" aria-label="SSH identities" className="mt-3">
      <Card size="sm">
        <CardHeader>
          <CardTitle>SSH keys</CardTitle>
          <CardDescription>
            {statusSummary}
            {inventory?.socket ? ` · ${inventory.socket}` : ""}
          </CardDescription>
          <CardAction>
            <div className="flex flex-wrap items-center justify-end gap-2">
              <Button type="button" variant="outline" size="sm" disabled={isLoading} onClick={onRefresh}>
                {isLoading ? <Spinner /> : <RefreshCwIcon size={14} />}
                Refresh
              </Button>
              {isHub ? (
                <Button type="button" variant="outline" size="sm" onClick={onManage}>
                  <SlidersHorizontalIcon size={14} />
                  Manage
                </Button>
              ) : null}
            </div>
          </CardAction>
        </CardHeader>
        {keys.length > 0 ? (
          <CardContent>
            <div className="flex flex-col divide-y divide-border">
              {keys.map((entry) => (
                <div
                  key={entry.fingerprint}
                  className="flex flex-wrap items-center justify-between gap-2 py-2 first:pt-0 last:pb-0"
                >
                  <div className="min-w-0">
                    <div className="text-xs font-semibold text-foreground">
                      {entry.name || entry.file || entry.algorithm}
                    </div>
                    <div className="text-[11px] text-muted-foreground">
                      {entry.file ? `~/.ssh/${entry.file}` : "Agent only"}
                    </div>
                  </div>
                  <div className="flex items-center gap-2">
                    <Badge variant={entry.loaded ? "success" : entry.requested ? "warning" : "outline"}>
                      {entry.loaded ? "Loaded" : entry.requested ? "Unlock requested" : "Not loaded"}
                    </Badge>
                    {entry.loaded ? (
                      <Button type="button" variant="outline" size="sm" onClick={() => onUnloadKey(entry)}>
                        <LockIcon size={14} />
                        Unload
                      </Button>
                    ) : (
                      <Button
                        type="button"
                        variant="default"
                        size="sm"
                        disabled={!inventory?.available}
                        onClick={() => onUnlockKey(entry)}
                      >
                        <LockOpenIcon size={14} />
                        Unlock
                      </Button>
                    )}
                  </div>
                </div>
              ))}
            </div>
          </CardContent>
        ) : null}
      </Card>
    </section>
  );
}
