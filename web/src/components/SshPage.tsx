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
} from "@alexgorbatchev/shadcn";
import {
  ArrowLeftIcon,
  CheckIcon,
  ChevronRightIcon,
  LockIcon,
  LockOpenIcon,
  PencilIcon,
  RefreshCwIcon,
  ServerIcon,
  Trash2Icon,
  XIcon,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent, type ReactElement } from "react";
import { postSshList, postSshName, postSshRemove } from "../lib/api";
import { compareAlpha } from "../lib/format";
import { readSshPin, removeSshPin } from "../lib/sshCrypto";
import { sshInventorySummary } from "../ssh/sshInventorySummary";
import { sshTargets } from "../ssh/sshTargets";
import type { IMachineView, ISshKeyGroup, ISshMachineKeyRow, VoidCallback } from "../types";
import { SshUnlockDialog } from "./SshUnlockDialog";

export interface ISshPageProps {
  isHub: boolean;
  machines: IMachineView[];
  isLocalSshEnabled: boolean;
  filterMachine: string | null;
  onBack: VoidCallback;
  onClearFilter: VoidCallback;
  onRefreshMachines: () => Promise<void>;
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

export function SshPage({
  isHub,
  machines,
  isLocalSshEnabled,
  filterMachine,
  onBack,
  onClearFilter,
  onRefreshMachines,
  onUnauthorized,
}: ISshPageProps): ReactElement {
  const [groups, setGroups] = useState<ISshKeyGroup[]>([]);
  const [sockets, setSockets] = useState<IAgentSocketInfo[]>([]);
  const [notices, setNotices] = useState<string[]>([]);
  const [isLoading, setIsLoading] = useState(true);
  const [unlockTarget, setUnlockTarget] = useState<IUnlockTarget | null>(null);
  const [renameTarget, setRenameTarget] = useState<IRenameTarget | null>(null);
  const [isRenameOpen, setIsRenameOpen] = useState(false);
  const [renameValue, setRenameValue] = useState("");
  const [isSavingRename, setIsSavingRename] = useState(false);
  const [unloadTarget, setUnloadTarget] = useState<IUnloadTarget | null>(null);
  const [isUnloadOpen, setIsUnloadOpen] = useState(false);
  const [isUnloading, setIsUnloading] = useState(false);
  const [pinRevision, setPinRevision] = useState(0);
  const [openOverrides, setOpenOverrides] = useState<Record<string, boolean>>({});
  const [isSocketsOpen, setIsSocketsOpen] = useState(false);

  const requestId = useRef(0);
  const scopedMachines = useMemo(
    () => (filterMachine ? machines.filter((machine) => machine.name === filterMachine) : machines),
    [filterMachine, machines],
  );
  const total = isHub ? scopedMachines.length : 1;

  const loadAll = useCallback(async (): Promise<void> => {
    const current = ++requestId.current;
    const { targets, notices: nextNotices } = sshTargets(isHub, scopedMachines, isLocalSshEnabled);
    const nextSockets: IAgentSocketInfo[] = [];
    const byFingerprint = new Map<string, ISshKeyGroup>();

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

    if (current !== requestId.current) {
      return;
    }
    setGroups(sortedGroups);
    setSockets(nextSockets.sort((left, right) => compareAlpha(left.hostLabel, right.hostLabel)));
    setNotices(nextNotices);
    setIsLoading(false);
  }, [isHub, scopedMachines, isLocalSshEnabled, onUnauthorized]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  async function handleRefresh(): Promise<void> {
    setIsLoading(true);
    if (isHub) {
      // A fresh snapshot replaces machines and triggers the inventory effect.
      await onRefreshMachines();
    } else {
      await loadAll();
    }
  }

  async function handleSaveRename(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (!isRenameOpen || !renameTarget) {
      return;
    }
    setIsSavingRename(true);
    try {
      await Promise.all(
        renameTarget.rows.map((row) =>
          postSshName(isHub ? row.machine : null, renameTarget.fingerprint, renameValue.trim(), onUnauthorized),
        ),
      );
      setIsRenameOpen(false);
      await loadAll();
    } finally {
      setIsSavingRename(false);
    }
  }

  async function handleConfirmUnload(): Promise<void> {
    if (!isUnloadOpen || !unloadTarget) {
      return;
    }
    setIsUnloading(true);
    try {
      await postSshRemove(isHub ? unloadTarget.machine : null, unloadTarget.fingerprint, onUnauthorized);
      setIsUnloadOpen(false);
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
      <div className="flex flex-wrap items-center gap-3">
        <Button type="button" variant="outline" size="sm" onClick={onBack}>
          <ArrowLeftIcon size={14} />
          Back
        </Button>
        <h2 className="m-0 mr-auto text-lg font-semibold">SSH keys</h2>
        {filterMachine ? (
          <Button type="button" variant="outline" size="sm" onClick={onClearFilter}>
            <ServerIcon size={14} />
            All machines
          </Button>
        ) : null}
        <Button type="button" variant="outline" size="sm" loading={isLoading} onClick={() => void handleRefresh()}>
          <RefreshCwIcon size={14} />
          Refresh
        </Button>
      </div>

      <p className="m-0 text-xs text-muted-foreground">
        {filterMachine ? `${filterMachine} · ` : ""}
        {isLoading ? "Checking SSH keys…" : sshInventorySummary(groups.length, sockets.length, total)}
      </p>

      {notices.map((notice) => (
        <Alert key={notice}>
          <AlertDescription>
            <span className="wrap-anywhere">{notice}</span>
          </AlertDescription>
        </Alert>
      ))}

      {groups.map((group) => {
        const eligibleRows = group.rows.filter((row) => row.available && !row.loaded);
        const readyCount = group.rows.filter((row) => row.loaded).length;
        const isDefaultOpen = eligibleRows.length > 0 || Boolean(filterMachine) || !isHub;
        const isGroupOpen = openOverrides[group.fingerprint] ?? isDefaultOpen;

        return (
          <article key={group.fingerprint} className="ssh-card">
            <Card>
              <CardHeader>
                <CardTitle>{group.displayName}</CardTitle>
                <CardDescription>
                  <span className="text-xs">
                    <span>{group.algorithm} · </span>
                    <span className="break-all">{group.fingerprint}</span>
                  </span>
                </CardDescription>
                <CardAction>
                  <div className="flex flex-col items-end gap-2 sm:flex-row sm:items-center">
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => {
                        setIsRenameOpen(true);
                        setRenameTarget({
                          fingerprint: group.fingerprint,
                          currentName: group.displayName,
                          rows: group.rows,
                        });
                        setRenameValue(group.displayName);
                      }}
                    >
                      <PencilIcon size={14} />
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
                        <LockOpenIcon size={14} />
                        Unlock {eligibleRows.length}
                      </Button>
                    ) : null}
                  </div>
                </CardAction>
              </CardHeader>
              <CardContent>
                <Collapsible
                  open={isGroupOpen}
                  onOpenChange={(nextOpen) =>
                    setOpenOverrides((current) => ({ ...current, [group.fingerprint]: nextOpen }))
                  }
                >
                  <CollapsibleTrigger
                    render={
                      <button
                        type="button"
                        className="mb-2 inline-flex items-center gap-1 text-xs font-medium text-muted-foreground hover:text-foreground"
                      />
                    }
                  >
                    <span className={`inline-flex transition-transform ${isGroupOpen ? "rotate-90" : ""}`}>
                      <ChevronRightIcon size={14} />
                    </span>
                    <span className="tabular-nums">
                      {readyCount}/{group.rows.length} loaded
                    </span>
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
                                onClick={() => {
                                  setIsUnloadOpen(true);
                                  setUnloadTarget({
                                    fingerprint: group.fingerprint,
                                    machine: row.machine,
                                    hostLabel: row.hostLabel,
                                  });
                                }}
                              >
                                <LockIcon size={14} />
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
                                <LockOpenIcon size={14} />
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
            <Collapsible open={isSocketsOpen} onOpenChange={setIsSocketsOpen}>
              <CollapsibleTrigger
                render={
                  <button
                    type="button"
                    className="inline-flex items-center gap-1.5 text-xs font-semibold text-foreground hover:text-primary"
                  />
                }
              >
                <span
                  className={`inline-flex text-muted-foreground transition-transform ${isSocketsOpen ? "rotate-90" : ""}`}
                >
                  <ChevronRightIcon size={14} />
                </span>
                <span>Agent sockets and trust</span>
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
                            <Trash2Icon size={14} />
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
        open={isRenameOpen}
        onOpenChange={(nextOpen) => {
          if (!nextOpen) {
            setIsRenameOpen(false);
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
            <div className="flex items-center justify-end gap-2">
              <Button type="button" variant="outline" disabled={isSavingRename} onClick={() => setIsRenameOpen(false)}>
                <XIcon size={14} />
                Cancel
              </Button>
              <Button type="submit" loading={isSavingRename}>
                <CheckIcon size={14} />
                Save name
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>

      <AlertDialog
        open={isUnloadOpen}
        onOpenChange={(nextOpen) => {
          if (!nextOpen) {
            setIsUnloadOpen(false);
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
              <LockIcon size={14} />
              Unload
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}
