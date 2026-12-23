import {
  Button,
  Checkbox,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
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
import { ChevronRightIcon, Share2Icon } from "lucide-react";
import { useState, type ReactElement } from "react";
import { postFleetSync } from "../lib/api";
import { compareAlpha, displayNameFor, hostLabelFor } from "../lib/format";
import type { IFleetSyncResponse, IMachineView, SyncMode, VoidCallback } from "../types";

export interface IFleetSyncDialogProps {
  isOpen: boolean;
  providerId: string | null;
  preferredSource: string | null;
  machines: IMachineView[];
  onClose: VoidCallback;
  onUnauthorized: VoidCallback;
}

export function FleetSyncDialog({
  isOpen,
  providerId,
  preferredSource,
  machines,
  onClose,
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
    machine.providers.some(
      (card) => card.descriptor.id === pid && card.check.report?.status === "authenticated" && !card.fleet_managed,
    ),
  );
  const syncMode: SyncMode =
    onlineWithProvider.flatMap((machine) => machine.providers).find((card) => card.descriptor.id === pid)?.sync_mode ??
    "portable";
  const isLease = syncMode === "lease";

  const defaultSource =
    preferredSource && sources.some((machine) => machine.name === preferredSource)
      ? preferredSource
      : (sources[0]?.name ?? "");
  const [sourceName, setSourceName] = useState(defaultSource);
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
  const [errorMessage, setErrorMessage] = useState("");
  const [isRenewalOpen, setIsRenewalOpen] = useState(false);

  const targetCandidates = onlineWithProvider.filter((machine) => machine.name !== sourceName);
  const hostByName = new Map(sortedMachines.map((machine) => [machine.name, hostLabelFor(machine)]));

  function toggleTarget(name: string, isChecked: boolean): void {
    setSelectedTargets((current) =>
      isChecked ? (current.includes(name) ? current : [...current, name]) : current.filter((item) => item !== name),
    );
  }

  async function handleRun(): Promise<void> {
    if (!providerId || !sourceName || selectedTargets.length === 0) {
      return;
    }
    setIsSyncing(true);
    setErrorMessage("");
    try {
      const response = await postFleetSync(
        { provider: providerId, source: sourceName, targets: selectedTargets },
        onUnauthorized,
      );
      setResult(response);
    } catch (error) {
      if (error instanceof Error) {
        setErrorMessage(error.message);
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
            <div className="flex flex-col gap-2">
              {Object.entries(result.results).map(([name, entry]) => (
                <div key={name} className="flex items-center justify-between gap-2 text-xs">
                  <span className="font-medium text-foreground">{hostByName.get(name) ?? name}</span>
                  <span className={entry.status === "failed" ? "text-destructive" : "text-muted-foreground"}>
                    {entry.status === "failed"
                      ? `failed: ${entry.error ?? "unknown error"}`
                      : result.mode === "lease"
                        ? "leased"
                        : "synced"}
                  </span>
                </div>
              ))}
            </div>
          ) : (
            <div className="flex flex-col gap-3">
              <div className="flex items-center gap-2 text-xs">
                <span className="font-semibold text-foreground">Source:</span>
                {sources.length > 1 ? (
                  <div className="flex-1">
                    <Select
                      value={sourceName}
                      items={Object.fromEntries(sources.map((machine) => [machine.name, hostLabelFor(machine)]))}
                      onValueChange={(value) => {
                        if (typeof value === "string") {
                          setSourceName(value);
                          setSelectedTargets((current) => current.filter((item) => item !== value));
                        }
                      }}
                    >
                      <SelectTrigger size="sm" aria-label="Source machine">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {sources.map((machine) => (
                          <SelectItem key={machine.name} value={machine.name}>
                            {hostLabelFor(machine)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                ) : (
                  <strong className="font-semibold text-foreground">
                    {sources[0] ? hostLabelFor(sources[0]) : "None"}
                  </strong>
                )}
              </div>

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

              <Button
                type="button"
                fullWidth
                disabled={!sourceName || selectedTargets.length === 0}
                loading={isSyncing}
                onClick={() => void handleRun()}
              >
                <Share2Icon data-icon="inline-start" size={14} />
                {isSyncing
                  ? isLease
                    ? "Leasing…"
                    : "Syncing…"
                  : selectedTargets.length === 0
                    ? "Select target machines"
                    : `${isLease ? "Lease" : "Sync"} to ${selectedTargets.length} ${
                        selectedTargets.length === 1 ? "machine" : "machines"
                      }`}
              </Button>
            </div>
          )}

          {errorMessage ? (
            <ErrorAlert title={isLease ? "Could not lease to the fleet" : "Could not sync to the fleet"}>
              {errorMessage}
            </ErrorAlert>
          ) : null}
        </DialogContent>
      </Dialog>
    </div>
  );
}
