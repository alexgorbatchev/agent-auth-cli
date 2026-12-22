import {
  Alert,
  AlertDescription,
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Badge,
  Button,
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  Field,
  FieldLabel,
  Input,
  Spinner,
} from "@alexgorbatchev/shadcn";
import { useCallback, useEffect, useState, type FormEvent, type ReactElement } from "react";
import { postSshList, postSshName, postSshRemove } from "../lib/api";
import { compareAlpha, hostLabelFor } from "../lib/format";
import { readSshPin, removeSshPin } from "../lib/sshCrypto";
import type { IMachineView, ISshKeyGroup, ISshMachineKeyRow, VoidCallback } from "../types";
import { SshUnlockDialog } from "./SshUnlockDialog";

export interface ISshPageProps {
  isHub: boolean;
  machines: IMachineView[];
  isLocalSshEnabled: boolean;
  filterMachine: string | null;
  onBack: VoidCallback;
  onClearFilter: VoidCallback;
  onUnauthorized: VoidCallback;
}

interface IAgentSocketInfo {
  machine: string;
  hostLabel: string;
  socket: string;
}

interface IUnloadTarget {
  fingerprint: string;
  machine: string;
  hostLabel: string;
}

interface IRenameTarget {
  fingerprint: string;
  currentName: string;
  rows: ISshMachineKeyRow[];
}

interface IUnlockTarget {
  title: string;
  fingerprint: string;
  rows: ISshMachineKeyRow[];
}

interface ISshHostQueryTarget {
  machine: string;
  hostLabel: string;
  apiMachine: string | null;
}

export function SshPage({
  isHub,
  machines,
  isLocalSshEnabled,
  filterMachine,
  onBack,
  onClearFilter,
  onUnauthorized,
}: ISshPageProps): ReactElement {
  const [groups, setGroups] = useState<ISshKeyGroup[]>([]);
  const [sockets, setSockets] = useState<IAgentSocketInfo[]>([]);
  const [notices, setNotices] = useState<string[]>([]);
  const [isLoading, setIsLoading] = useState(true);
  const [unlockTarget, setUnlockTarget] = useState<IUnlockTarget | null>(null);
  const [renameTarget, setRenameTarget] = useState<IRenameTarget | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [isSavingRename, setIsSavingRename] = useState(false);
  const [unloadTarget, setUnloadTarget] = useState<IUnloadTarget | null>(null);
  const [isUnloading, setIsUnloading] = useState(false);
  const [pinRevision, setPinRevision] = useState(0);

  const loadAll = useCallback(async (): Promise<void> => {
    const nextNotices: string[] = [];
    const nextSockets: IAgentSocketInfo[] = [];
    const byFingerprint = new Map<string, ISshKeyGroup>();

    const targets: ISshHostQueryTarget[] = isHub
      ? machines
          .filter((machine) => !filterMachine || machine.name === filterMachine)
          .filter((machine) => {
            if (!machine.ssh_enabled) {
              return false;
            }
            if (machine.state !== "online") {
              nextNotices.push(`${hostLabelFor(machine)} is offline.`);
              return false;
            }
            return true;
          })
          .map((machine) => ({
            machine: machine.name,
            hostLabel: hostLabelFor(machine),
            apiMachine: machine.name,
          }))
      : isLocalSshEnabled
        ? [{ machine: "local", hostLabel: "This machine", apiMachine: null }]
        : [];

    await Promise.all(
      targets.map(async (target) => {
        try {
          const inventory = await postSshList(target.apiMachine, onUnauthorized);
          nextSockets.push({
            machine: target.machine,
            hostLabel: target.hostLabel,
            socket: inventory.socket,
          });
          if (!inventory.available) {
            nextNotices.push(`${target.hostLabel}: SSH agent unavailable.`);
          }
          for (const key of inventory.keys) {
            const existing = byFingerprint.get(key.fingerprint);
            const row: ISshMachineKeyRow = {
              machine: target.machine,
              hostLabel: target.hostLabel,
              available: inventory.available,
              loaded: key.loaded,
              requested: key.requested,
              file: key.file,
              name: key.name,
            };
            if (existing) {
              existing.rows.push(row);
              if (key.name && existing.displayName === existing.algorithm) {
                existing.displayName = key.name;
              }
            } else {
              byFingerprint.set(key.fingerprint, {
                fingerprint: key.fingerprint,
                algorithm: key.algorithm,
                displayName: key.name || key.file || key.algorithm,
                rows: [row],
                hasEligibleUnlock: false,
              });
            }
          }
        } catch (error) {
          const message = error instanceof Error ? error.message : "Failed to load SSH keys";
          nextNotices.push(`${target.hostLabel}: ${message}`);
        }
      }),
    );

    const sortedGroups = [...byFingerprint.values()]
      .map((group) => {
        const sortedRows = [...group.rows].sort((left, right) => compareAlpha(left.hostLabel, right.hostLabel));
        return {
          ...group,
          rows: sortedRows,
          hasEligibleUnlock: sortedRows.some((row) => row.available && !row.loaded),
        };
      })
      .sort(
        (left, right) =>
          Number(right.hasEligibleUnlock) - Number(left.hasEligibleUnlock) ||
          compareAlpha(left.fingerprint, right.fingerprint),
      );

    setGroups(sortedGroups);
    setSockets(nextSockets.sort((left, right) => compareAlpha(left.hostLabel, right.hostLabel)));
    setNotices(nextNotices);
    setIsLoading(false);
  }, [isHub, machines, isLocalSshEnabled, filterMachine, onUnauthorized]);

  useEffect(() => {
    let isCancelled = false;
    async function run(): Promise<void> {
      await loadAll();
      if (isCancelled) {
        return;
      }
    }
    void run();
    return () => {
      isCancelled = true;
    };
  }, [loadAll]);

  async function handleSaveRename(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (!renameTarget) {
      return;
    }
    setIsSavingRename(true);
    try {
      await Promise.all(
        renameTarget.rows.map((row) =>
          postSshName(isHub ? row.machine : null, renameTarget.fingerprint, renameValue.trim(), onUnauthorized),
        ),
      );
      setRenameTarget(null);
      await loadAll();
    } finally {
      setIsSavingRename(false);
    }
  }

  async function handleConfirmUnload(): Promise<void> {
    if (!unloadTarget) {
      return;
    }
    setIsUnloading(true);
    try {
      await postSshRemove(isHub ? unloadTarget.machine : null, unloadTarget.fingerprint, onUnauthorized);
      setUnloadTarget(null);
      await loadAll();
    } finally {
      setIsUnloading(false);
    }
  }

  return (
    <section
      id="ssh-page"
      data-testid="SshPage"
      aria-label="SSH keys"
      className="mx-auto flex max-w-2xl flex-col gap-4"
    >
      <div className="flex flex-wrap items-center gap-2">
        <Button type="button" variant="outline" size="sm" onClick={onBack}>
          ← Back
        </Button>
        <h2 className="m-0 mr-auto text-lg font-semibold">SSH keys</h2>
        {filterMachine ? (
          <Button type="button" variant="outline" size="sm" onClick={onClearFilter}>
            All machines
          </Button>
        ) : null}
        <Button type="button" variant="outline" size="sm" disabled={isLoading} onClick={() => void loadAll()}>
          {isLoading ? <Spinner /> : null}
          Refresh
        </Button>
      </div>

      <p className="m-0 text-xs text-muted-foreground">
        {filterMachine ? `${filterMachine} · ` : ""}
        {groups.length} {groups.length === 1 ? "key" : "keys"} across {sockets.length}{" "}
        {sockets.length === 1 ? "machine" : "machines"}
      </p>

      {notices.map((notice) => (
        <Alert key={notice}>
          <AlertDescription>{notice}</AlertDescription>
        </Alert>
      ))}

      {groups.map((group) => {
        const eligibleRows = group.rows.filter((row) => row.available && !row.loaded);
        const readyCount = group.rows.filter((row) => row.loaded).length;
        const isDefaultOpen = eligibleRows.length > 0 || Boolean(filterMachine) || !isHub;

        return (
          <article key={group.fingerprint} className="ssh-card">
            <Card>
              <CardHeader>
                <CardTitle>{group.displayName}</CardTitle>
                <CardDescription>
                  <span>{group.algorithm} · </span>
                  <span className="break-all">{group.fingerprint}</span>
                </CardDescription>
                <CardAction>
                  <div className="flex flex-wrap items-center gap-2">
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => {
                        setRenameTarget({
                          fingerprint: group.fingerprint,
                          currentName: group.displayName,
                          rows: group.rows,
                        });
                        setRenameValue(group.displayName);
                      }}
                    >
                      Rename
                    </Button>
                    {eligibleRows.length > 1 ? (
                      <Button
                        type="button"
                        variant="default"
                        size="sm"
                        onClick={() =>
                          setUnlockTarget({
                            title: group.displayName,
                            fingerprint: group.fingerprint,
                            rows: group.rows,
                          })
                        }
                      >
                        Unlock {eligibleRows.length}
                      </Button>
                    ) : null}
                  </div>
                </CardAction>
              </CardHeader>
              <CardContent>
                <Collapsible defaultOpen={isDefaultOpen}>
                  <CollapsibleTrigger
                    render={<button type="button" className="mb-2 text-xs font-medium text-primary hover:underline" />}
                  >
                    {readyCount}/{group.rows.length} loaded
                  </CollapsibleTrigger>
                  <CollapsibleContent keepMounted>
                    <div className="flex flex-col divide-y divide-border">
                      {group.rows.map((row) => (
                        <div
                          key={row.machine}
                          className="ssh-host flex flex-wrap items-center justify-between gap-2 py-2.5 first:pt-0 last:pb-0"
                        >
                          <div className="min-w-0">
                            <strong className="block text-xs font-semibold text-foreground">{row.hostLabel}</strong>
                            <span className="text-[11px] text-muted-foreground">
                              {row.file ? `~/.ssh/${row.file}` : "Agent only"}
                            </span>
                          </div>
                          <div className="flex items-center gap-2">
                            <Badge variant={row.loaded ? "success" : row.requested ? "warning" : "outline"}>
                              {row.loaded
                                ? "Loaded"
                                : !row.available
                                  ? "Unavailable"
                                  : row.requested
                                    ? "Unlock requested"
                                    : "Not loaded"}
                            </Badge>
                            {row.loaded ? (
                              <Button
                                type="button"
                                variant="outline"
                                size="sm"
                                onClick={() =>
                                  setUnloadTarget({
                                    fingerprint: group.fingerprint,
                                    machine: row.machine,
                                    hostLabel: row.hostLabel,
                                  })
                                }
                              >
                                Unload
                              </Button>
                            ) : (
                              <Button
                                type="button"
                                variant="default"
                                size="sm"
                                disabled={!row.available}
                                onClick={() =>
                                  setUnlockTarget({
                                    title: group.displayName,
                                    fingerprint: group.fingerprint,
                                    rows: [row],
                                  })
                                }
                              >
                                Unlock
                              </Button>
                            )}
                          </div>
                        </div>
                      ))}
                    </div>
                  </CollapsibleContent>
                </Collapsible>
              </CardContent>
            </Card>
          </article>
        );
      })}

      {sockets.length > 0 ? (
        <Card>
          <CardContent>
            <Collapsible>
              <CollapsibleTrigger
                render={<button type="button" className="text-xs font-semibold text-foreground hover:text-primary" />}
              >
                Agent sockets and trust
              </CollapsibleTrigger>
              <CollapsibleContent>
                <div className="mt-3 flex flex-col divide-y divide-border" data-pin-rev={pinRevision}>
                  {sockets.map((entry) => {
                    const pin = readSshPin(isHub, entry.machine);
                    return (
                      <div
                        key={entry.machine}
                        className="flex flex-wrap items-center justify-between gap-2 py-2 first:pt-0 last:pb-0"
                      >
                        <div className="min-w-0">
                          <div className="text-xs font-semibold text-foreground">{entry.hostLabel}</div>
                          <div className="text-[11px] break-all text-muted-foreground">{entry.socket}</div>
                        </div>
                        {pin ? (
                          <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            onClick={() => {
                              removeSshPin(isHub, entry.machine);
                              setPinRevision((value) => value + 1);
                            }}
                          >
                            Forget pin
                          </Button>
                        ) : null}
                      </div>
                    );
                  })}
                </div>
              </CollapsibleContent>
            </Collapsible>
          </CardContent>
        </Card>
      ) : null}

      {unlockTarget ? (
        <SshUnlockDialog
          key={unlockTarget.fingerprint}
          isOpen={true}
          isHub={isHub}
          title={unlockTarget.title}
          fingerprint={unlockTarget.fingerprint}
          rows={unlockTarget.rows}
          onClose={() => setUnlockTarget(null)}
          onUnlocked={() => void loadAll()}
          onUnauthorized={onUnauthorized}
        />
      ) : null}

      <Dialog
        open={Boolean(renameTarget)}
        onOpenChange={(nextOpen) => {
          if (!nextOpen) {
            setRenameTarget(null);
          }
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Name SSH key</DialogTitle>
            <DialogDescription>
              {isHub ? "Name for this fingerprint across the hub." : "Name on this machine."}
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handleSaveRename} className="flex flex-col gap-3">
            <code className="block rounded bg-muted px-2.5 py-1.5 text-xs break-all">
              {renameTarget?.fingerprint ?? ""}
            </code>
            <Field>
              <FieldLabel htmlFor="ssh-rename-input">Key name</FieldLabel>
              <Input id="ssh-rename-input" maxLength={64} value={renameValue} onValueChange={setRenameValue} />
            </Field>
            <Button type="submit" disabled={isSavingRename}>
              {isSavingRename ? <Spinner /> : null}
              Save name
            </Button>
          </form>
        </DialogContent>
      </Dialog>

      <AlertDialog
        open={Boolean(unloadTarget)}
        onOpenChange={(nextOpen) => {
          if (!nextOpen) {
            setUnloadTarget(null);
          }
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Unload from {unloadTarget?.hostLabel ?? ""}?</AlertDialogTitle>
            <AlertDialogDescription>
              The file stays on disk. New SSH connections may need to unlock it again.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction variant="destructive" disabled={isUnloading} onClick={() => void handleConfirmUnload()}>
              Unload
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}
