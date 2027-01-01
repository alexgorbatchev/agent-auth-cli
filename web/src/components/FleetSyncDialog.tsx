import {
  Button,
  Checkbox,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  CopyButton,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  ErrorAlert,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@alexgorbatchev/shadcn";
import { ChevronRightIcon, RefreshCwIcon, Share2Icon } from "lucide-react";
import { useState, type ReactElement } from "react";
import { DashboardApiError, postFleetSync } from "../lib/api";
import { accountSummaryFor, compareAlpha, displayNameFor, hostLabelFor, isFleetSyncSource } from "../lib/format";
import type { IFleetSyncResponse, IMachineView, SyncMode, VoidCallback } from "../types";

export interface IFleetSyncDialogProps {
  isOpen: boolean;
  providerId: string | null;
  preferredSource: string | null;
  machines: IMachineView[];
  onClose: VoidCallback;
  onCheckAll: VoidCallback;
  onUnauthorized: VoidCallback;
}

export function FleetSyncDialog({
  isOpen,
  providerId,
  preferredSource,
  machines,
  onClose,
  onCheckAll,
  onUnauthorized,
}: IFleetSyncDialogProps): ReactElement {
  const pid = providerId ?? "";
  const sortedMachines = [...machines].sort((left, right) => compareAlpha(hostLabelFor(left), hostLabelFor(right)));
  const onlineWithProvider = sortedMachines.filter(
    (machine) =>
      machine.state === "online" &&
      machine.providers.some((card) => card.descriptor.id === pid && card.descriptor.available),
  );
  const sources = onlineWithProvider.filter((machine) =>
    machine.providers.some((card) => card.descriptor.id === pid && isFleetSyncSource(card)),
  );
  const syncMode: SyncMode =
    sortedMachines.flatMap((machine) => machine.providers).find((card) => card.descriptor.id === pid)?.sync_mode ??
    "portable";
  const isLease = syncMode === "lease";

  const defaultSource =
    preferredSource && sources.some((machine) => machine.name === preferredSource)
      ? preferredSource
      : (sources[0]?.name ?? "");
  const [sourceName, setSourceName] = useState(defaultSource);
  const sourceCard = sources
    .find((machine) => machine.name === sourceName)
    ?.providers.find((card) => card.descriptor.id === pid);
  const sourceAccount = pid === "gh" && sourceCard ? accountSummaryFor(sourceCard) : "";
  const [selectedTargets, setSelectedTargets] = useState<string[]>(() =>
    onlineWithProvider
      .filter(
        (machine) =>
          machine.name !== defaultSource &&
          !machine.providers.some(
            (card) => card.descriptor.id === pid && card.check.report?.status === "authenticated",
          ),
      )
      .map((machine) => machine.name),
  );
  const [isSyncing, setIsSyncing] = useState(false);
  const [result, setResult] = useState<IFleetSyncResponse | null>(null);
  const hasRecoveryCommand = Object.values(result?.results ?? {}).some((entry) => entry.recovery_command);
  const [error, setError] = useState<Error | null>(null);
  const isSourceStale = error instanceof DashboardApiError && error.code === "source_account_changed";
  const [isRenewalOpen, setIsRenewalOpen] = useState(false);

  const targetCandidates = onlineWithProvider.filter((machine) => machine.name !== sourceName);
  const eligibleTargets = targetCandidates
    .map((machine) => machine.name)
    .filter((name) => selectedTargets.includes(name));
  const hostByName = new Map(sortedMachines.map((machine) => [machine.name, hostLabelFor(machine)]));
  const unavailableSource =
    sourceName && !sourceCard ? `${hostByName.get(sourceName) ?? sourceName} (unavailable)` : "";
  const sourceEntries = sources.map((machine) => [machine.name, hostLabelFor(machine)]);
  if (unavailableSource) {
    sourceEntries.push([sourceName, unavailableSource]);
  }
  const sourceLabels = Object.fromEntries(sourceEntries);

  function toggleTarget(name: string, isChecked: boolean): void {
    setSelectedTargets((current) =>
      isChecked ? (current.includes(name) ? current : [...current, name]) : current.filter((item) => item !== name),
    );
  }

  async function handleRun(): Promise<void> {
    if (!providerId || !sourceCard || eligibleTargets.length === 0) {
      return;
    }
    const account = sourceCard.check.report?.account;
    const sourceIdentity =
      providerId === "gh" && account?.login && account.host ? { login: account.login, host: account.host } : undefined;
    setIsSyncing(true);
    setError(null);
    try {
      const response = await postFleetSync(
        { provider: providerId, source: sourceName, source_account: sourceIdentity, targets: eligibleTargets },
        onUnauthorized,
      );
      setResult(response);
    } catch (error) {
      if (error instanceof Error) {
        setError(error);
      }
    } finally {
      setIsSyncing(false);
    }
  }

  const providerName = displayNameFor(pid);

  return (
    <div data-testid="FleetSyncDialog">
      <Dialog
        open={isOpen}
        onOpenChange={(nextOpen) => {
          if (!nextOpen) {
            onClose();
          }
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{isLease ? `Lease ${providerName} to fleet` : `Sync ${providerName} to fleet`}</DialogTitle>
            <DialogDescription>
              {isLease
                ? "Deliver short-lived access from the owner machine to selected hosts."
                : "Copy credentials from a signed-in source machine to selected hosts."}
            </DialogDescription>
          </DialogHeader>

          {result ? (
            <div className="grid grid-cols-[fit-content(50%)_minmax(0,1fr)] gap-x-4 gap-y-2 text-xs">
              {Object.entries(result.results).map(([name, entry]) => (
                <div key={name} className="contents">
                  <span className="font-medium wrap-anywhere text-foreground">{hostByName.get(name) ?? name}</span>
                  <div
                    className={
                      entry.status === "failed" && !entry.confirmation_pending
                        ? "wrap-anywhere text-destructive"
                        : "wrap-anywhere text-muted-foreground"
                    }
                  >
                    {entry.status === "failed"
                      ? (entry.error ?? "Delivery failed.")
                      : result.mode === "lease"
                        ? "Leased"
                        : "Synced"}
                    {entry.recovery_command ? (
                      <div className="mt-2 space-y-2 text-muted-foreground">
                        <p>Copy the command, then run it on {hostByName.get(name) ?? name} to replace the lease.</p>
                        <code className="block rounded bg-muted px-2 py-1.5 text-foreground select-all">
                          {entry.recovery_command}
                        </code>
                        <CopyButton value={entry.recovery_command} label="Copy command" size="sm" />
                      </div>
                    ) : null}
                  </div>
                </div>
              ))}
              {hasRecoveryCommand ? (
                <div className="col-span-2 mt-2">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={() => {
                      setSelectedTargets([]);
                      setResult(null);
                    }}
                  >
                    Choose different targets
                  </Button>
                </div>
              ) : null}
            </div>
          ) : (
            <div className="flex flex-col gap-3">
              <div className="flex items-center gap-2 text-xs">
                <span className="font-semibold text-foreground">Source:</span>
                {sources.length > 1 || (!sourceCard && sources.length > 0) ? (
                  <div className="flex-1">
                    <Select
                      value={sourceName || null}
                      items={sourceLabels}
                      onValueChange={(value) => {
                        if (typeof value === "string") {
                          setSourceName(value);
                          setError(null);
                          setSelectedTargets((current) => current.filter((item) => item !== value));
                        }
                      }}
                    >
                      <SelectTrigger size="sm" aria-label="Source machine">
                        <SelectValue placeholder="Choose a source machine" />
                      </SelectTrigger>
                      <SelectContent>
                        {unavailableSource ? (
                          <SelectItem value={sourceName} disabled>
                            {unavailableSource}
                          </SelectItem>
                        ) : null}
                        {sources.map((machine) => (
                          <SelectItem key={machine.name} value={machine.name}>
                            {hostLabelFor(machine)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                ) : (
                  <strong className="font-semibold text-foreground">{sourceLabels[sourceName] ?? "None"}</strong>
                )}
              </div>
              {sourceAccount ? (
                <p className="m-0 text-xs break-words text-muted-foreground">Account: {sourceAccount}</p>
              ) : null}
              {!sourceCard ? (
                <p className="m-0 text-xs text-muted-foreground">
                  {sources.length > 0 ? "Choose an available source machine." : "No source machines are available."}
                </p>
              ) : null}

              <div className="targets flex flex-col gap-2 rounded-md border border-border bg-muted/50 p-3">
                {targetCandidates.map((machine) => {
                  const isAlreadySignedIn = machine.providers.some(
                    (card) => card.descriptor.id === pid && card.check.report?.status === "authenticated",
                  );
                  return (
                    <label
                      key={machine.name}
                      className="flex cursor-pointer items-center gap-2 text-xs text-foreground"
                    >
                      <Checkbox
                        checked={selectedTargets.includes(machine.name)}
                        onCheckedChange={(checked) => toggleTarget(machine.name, Boolean(checked))}
                      />
                      <span>
                        {hostLabelFor(machine)}
                        {isAlreadySignedIn ? " (already signed in)" : ""}
                      </span>
                    </label>
                  );
                })}
              </div>

              {isLease ? (
                <Collapsible open={isRenewalOpen} onOpenChange={setIsRenewalOpen}>
                  <CollapsibleTrigger
                    render={
                      <button
                        type="button"
                        className="inline-flex items-center gap-1 text-left text-xs font-medium text-muted-foreground hover:text-foreground"
                      />
                    }
                  >
                    <span className={`inline-flex transition-transform ${isRenewalOpen ? "rotate-90" : ""}`}>
                      <ChevronRightIcon size={14} />
                    </span>
                    <span>How automatic renewal works</span>
                  </CollapsibleTrigger>
                  <CollapsibleContent>
                    <p className="mt-1 mb-0 text-xs text-muted-foreground">
                      The owner machine refreshes credentials and pushes renewed access to leased hosts while connected.
                    </p>
                  </CollapsibleContent>
                </Collapsible>
              ) : null}

              {error ? (
                <ErrorAlert title={isLease ? "Could not lease to the fleet" : "Could not sync to the fleet"}>
                  {isSourceStale
                    ? "The GitHub source account changed or could not be verified. Check status, then reopen this dialog to confirm the account."
                    : error.message}
                </ErrorAlert>
              ) : null}
              {isSourceStale ? (
                <Button
                  type="button"
                  fullWidth
                  onClick={() => {
                    onClose();
                    onCheckAll();
                  }}
                >
                  <RefreshCwIcon size={14} />
                  Close and check all machines
                </Button>
              ) : (
                <Button
                  type="button"
                  fullWidth
                  disabled={!sourceCard || eligibleTargets.length === 0}
                  loading={isSyncing}
                  onClick={() => void handleRun()}
                >
                  <Share2Icon size={14} />
                  {isSyncing
                    ? isLease
                      ? "Leasing…"
                      : "Syncing…"
                    : eligibleTargets.length === 0
                      ? "Select target machines"
                      : `${isLease ? "Lease" : "Sync"} to ${eligibleTargets.length} ${
                          eligibleTargets.length === 1 ? "machine" : "machines"
                        }`}
                </Button>
              )}
            </div>
          )}
        </DialogContent>
      </Dialog>
    </div>
  );
}
