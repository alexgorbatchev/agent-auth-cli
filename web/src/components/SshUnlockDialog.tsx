import {
  Alert,
  AlertDescription,
  Button,
  Checkbox,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  Field,
  FieldLabel,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Spinner,
} from "@alexgorbatchev/shadcn";
import { LockOpenIcon, RotateCwIcon } from "lucide-react";
import { useRef, useState, type FormEvent, type ReactElement } from "react";
import { SSH_LIFETIME_OPTIONS } from "../constants";
import { postSshAdd, postSshChallenge } from "../lib/api";
import { readSshPin, sealSshPassphrase, writeSshPin } from "../lib/sshCrypto";
import type { ISshMachineKeyRow, VoidCallback } from "../types";

export interface ISshUnlockDialogProps {
  isOpen: boolean;
  isHub: boolean;
  title: string;
  fingerprint: string;
  rows: ISshMachineKeyRow[];
  onClose: VoidCallback;
  onUnlocked: VoidCallback;
  onUnauthorized: VoidCallback;
}

export function SshUnlockDialog({
  isOpen,
  isHub,
  title,
  fingerprint,
  rows,
  onClose,
  onUnlocked,
  onUnauthorized,
}: ISshUnlockDialogProps): ReactElement {
  const [selectedMachines, setSelectedMachines] = useState<string[]>(() => {
    const eligible = rows.filter((row) => row.available && !row.loaded);
    return eligible.length === 1 ? eligible.map((row) => row.machine) : [];
  });
  const [pins, setPins] = useState<Record<string, string>>(() => {
    const initialPins: Record<string, string> = {};
    for (const row of rows) {
      initialPins[row.machine] = readSshPin(isHub, row.machine);
    }
    return initialPins;
  });
  const [statuses, setStatuses] = useState<Record<string, string>>({});
  const [failedMachines, setFailedMachines] = useState<string[]>([]);
  const [completedMachines, setCompletedMachines] = useState<string[]>([]);
  const [passphrase, setPassphrase] = useState("");
  const [lifetimeSeconds, setLifetimeSeconds] = useState("0");
  const [isUnlocking, setIsUnlocking] = useState(false);
  const [errorMessage, setErrorMessage] = useState(() =>
    crypto.subtle ? "" : "Use HTTPS or loopback for SSH unlock.",
  );
  const passwordInputRef = useRef<HTMLInputElement | null>(null);

  function toggleMachine(machine: string, isChecked: boolean): void {
    setSelectedMachines((current) =>
      isChecked
        ? current.includes(machine)
          ? current
          : [...current, machine]
        : current.filter((item) => item !== machine),
    );
  }

  function handleRetryOnly(machine: string): void {
    setSelectedMachines([machine]);
    setFailedMachines((current) => current.filter((item) => item !== machine));
    setStatuses((current) => ({ ...current, [machine]: "" }));
    passwordInputRef.current?.focus();
  }

  async function handleUnlock(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (!crypto.subtle || selectedMachines.length === 0) {
      return;
    }
    setIsUnlocking(true);
    setErrorMessage("");
    const seconds = Number(lifetimeSeconds);
    let anyFailed = false;
    const newlyCompleted: string[] = [];

    await Promise.all(
      selectedMachines.map(async (machine) => {
        const pin = (pins[machine] ?? "").trim();
        if (!pin) {
          anyFailed = true;
          setStatuses((current) => ({ ...current, [machine]: "failed: missing pin" }));
          setFailedMachines((current) => (current.includes(machine) ? current : [...current, machine]));
          return;
        }
        try {
          const targetMachine = isHub ? machine : null;
          const challenge = await postSshChallenge(targetMachine, { fingerprint, machine, seconds }, onUnauthorized);
          const sealed = await sealSshPassphrase({
            challenge,
            pin,
            machine,
            fingerprint,
            seconds,
            passphrase,
          });
          writeSshPin(isHub, machine, pin);
          await postSshAdd(targetMachine, { fingerprint, machine, seconds, sealed }, onUnauthorized);
          newlyCompleted.push(machine);
          setStatuses((current) => ({ ...current, [machine]: "Unlocked" }));
          setCompletedMachines((current) => (current.includes(machine) ? current : [...current, machine]));
          setFailedMachines((current) => current.filter((item) => item !== machine));
          setSelectedMachines((current) => current.filter((item) => item !== machine));
        } catch (error) {
          anyFailed = true;
          const message = error instanceof Error ? error.message : "unlock failed";
          setStatuses((current) => ({ ...current, [machine]: `failed: ${message}` }));
          setFailedMachines((current) => (current.includes(machine) ? current : [...current, machine]));
        }
      }),
    );

    setIsUnlocking(false);
    onUnlocked();
    const isAllUnlocked = rows.every(
      (row) =>
        !row.available || row.loaded || completedMachines.includes(row.machine) || newlyCompleted.includes(row.machine),
    );
    if (!anyFailed && isAllUnlocked) {
      onClose();
    } else {
      passwordInputRef.current?.focus();
    }
  }

  const isSubmitDisabled = isUnlocking || !crypto.subtle || selectedMachines.length === 0;

  return (
    <div data-testid="SshUnlockDialog">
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
            <DialogTitle>Unlock {title}</DialogTitle>
            <DialogDescription>
              Passphrase is encrypted in your browser to each selected machine&apos;s verified identity pin.
            </DialogDescription>
          </DialogHeader>

          <form onSubmit={handleUnlock} className="flex flex-col gap-3">
            <code className="block rounded bg-muted px-2.5 py-1.5 text-xs break-all">{fingerprint}</code>

            <div className="targets flex flex-col gap-2.5 rounded-md border border-border bg-muted/50 p-3">
              {rows.map((row) => {
                const isAlreadyDone = row.loaded || completedMachines.includes(row.machine);
                const isRowDisabled = !row.available || isAlreadyDone;
                const savedPin = readSshPin(isHub, row.machine);
                const rowStatus = statuses[row.machine] ?? "";
                const hasRowFailed = failedMachines.includes(row.machine);

                return (
                  <div key={row.machine} className="flex flex-col gap-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <label className="flex cursor-pointer items-center gap-2 text-xs text-foreground">
                        <Checkbox
                          checked={selectedMachines.includes(row.machine)}
                          disabled={isRowDisabled}
                          onCheckedChange={(checked) => toggleMachine(row.machine, Boolean(checked))}
                        />
                        <span>{row.hostLabel}</span>
                      </label>
                      <small
                        role="status"
                        className={`text-[11px] ${hasRowFailed ? "text-destructive" : "text-muted-foreground"}`}
                      >
                        {rowStatus || (isAlreadyDone ? "Loaded" : !row.available ? "Unavailable" : "")}
                      </small>
                    </div>

                    {!savedPin && !isRowDisabled ? (
                      <Input
                        aria-label={`Pin for ${row.machine}`}
                        placeholder="From agent-auth ssh identity"
                        value={pins[row.machine] ?? ""}
                        onValueChange={(value) => setPins((current) => ({ ...current, [row.machine]: value }))}
                      />
                    ) : null}

                    {hasRowFailed && rows.length >= 2 ? (
                      <div>
                        <Button type="button" variant="outline" size="sm" onClick={() => handleRetryOnly(row.machine)}>
                          <RotateCwIcon size={14} />
                          Retry only this machine
                        </Button>
                      </div>
                    ) : null}
                  </div>
                );
              })}
            </div>

            <Field>
              <FieldLabel htmlFor="ssh-password">Passphrase</FieldLabel>
              <Input
                ref={passwordInputRef}
                id="ssh-password"
                type="password"
                autoComplete="off"
                placeholder="SSH key passphrase"
                value={passphrase}
                disabled={isUnlocking || !crypto.subtle}
                onValueChange={setPassphrase}
              />
            </Field>

            <Field>
              <FieldLabel htmlFor="ssh-lifetime">Agent lifetime</FieldLabel>
              <Select
                value={lifetimeSeconds}
                items={{
                  "0": "Agent default",
                  "3600": "1 hour",
                  "28800": "8 hours",
                  "86400": "1 day",
                }}
                disabled={isUnlocking}
                onValueChange={(value) => {
                  if (typeof value === "string") {
                    setLifetimeSeconds(value);
                  }
                }}
              >
                <SelectTrigger id="ssh-lifetime">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {SSH_LIFETIME_OPTIONS.map((option) => (
                    <SelectItem key={option.value} value={option.value}>
                      {option.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>

            {errorMessage ? (
              <Alert variant="destructive">
                <AlertDescription>{errorMessage}</AlertDescription>
              </Alert>
            ) : null}

            <Button type="submit" fullWidth disabled={isSubmitDisabled}>
              {isUnlocking ? <Spinner /> : <LockOpenIcon size={14} />}
              {selectedMachines.length === 0
                ? "Select machines"
                : `Unlock ${selectedMachines.length} ${selectedMachines.length === 1 ? "machine" : "machines"}`}
            </Button>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}
