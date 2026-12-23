import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  ErrorAlert,
  LoadState,
  ScrollArea,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@alexgorbatchev/shadcn";
import { ArrowUpCircleIcon, RotateCwIcon } from "lucide-react";
import { useCallback, useEffect, useState, type ReactElement } from "react";
import { UPGRADE_STATUS_LABELS } from "../constants";
import { fetchUpgrades, postUpgradeApply, postUpgradePolicy } from "../lib/api";
import { errorMessageFor } from "../lib/format";
import type { IUpgradePlan, VoidCallback } from "../types";

export interface IUpgradesDialogProps {
  isOpen: boolean;
  onClose: VoidCallback;
  onUnauthorized: VoidCallback;
}

function statusLabelFor(status: string): string {
  return UPGRADE_STATUS_LABELS[status] ?? status;
}

export function UpgradesDialog({ isOpen, onClose, onUnauthorized }: IUpgradesDialogProps): ReactElement {
  const [plan, setPlan] = useState<IUpgradePlan>();
  const [loadError, setLoadError] = useState<unknown>(null);
  const [isFetching, setIsFetching] = useState(true);
  const [isPending, setIsPending] = useState(false);
  const [errorMessage, setErrorMessage] = useState("");

  const loadPlan = useCallback(
    (): Promise<void> =>
      fetchUpgrades(onUnauthorized)
        .then((next) => {
          setPlan(next);
          setLoadError(null);
        })
        .catch((error: unknown) => setLoadError(error))
        .finally(() => setIsFetching(false)),
    [onUnauthorized],
  );

  function handleRetryLoad(): void {
    setIsFetching(true);
    void loadPlan();
  }

  useEffect(() => {
    if (!isOpen) {
      return;
    }
    void loadPlan();
    const timer = window.setInterval(() => void loadPlan(), 5000);
    return () => window.clearInterval(timer);
  }, [isOpen, loadPlan]);

  async function handleApply(machine?: string): Promise<void> {
    setIsPending(true);
    setErrorMessage("");
    try {
      const next = await postUpgradeApply(machine, onUnauthorized);
      setPlan(next);
    } catch (error) {
      if (error instanceof Error) {
        setErrorMessage(error.message);
      }
    } finally {
      setIsPending(false);
    }
  }

  async function handlePolicyChange(machine: string, policy: string): Promise<void> {
    setIsPending(true);
    setErrorMessage("");
    try {
      const next = await postUpgradePolicy(machine, policy, onUnauthorized);
      setPlan(next);
    } catch (error) {
      if (error instanceof Error) {
        setErrorMessage(error.message);
      }
    } finally {
      setIsPending(false);
    }
  }

  const hubStatus = plan?.hub.status ?? "unknown";
  const isRetryHub = hubStatus === "rolled_back" || hubStatus === "failed";
  const hasEligibleMachines = Boolean(
    plan && (plan.hub.target || plan.machines.some((machine) => machine.target && machine.policy === "auto")),
  );
  const isHubUpgradeDisabled =
    !plan || !plan.ready || hubStatus === "installing" || hubStatus === "queued" || isPending || !hasEligibleMachines;

  return (
    <div data-testid="UpgradesDialog">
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
            <DialogTitle>Fleet upgrades</DialogTitle>
            <DialogDescription>
              {plan
                ? `${plan.ready && plan.latest ? `Latest release ${plan.latest}. ` : "Deployment manager unavailable. "}Automatic machines follow the hub after it restarts. Offline machines catch up when they reconnect. Active sign-ins finish first.`
                : loadError
                  ? "Upgrade status is unavailable."
                  : "Loading upgrade plan…"}
            </DialogDescription>
          </DialogHeader>

          <LoadState
            state={{ data: plan, error: loadError, isFetching, refetch: handleRetryLoad }}
            label="upgrades"
            describeError={errorMessageFor}
          >
            {(plan) => (
              <ScrollArea>
                <div className="flex max-h-[54vh] flex-col gap-3 pr-4">
                  <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-muted/50 p-3">
                    <div className="min-w-0">
                      <div className="text-xs font-semibold text-foreground">Hub</div>
                      <div className="text-xs text-muted-foreground">
                        {plan.hub.installed || "Unknown"}
                        {plan.hub.target && plan.hub.target !== plan.hub.installed
                          ? ` → ${plan.hub.target}`
                          : ""} ·{" "}
                        {statusLabelFor(hubStatus)}
                      </div>
                    </div>
                    <Button
                      type="button"
                      size="sm"
                      disabled={isHubUpgradeDisabled}
                      onClick={() => void handleApply(undefined)}
                    >
                      {isRetryHub ? <RotateCwIcon size={14} /> : <ArrowUpCircleIcon size={14} />}
                      {isRetryHub ? "Retry upgrade" : "Upgrade fleet"}
                    </Button>
                  </div>

                  <div className="flex flex-col divide-y divide-border">
                    {plan.machines.map((machine) => {
                      const isPinned = machine.policy !== "auto" && machine.policy !== "manual";
                      const pinVersion = isPinned ? machine.policy : machine.installed;
                      const showManualUpgrade =
                        machine.policy === "manual" && Boolean(plan.latest) && machine.installed !== plan.latest;
                      const canApplyMachine =
                        plan.ready && !isPending && machine.status !== "installing" && machine.status !== "queued";

                      return (
                        <div
                          key={machine.name}
                          className="flex flex-wrap items-center justify-between gap-2 py-2.5 first:pt-0 last:pb-0"
                        >
                          <div className="min-w-0">
                            <div className="text-xs font-semibold text-foreground">{machine.name}</div>
                            <div className="text-xs text-muted-foreground">
                              {machine.installed || "Unknown"}
                              {machine.target && machine.target !== machine.installed
                                ? ` → ${machine.target}`
                                : ""} ·{" "}
                              {statusLabelFor(machine.status)}
                            </div>
                          </div>

                          <div className="flex items-center gap-2">
                            {showManualUpgrade ? (
                              <Button
                                type="button"
                                variant="outline"
                                size="sm"
                                disabled={!canApplyMachine}
                                onClick={() => void handleApply(machine.name)}
                              >
                                <ArrowUpCircleIcon size={14} />
                                Upgrade
                              </Button>
                            ) : null}
                            <div className="w-36">
                              <Select
                                value={machine.policy}
                                items={{
                                  auto: "Automatic",
                                  manual: "Manual",
                                  ...(pinVersion ? { [pinVersion]: `Pin ${pinVersion}` } : {}),
                                }}
                                disabled={isPending}
                                onValueChange={(value) => {
                                  if (typeof value === "string") {
                                    void handlePolicyChange(machine.name, value);
                                  }
                                }}
                              >
                                <SelectTrigger size="sm" aria-label={`Upgrade policy for ${machine.name}`}>
                                  <SelectValue />
                                </SelectTrigger>
                                <SelectContent>
                                  <SelectItem value="auto">Automatic</SelectItem>
                                  <SelectItem value="manual">Manual</SelectItem>
                                  {pinVersion ? <SelectItem value={pinVersion}>Pin {pinVersion}</SelectItem> : null}
                                </SelectContent>
                              </Select>
                            </div>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>
              </ScrollArea>
            )}
          </LoadState>

          {errorMessage ? <ErrorAlert title="Could not change upgrades">{errorMessage}</ErrorAlert> : null}
        </DialogContent>
      </Dialog>
    </div>
  );
}
