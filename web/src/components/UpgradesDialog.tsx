import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  ErrorAlert,
  LoadState,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@alexgorbatchev/shadcn";
import { ArrowUpCircleIcon, RotateCwIcon } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type ReactElement } from "react";
import { UPGRADE_STATUS_LABELS } from "../constants";
import { fetchUpgrades, postUpgradeApply, postUpgradePolicy } from "../lib/api";
import { errorMessageFor, hostLabelFor } from "../lib/format";
import type { IMachineView, IUpgradePlan, VoidCallback } from "../types";

export interface IUpgradesDialogProps {
  isOpen: boolean;
  machines: IMachineView[];
  onClose: VoidCallback;
  onUnauthorized: VoidCallback;
}

function statusLabelFor(status: string): string {
  return UPGRADE_STATUS_LABELS[status] ?? status;
}

export function UpgradesDialog({ isOpen, machines, onClose, onUnauthorized }: IUpgradesDialogProps): ReactElement {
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
  const machineLabels = new Map(machines.map((machine) => [machine.name, hostLabelFor(machine)]));
  const machineListRef = useRef<HTMLDivElement | null>(null);
  const [isMachineListScrollable, setIsMachineListScrollable] = useState(false);

  useEffect(() => {
    const list = machineListRef.current;
    if (!isOpen || !list) {
      return;
    }
    const updateOverflow = (): void => setIsMachineListScrollable(list.scrollHeight > list.clientHeight);
    updateOverflow();
    const observer = new ResizeObserver(updateOverflow);
    observer.observe(list);
    if (list.firstElementChild) {
      observer.observe(list.firstElementChild);
    }
    return () => observer.disconnect();
  }, [isOpen, plan?.machines.length]);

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
        <DialogContent size="wide">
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
              <div className="flex flex-col gap-3">
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-muted/50 p-3">
                  <div className="min-w-0">
                    <div className="text-xs font-semibold text-foreground">Hub</div>
                    <div className="text-xs text-muted-foreground">
                      {plan.hub.installed || "Unknown"}
                      {plan.hub.target && plan.hub.target !== plan.hub.installed ? ` → ${plan.hub.target}` : ""} ·{" "}
                      {statusLabelFor(hubStatus)}
                    </div>
                  </div>
                  <div className="ml-auto">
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
                </div>

                <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
                  <h3 id="upgrade-machines-title" className="text-xs font-semibold text-foreground">
                    Machines ({plan.machines.length})
                  </h3>
                  {isMachineListScrollable ? (
                    <span className="text-xs text-muted-foreground">Scroll for more machines</span>
                  ) : null}
                </div>
                <div
                  aria-labelledby="upgrade-machines-title"
                  className="mx-px max-h-[42dvh] overflow-y-auto overscroll-contain"
                  ref={machineListRef}
                  role="region"
                  tabIndex={0}
                >
                  <div className="divide-y divide-border">
                    {plan.machines.map((machine) => {
                      const label = machineLabels.get(machine.name) ?? machine.name;
                      const hostname = label !== machine.name ? machine.name : null;
                      const isPinned = machine.policy !== "auto" && machine.policy !== "manual";
                      const pinVersion = isPinned ? machine.policy : machine.installed;
                      const showManualUpgrade =
                        machine.policy === "manual" && Boolean(plan.latest) && machine.installed !== plan.latest;
                      const canApplyMachine =
                        plan.ready && !isPending && machine.status !== "installing" && machine.status !== "queued";

                      return (
                        <div
                          key={machine.name}
                          className="flex flex-wrap items-center justify-between gap-2 px-3 py-2.5 first:pt-0 last:pb-0"
                        >
                          <div className="min-w-0">
                            <div className="text-xs font-semibold text-foreground">{label}</div>
                            <div className="text-xs text-muted-foreground">
                              {hostname ? `${hostname} · ` : ""}
                              {machine.installed || "Unknown"}
                              {machine.target && machine.target !== machine.installed
                                ? ` → ${machine.target}`
                                : ""} ·{" "}
                              {statusLabelFor(machine.status)}
                            </div>
                          </div>

                          <div className="ml-auto flex items-center gap-2">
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
                              <SelectTrigger
                                size="sm"
                                aria-label={`Upgrade policy for ${hostname ? `${label} (${hostname})` : label}`}
                              >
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
                      );
                    })}
                  </div>
                </div>
              </div>
            )}
          </LoadState>

          {errorMessage ? <ErrorAlert title="Could not change upgrades">{errorMessage}</ErrorAlert> : null}
        </DialogContent>
      </Dialog>
    </div>
  );
}
