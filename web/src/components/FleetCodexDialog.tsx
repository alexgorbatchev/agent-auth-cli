import {
  Button,
  ButtonLink,
  Checkbox,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  ErrorAlert,
  IconText,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Spinner,
} from "@alexgorbatchev/shadcn";
import { ExternalLinkIcon, LogInIcon } from "lucide-react";
import { useEffect, useState, type ReactElement } from "react";
import { METHOD_LABELS } from "../constants";
import { fetchFleetCodexJob, postFleetCodexCancel, postFleetCodexStart } from "../lib/api";
import { compareAlpha, hostLabelFor, isSessionActive, sanitizeWebUrl } from "../lib/format";
import type { AuthMethod, IFleetCodexJob, IMachineView, VoidCallback } from "../types";

export type SingleMachineCodexLoginCallback = (machine: string, method: AuthMethod) => void;

export interface IFleetCodexDialogProps {
  isOpen: boolean;
  machines: IMachineView[];
  fallbackMachine: string | null;
  supportedMethods: AuthMethod[];
  defaultMethod: AuthMethod;
  onClose: VoidCallback;
  onSingleMachineLogin: SingleMachineCodexLoginCallback;
  onUnauthorized: VoidCallback;
}

export function FleetCodexDialog({
  isOpen,
  machines,
  fallbackMachine,
  supportedMethods,
  defaultMethod,
  onClose,
  onSingleMachineLogin,
  onUnauthorized,
}: IFleetCodexDialogProps): ReactElement {
  const eligibleMachines = machines
    .filter((machine) => {
      if (machine.state !== "online") {
        return false;
      }
      const codex = machine.providers.find((card) => card.descriptor.id === "codex");
      if (!codex || !codex.descriptor.available || !codex.fleet_capable) {
        return false;
      }
      return (
        codex.check.report?.status === "unauthenticated" &&
        codex.check.state === "idle" &&
        codex.logout.state === "idle" &&
        !isSessionActive(codex.session?.status)
      );
    })
    .sort((left, right) => compareAlpha(hostLabelFor(left), hostLabelFor(right)));

  const signedInCount = machines.filter(
    (machine) =>
      machine.state === "online" &&
      machine.providers.some((card) => card.descriptor.id === "codex" && card.check.report?.status === "authenticated"),
  ).length;
  const offlineCount = machines.filter((machine) => machine.state !== "online").length;

  const [isAcrossFleet, setIsAcrossFleet] = useState(true);
  const [selectedMachines, setSelectedMachines] = useState<string[]>(() =>
    eligibleMachines.map((machine) => machine.name),
  );
  const [singleMethod, setSingleMethod] = useState<AuthMethod>(defaultMethod);
  const [job, setJob] = useState<IFleetCodexJob | null>(null);
  const [isStarting, setIsStarting] = useState(false);
  const [errorMessage, setErrorMessage] = useState("");

  useEffect(() => {
    if (!isOpen || !job) {
      return;
    }
    const isPolling = job.status === "starting" || job.status === "awaiting_input" || job.status === "verifying";
    if (!isPolling) {
      return;
    }
    const timer = window.setInterval(() => {
      void fetchFleetCodexJob(job.id, onUnauthorized)
        .then((next) => {
          setJob(next);
          setErrorMessage("");
        })
        .catch((error: unknown) => {
          if (error instanceof Error) {
            setErrorMessage(error.message);
          }
        });
    }, 1000);
    return () => window.clearInterval(timer);
  }, [isOpen, job, onUnauthorized]);

  function handleDialogOpenChange(nextOpen: boolean): void {
    if (!nextOpen) {
      if (job && job.status === "awaiting_input") {
        void postFleetCodexCancel(job.id, onUnauthorized).catch(() => undefined);
      }
      onClose();
    }
  }

  function toggleMachine(name: string, isChecked: boolean): void {
    setSelectedMachines((current) =>
      isChecked ? (current.includes(name) ? current : [...current, name]) : current.filter((item) => item !== name),
    );
  }

  async function handleStart(): Promise<void> {
    if (!isAcrossFleet) {
      const target = fallbackMachine ?? eligibleMachines[0]?.name;
      if (target) {
        onClose();
        onSingleMachineLogin(target, singleMethod);
      }
      return;
    }
    setIsStarting(true);
    setErrorMessage("");
    try {
      const started = await postFleetCodexStart(selectedMachines, onUnauthorized);
      setJob(started);
    } catch (error) {
      if (error instanceof Error) {
        setErrorMessage(error.message);
      }
    } finally {
      setIsStarting(false);
    }
  }

  const safeUrl = sanitizeWebUrl(job?.auth_url);
  const summaryParts: string[] = [];
  if (signedInCount > 0) {
    summaryParts.push(`${signedInCount} already signed in`);
  }
  if (offlineCount > 0) {
    summaryParts.push(`${offlineCount} offline`);
  }

  const hostByName = new Map(machines.map((machine) => [machine.name, hostLabelFor(machine)]));

  return (
    <div data-testid="FleetCodexDialog">
      <Dialog open={isOpen} onOpenChange={handleDialogOpenChange}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Sign in to Codex</DialogTitle>
            <DialogDescription>
              Approve once. The hub renews access until you sign out or sign in locally.
            </DialogDescription>
          </DialogHeader>

          {!job ? (
            <div className="flex flex-col gap-3">
              <label
                id="fleet-all"
                className="flex cursor-pointer items-center gap-2 text-xs font-medium text-foreground"
              >
                <Checkbox checked={isAcrossFleet} onCheckedChange={(checked) => setIsAcrossFleet(Boolean(checked))} />
                <span>Sign in across fleet</span>
              </label>

              <strong className="text-xs font-semibold text-foreground">
                {isAcrossFleet
                  ? `Will sign in on ${selectedMachines.length} ${selectedMachines.length === 1 ? "machine" : "machines"}`
                  : `Only ${fallbackMachine ? (hostByName.get(fallbackMachine) ?? fallbackMachine) : "selected machine"}`}
              </strong>

              {isAcrossFleet ? (
                <div className="targets flex flex-col gap-2 rounded-md border border-border bg-muted/50 p-3">
                  {eligibleMachines.map((machine) => (
                    <label
                      key={machine.name}
                      className="flex cursor-pointer items-center justify-between gap-2 text-xs text-foreground"
                    >
                      <span className="flex items-center gap-2">
                        <Checkbox
                          checked={selectedMachines.includes(machine.name)}
                          onCheckedChange={(checked) => toggleMachine(machine.name, Boolean(checked))}
                        />
                        <span>{hostLabelFor(machine)}</span>
                      </span>
                      <span className="text-muted-foreground">{machine.name}</span>
                    </label>
                  ))}
                </div>
              ) : (
                <Select
                  value={singleMethod}
                  items={METHOD_LABELS}
                  onValueChange={(value) => {
                    if (value === "device" || value === "oauth" || value === "pairing") {
                      setSingleMethod(value);
                    }
                  }}
                >
                  <SelectTrigger size="sm" aria-label="Sign-in method">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {supportedMethods.map((method) => (
                      <SelectItem key={method} value={method}>
                        {METHOD_LABELS[method] ?? method}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              )}

              {summaryParts.length > 0 ? (
                <p className="m-0 text-xs text-muted-foreground">{summaryParts.join(" · ")}</p>
              ) : null}

              <Button
                id="fleet-start"
                type="button"
                fullWidth
                disabled={isAcrossFleet && selectedMachines.length === 0}
                loading={isStarting}
                onClick={() => void handleStart()}
              >
                <LogInIcon size={14} />
                Continue to sign in
              </Button>
            </div>
          ) : job.status === "complete" ? (
            <div className="flex flex-col gap-2">
              {Object.entries(job.machines).map(([name, result]) => (
                <div key={name} className="flex items-center justify-between gap-2 text-xs">
                  <span className="font-medium text-foreground">{hostByName.get(name) ?? name}</span>
                  <span className="text-muted-foreground">{result.replaceAll("_", " ")}</span>
                </div>
              ))}
            </div>
          ) : job.status === "failed" || job.status === "cancelled" ? (
            <ErrorAlert title="Sign-in did not complete" onRetry={() => setJob(null)} />
          ) : (
            <div className="flex flex-col gap-3">
              {job.user_code ? (
                <div className="code rounded-md border border-border bg-muted px-3 py-2 text-center text-lg font-semibold tracking-wider select-all">
                  {job.user_code}
                </div>
              ) : null}
              {safeUrl ? (
                <ButtonLink href={safeUrl} target="_blank" rel="noopener noreferrer" fullWidth>
                  Open approval page
                  <ExternalLinkIcon data-icon="inline-end" />
                </ButtonLink>
              ) : null}
              <div className="text-xs text-muted-foreground">
                <IconText gap="md" inline={false} line="text" startEnhancer={<Spinner />}>
                  {job.status === "verifying" ? "Verifying each machine…" : "Waiting for approval…"}
                </IconText>
              </div>
            </div>
          )}

          {errorMessage ? (
            <ErrorAlert title={job ? "Could not check the sign-in" : "Could not start the sign-in"}>
              {errorMessage}
            </ErrorAlert>
          ) : null}
        </DialogContent>
      </Dialog>
    </div>
  );
}
