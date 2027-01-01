import {
  Badge,
  Button,
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
  IconText,
  RelativeTime,
  Spinner,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@alexgorbatchev/shadcn";
import {
  AlertTriangleIcon,
  CheckIcon,
  EyeIcon,
  LogInIcon,
  MinusIcon,
  Share2Icon,
  SkipForwardIcon,
  SquareIcon,
  XIcon,
} from "lucide-react";
import { useEffect, useRef, useState, type ReactElement } from "react";
import {
  cardKeyFor,
  cellSummaryFor,
  compareAlpha,
  DEFAULT_CARD_UI_STATE,
  displayNameFor,
  hostLabelFor,
  isFleetSyncSource,
} from "../lib/format";
import type {
  CellStatusKind,
  ICardUiState,
  IMachineView,
  IProviderCard,
  ISignInQueue,
  ISshInventory,
  StringCallback,
  StringPairCallback,
  VoidCallback,
} from "../types";
import { ProviderCard, type CardLoginHandler, type FleetSyncOpenHandler } from "./ProviderCard";
import { ProviderMark } from "./ProviderMark";
import { canShowHostSsh } from "../ssh/canShowHostSsh";
import { SshSummary, type SshKeyRowActionCallback } from "./SshSummary";

export type StartQueueHandler = (providerId: string, hosts: string[]) => void;

interface IProviderHostEntry {
  machine: IMachineView;
  card: IProviderCard;
}

export interface IHubMatrixProps {
  machines: IMachineView[];
  providerIds: string[];
  hasCodexFleet: boolean;
  selectedKey: string | null;
  selectedMachine: string | null;
  selectedProvider: string | null;
  uiStates: Record<string, ICardUiState>;
  signInQueue: ISignInQueue | null;
  nowMs: number;
  sshInventory: ISshInventory | null;
  isSshLoading: boolean;
  sshError: string;
  onSelectCell: StringPairCallback;
  onSelectMachine: StringCallback;
  onSelectProvider: StringCallback;
  onStartQueue: StartQueueHandler;
  onSkipQueue: VoidCallback;
  onStopQueue: VoidCallback;
  onToggleExpand: StringCallback;
  onCheck: StringCallback;
  onLogin: CardLoginHandler;
  onOpenFleetLogin: StringCallback;
  onOpenFleetSync: FleetSyncOpenHandler;
  onInputChange: StringPairCallback;
  onSubmitSession: StringCallback;
  onCancelSession: StringCallback;
  onDismissSession: StringCallback;
  onRequestLogout: StringCallback;
  onCancelLogout: StringCallback;
  onConfirmLogout: StringCallback;
  onSwitchAccount: (key: string, account: string) => void;
  onRefreshSsh: VoidCallback;
  onManageSsh: VoidCallback;
  onUnlockSshKey: SshKeyRowActionCallback;
  onUnloadSshKey: SshKeyRowActionCallback;
}

function renderMachineMeta(machine: IMachineView): ReactElement {
  const idPrefix = machine.display_name && machine.display_name !== machine.name ? `${machine.name} · ` : "";
  if (machine.state === "online") {
    return (
      <>
        {idPrefix}agent-auth {machine.version ?? "?"}
        {machine.since ? (
          <>
            {" "}
            · connected <RelativeTime value={machine.since} />
          </>
        ) : null}
      </>
    );
  }
  if (machine.since) {
    return (
      <>
        {idPrefix}Offline since <RelativeTime value={machine.since} /> · showing the last status it reported
      </>
    );
  }
  return <>{idPrefix}Offline since the hub started</>;
}

function renderCellGlyph(kind: CellStatusKind): ReactElement {
  if (kind === "busy") {
    return <Spinner />;
  }
  if (kind === "ok") {
    return <CheckIcon size={12} />;
  }
  if (kind === "warn") {
    return <AlertTriangleIcon size={12} />;
  }
  if (kind === "bad") {
    return <XIcon size={12} />;
  }
  return <MinusIcon size={12} strokeWidth={3} />;
}

function cellButtonStyleClass(kind: CellStatusKind): string {
  if (kind === "ok") {
    return "bg-emerald-600 text-white";
  }
  if (kind === "warn") {
    return "bg-amber-600 text-white";
  }
  if (kind === "bad") {
    return "bg-red-600 text-white";
  }
  if (kind === "busy") {
    return "bg-primary text-primary-foreground";
  }
  return "border border-dashed border-border bg-muted text-foreground";
}

function hostDotStyleClass(kind: CellStatusKind): string {
  if (kind === "ok") {
    return "bg-emerald-500";
  }
  if (kind === "warn") {
    return "bg-amber-500";
  }
  if (kind === "bad") {
    return "bg-red-500";
  }
  if (kind === "busy") {
    return "bg-primary";
  }
  return "bg-muted-foreground/50";
}

export function HubMatrix({
  machines,
  providerIds,
  hasCodexFleet,
  selectedKey,
  selectedMachine,
  selectedProvider,
  uiStates,
  signInQueue,
  nowMs,
  sshInventory,
  isSshLoading,
  sshError,
  onSelectCell,
  onSelectMachine,
  onSelectProvider,
  onStartQueue,
  onSkipQueue,
  onStopQueue,
  onToggleExpand,
  onCheck,
  onLogin,
  onOpenFleetLogin,
  onOpenFleetSync,
  onInputChange,
  onSubmitSession,
  onCancelSession,
  onDismissSession,
  onRequestLogout,
  onCancelLogout,
  onConfirmLogout,
  onSwitchAccount,
  onRefreshSsh,
  onManageSsh,
  onUnlockSshKey,
  onUnloadSshKey,
}: IHubMatrixProps): ReactElement {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [hasHorizontalOverflow, setHasHorizontalOverflow] = useState(false);

  const sortedMachines = [...machines].sort(
    (left, right) => compareAlpha(hostLabelFor(left), hostLabelFor(right)) || compareAlpha(left.name, right.name),
  );

  const providerSyncMode = new Map<string, string>();
  for (const machine of sortedMachines) {
    for (const card of machine.providers) {
      if (card.descriptor.available && card.sync_mode !== "none") {
        providerSyncMode.set(card.descriptor.id, card.sync_mode);
      }
    }
  }

  useEffect(() => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }
    const updateOverflow = (): void => {
      setHasHorizontalOverflow(element.scrollWidth > element.clientWidth + 1);
    };
    updateOverflow();
    const observer = new ResizeObserver(updateOverflow);
    observer.observe(element);
    // Different matches can have the same count but wider column labels.
    const table = element.querySelector("table");
    if (table) {
      observer.observe(table);
    }
    return () => observer.disconnect();
  }, [sortedMachines.length]);

  const activeMachine = selectedMachine
    ? (sortedMachines.find((machine) => machine.name === selectedMachine) ?? null)
    : null;

  let activeCard: IProviderCard | null = null;
  if (activeMachine && selectedKey) {
    const prefix = `${activeMachine.name}--`;
    if (selectedKey.startsWith(prefix)) {
      const pid = selectedKey.slice(prefix.length);
      activeCard = activeMachine.providers.find((card) => card.descriptor.id === pid) ?? null;
    }
  }

  const onlineTargetsFor = (providerId: string): number =>
    sortedMachines.filter(
      (machine) =>
        machine.state === "online" &&
        machine.providers.some((card) => card.descriptor.id === providerId && card.descriptor.available),
    ).length;

  const currentQueueHost =
    signInQueue && activeMachine && activeCard && signInQueue.providerId === activeCard.descriptor.id
      ? signInQueue.hosts[signInQueue.currentIndex]
      : null;

  const isQueueActiveOnCard = Boolean(currentQueueHost && activeMachine && currentQueueHost === activeMachine.name);

  return (
    <div data-testid="HubMatrix" className="hub-shell flex flex-col gap-4">
      <div id="matrix-pane" className="flex min-w-0 flex-col gap-2.5">
        <div
          className="flex flex-wrap items-center justify-center gap-3 text-xs text-muted-foreground"
          aria-hidden="true"
        >
          <IconText
            gap="sm"
            line="text"
            startEnhancer={
              <span className="inline-grid size-[18px] place-items-center rounded bg-emerald-600 text-white">
                <CheckIcon size={10} />
              </span>
            }
          >
            Signed in
          </IconText>
          <IconText
            gap="sm"
            line="text"
            startEnhancer={
              <span className="inline-grid size-[18px] place-items-center rounded bg-amber-600 text-white">
                <AlertTriangleIcon size={10} />
              </span>
            }
          >
            Signed out
          </IconText>
          <IconText
            gap="sm"
            line="text"
            startEnhancer={
              <span className="inline-grid size-[18px] place-items-center rounded bg-red-600 text-white">
                <XIcon size={10} />
              </span>
            }
          >
            Error
          </IconText>
          <IconText
            gap="sm"
            line="text"
            startEnhancer={
              <span className="inline-grid size-[18px] place-items-center rounded bg-primary text-primary-foreground">
                <Spinner />
              </span>
            }
          >
            In progress
          </IconText>
          <IconText
            gap="sm"
            line="text"
            startEnhancer={
              <span className="inline-grid size-[18px] place-items-center rounded border border-dashed border-border bg-muted text-foreground">
                <MinusIcon size={10} strokeWidth={3} />
              </span>
            }
          >
            Offline
          </IconText>
          <IconText
            gap="sm"
            line="text"
            startEnhancer={<span className="inline-grid size-[18px] place-items-center">—</span>}
          >
            Not available
          </IconText>
        </div>

        <div className="matrix-card overflow-hidden rounded-lg border border-border bg-card">
          {sortedMachines.length === 0 ? (
            <p className="machine-note m-0 p-4 text-sm text-muted-foreground">No machines enrolled yet.</p>
          ) : (
            <>
              <div
                className="matrix-hint py-1 text-center text-[11px] leading-4 text-muted-foreground"
                hidden={!hasHorizontalOverflow}
              >
                ↔ Scroll for more providers
              </div>
              <div
                ref={scrollRef}
                tabIndex={0}
                aria-label="Machine providers"
                className="matrix-scroll overflow-x-auto"
              >
                {/* Collapsed borders belong to the table, so the sticky cells' background can cover their row rules. */}
                {/* The side rules are shadows, which the card clips once the table fills it and its own border takes over. */}
                <table
                  id="fleet-matrix"
                  className="mx-auto w-auto border-separate border-spacing-0 shadow-[-1px_0_0_var(--border),1px_0_0_var(--border)]"
                >
                  <thead>
                    <tr>
                      <th
                        scope="col"
                        className="sticky left-0 z-10 min-w-[144px] border-r border-b border-border bg-muted px-2.5 py-2 text-left text-[10.5px] font-medium tracking-wider text-muted-foreground uppercase"
                      >
                        Machine
                      </th>
                      {providerIds.map((pid) => {
                        const isColumnSelected = selectedProvider === pid;
                        const syncMode = providerSyncMode.get(pid);
                        const fleetTag =
                          pid === "codex" && hasCodexFleet
                            ? "fleet"
                            : syncMode === "portable"
                              ? "sync"
                              : syncMode === "lease"
                                ? "lease"
                                : null;
                        const fleetTagDescription =
                          fleetTag === "fleet"
                            ? "Shared Codex approval renewed automatically by the hub."
                            : fleetTag === "sync"
                              ? "Copies static credentials in memory from a signed-in host to selected hosts."
                              : fleetTag === "lease"
                                ? "Pushes short-lived access from an owner host with automatic renewal."
                                : null;
                        return (
                          <th
                            key={pid}
                            scope="col"
                            data-col={pid}
                            className={`w-[76px] min-w-[68px] border-b border-border bg-muted px-1 py-1.5 text-center align-bottom text-[10px] font-medium text-muted-foreground ${
                              isColumnSelected ? "col-selected bg-primary/10 text-foreground" : ""
                            }`}
                          >
                            {fleetTag && fleetTagDescription ? (
                              <Tooltip>
                                <TooltipTrigger
                                  render={
                                    <button
                                      id={`col-${pid}`}
                                      type="button"
                                      aria-pressed={isColumnSelected}
                                      aria-label={`${displayNameFor(pid)} across fleet (${fleetTag}: ${fleetTagDescription})`}
                                      onClick={() => onSelectProvider(pid)}
                                      className="flex w-full flex-col items-center gap-1 rounded px-0.5 py-1 hover:bg-primary/10"
                                    />
                                  }
                                >
                                  <Badge variant={fleetTag === "sync" ? "success" : "secondary"}>{fleetTag}</Badge>
                                  <ProviderMark providerId={pid} size="sm" />
                                  <span className="th-id whitespace-nowrap">{pid}</span>
                                </TooltipTrigger>
                                <TooltipContent>{fleetTagDescription}</TooltipContent>
                              </Tooltip>
                            ) : (
                              <button
                                id={`col-${pid}`}
                                type="button"
                                aria-pressed={isColumnSelected}
                                aria-label={`${displayNameFor(pid)} across fleet`}
                                onClick={() => onSelectProvider(pid)}
                                className="flex w-full flex-col items-center gap-1 rounded px-0.5 py-1 hover:bg-primary/10"
                              >
                                <ProviderMark providerId={pid} size="sm" />
                                <span className="th-id whitespace-nowrap">{pid}</span>
                              </button>
                            )}
                          </th>
                        );
                      })}
                    </tr>
                  </thead>
                  <tbody>
                    {sortedMachines.map((machine) => {
                      const isOnline = machine.state === "online";
                      const availableCards = machine.providers.filter((card) => card.descriptor.available);
                      const summaries = availableCards.map((card) => cellSummaryFor(card, isOnline));
                      const hasTrouble =
                        !isOnline || machine.providers.length === 0 || summaries.some((item) => item.hasTrouble);
                      const okCount = summaries.filter((item) => item.kind === "ok").length;
                      const hasOperationInProgress = summaries.some((item) => item.kind === "busy");
                      const rowDotKind: CellStatusKind = !isOnline
                        ? "offline"
                        : hasOperationInProgress
                          ? "busy"
                          : summaries.some((item) => item.kind === "bad")
                            ? "bad"
                            : hasTrouble
                              ? "warn"
                              : "ok";
                      const statusLine = !isOnline
                        ? "Offline"
                        : hasOperationInProgress
                          ? "In progress…"
                          : machine.providers.length === 0
                            ? "No providers"
                            : availableCards.length === 0
                              ? "0 installed"
                              : `${okCount}/${availableCards.length}`;
                      const isRowSelected = selectedMachine === machine.name;
                      const isHostSelected = isRowSelected && selectedKey === null && selectedProvider === null;

                      return (
                        <tr
                          key={machine.name}
                          id={`machine-${machine.name}`}
                          data-machine-row={machine.name}
                          className={`matrix-row last:*:border-b-0 ${
                            hasTrouble ? "needs-attention" : "healthy"
                          } ${!isOnline ? "row-offline opacity-85" : ""} ${
                            isRowSelected ? "row-selected bg-primary/5" : ""
                          }`}
                        >
                          <td
                            className={`sticky left-0 z-10 border-r border-b border-border bg-card px-2.5 py-1.5 ${
                              isHostSelected ? "ring-2 ring-inset ring-primary" : ""
                            }`}
                          >
                            <button
                              type="button"
                              aria-pressed={isHostSelected}
                              aria-label={`Inspect ${hostLabelFor(machine)}`}
                              onClick={() => onSelectMachine(machine.name)}
                              className="host-pick flex w-full flex-col items-start text-left"
                            >
                              <span className="flex items-center gap-1.5 text-xs leading-4 font-semibold text-foreground">
                                <span
                                  className={`host-dot inline-block size-2 rounded-full ${rowDotKind} ${hostDotStyleClass(rowDotKind)}`}
                                />
                                <span className="host-name-text truncate">{hostLabelFor(machine)}</span>
                              </span>
                              {/* A whole-pixel line height keeps every row on the pixel grid; off it, the sticky cell hides row rules. */}
                              <span className="pl-3.5 text-[10.5px] leading-4 tabular-nums text-muted-foreground">
                                {machine.version ? `v${machine.version} · ` : ""}
                                {statusLine}
                              </span>
                            </button>
                          </td>

                          {providerIds.map((pid) => {
                            const card = machine.providers.find(
                              (item) => item.descriptor.id === pid && item.descriptor.available,
                            );
                            if (!card) {
                              return (
                                <td
                                  key={pid}
                                  data-col={pid}
                                  aria-label={`${hostLabelFor(machine)} · ${displayNameFor(pid)}: not available`}
                                  className="m-cell empty border-b border-l border-b-border border-l-border/60 nth-2:border-l-0 px-1 py-1.5 text-center text-xs text-muted-foreground"
                                >
                                  —
                                </td>
                              );
                            }
                            const key = cardKeyFor(machine.name, pid);
                            const cell = cellSummaryFor(card, isOnline);
                            const isSelected = selectedKey === key;
                            return (
                              <td
                                key={pid}
                                data-col={pid}
                                className={`m-cell border-b border-l border-b-border border-l-border/60 nth-2:border-l-0 px-1 py-1.5 text-center ${
                                  isSelected ? "selected bg-primary/15 ring-2 ring-inset ring-primary" : ""
                                }`}
                              >
                                <button
                                  id={`cell-${key}`}
                                  type="button"
                                  aria-pressed={isSelected}
                                  aria-label={`${hostLabelFor(machine)} · ${displayNameFor(pid)}: ${cell.label}`}
                                  onClick={() => onSelectCell(machine.name, pid)}
                                  className={`cell-btn inline-grid size-[22px] place-items-center rounded text-xs font-bold ${cell.kind} ${cellButtonStyleClass(cell.kind)}`}
                                >
                                  {renderCellGlyph(cell.kind)}
                                </button>
                              </td>
                            );
                          })}
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </>
          )}
        </div>
      </div>

      <aside id="inspector-pane" aria-label="Selected tool inspector" className="min-w-0">
        {selectedProvider ? (
          <Card id={`provider-inspector-${selectedProvider}`}>
            {(() => {
              const entries = sortedMachines
                .map((machine) => ({
                  machine,
                  card: machine.providers.find(
                    (item) => item.descriptor.id === selectedProvider && item.descriptor.available,
                  ),
                }))
                .filter((entry): entry is IProviderHostEntry => Boolean(entry.card));
              const onlineEntries = entries.filter((entry) => entry.machine.state === "online");
              const okCount = onlineEntries.filter(
                (entry) => entry.card.check.report?.status === "authenticated",
              ).length;
              const signedOutOnline = onlineEntries.filter(
                (entry) => entry.card.check.report?.status !== "authenticated",
              );
              const syncMode = providerSyncMode.get(selectedProvider) ?? "none";
              const syncSources = onlineEntries.filter((entry) => isFleetSyncSource(entry.card));
              const firstSignedOut = signedOutOnline[0];

              return (
                <>
                  <CardHeader>
                    <CardTitle>
                      <span className="inline-flex items-center gap-2">
                        <ProviderMark providerId={selectedProvider} size="sm" />
                        <span>{displayNameFor(selectedProvider)}</span>
                      </span>
                    </CardTitle>
                    <CardDescription>
                      {okCount}/{onlineEntries.length} online hosts signed in
                      {syncMode === "none" && !(selectedProvider === "codex" && hasCodexFleet)
                        ? " · signs in per machine"
                        : ""}
                    </CardDescription>
                  </CardHeader>
                  <CardContent>
                    <div className="flex flex-col gap-3">
                      <div className="flex flex-wrap gap-2">
                        {selectedProvider === "codex" && hasCodexFleet ? (
                          <Button
                            id="fleet-signin-col"
                            type="button"
                            size="sm"
                            disabled={signedOutOnline.length === 0}
                            onClick={() => onOpenFleetLogin(selectedProvider)}
                          >
                            <LogInIcon size={14} />
                            {signedOutOnline.length === 0
                              ? "All eligible hosts signed in"
                              : `Sign in across fleet (${signedOutOnline.length})`}
                          </Button>
                        ) : syncMode === "portable" || syncMode === "lease" ? (
                          syncSources.length > 0 && onlineEntries.length > 1 ? (
                            <Button
                              id="fleet-sync-col"
                              type="button"
                              size="sm"
                              onClick={() => onOpenFleetSync(selectedProvider, syncSources[0]?.machine.name ?? null)}
                            >
                              <Share2Icon size={14} />
                              {syncMode === "lease" ? "Lease to fleet…" : "Sync to fleet…"} ({signedOutOnline.length}{" "}
                              signed out)
                            </Button>
                          ) : firstSignedOut ? (
                            <Button
                              id="fleet-queue-col"
                              type="button"
                              size="sm"
                              onClick={() => onSelectCell(firstSignedOut.machine.name, selectedProvider)}
                            >
                              <LogInIcon size={14} />
                              Sign in on {hostLabelFor(firstSignedOut.machine)} first
                            </Button>
                          ) : null
                        ) : signedOutOnline.length > 0 ? (
                          <Button
                            id="fleet-queue-col"
                            type="button"
                            size="sm"
                            onClick={() =>
                              onStartQueue(
                                selectedProvider,
                                signedOutOnline.map((entry) => entry.machine.name),
                              )
                            }
                          >
                            <LogInIcon size={14} />
                            Sign in remaining ({signedOutOnline.length})
                          </Button>
                        ) : null}
                      </div>

                      <div className="flex flex-col divide-y divide-border">
                        {entries.map((entry) => {
                          const cell = cellSummaryFor(entry.card, entry.machine.state === "online");
                          const badgeVariant =
                            cell.kind === "ok"
                              ? "success"
                              : cell.kind === "warn"
                                ? "warning"
                                : cell.kind === "bad"
                                  ? "destructive"
                                  : "outline";
                          return (
                            <div
                              key={entry.machine.name}
                              className="flex flex-wrap items-center justify-between gap-2 py-2 first:pt-0 last:pb-0"
                            >
                              <div className="flex items-center gap-2 text-xs font-medium">
                                <span
                                  className={`host-dot inline-block size-2 rounded-full ${cell.kind} ${hostDotStyleClass(cell.kind)}`}
                                />
                                <span>{hostLabelFor(entry.machine)}</span>
                              </div>
                              <div className="flex items-center gap-2">
                                <Badge variant={badgeVariant}>{cell.label}</Badge>
                                <Button
                                  type="button"
                                  variant="outline"
                                  size="sm"
                                  onClick={() => onSelectCell(entry.machine.name, selectedProvider)}
                                >
                                  <EyeIcon size={14} />
                                  Inspect
                                </Button>
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    </div>
                  </CardContent>
                </>
              );
            })()}
          </Card>
        ) : activeMachine ? (
          <Card>
            <CardHeader>
              <CardTitle>{hostLabelFor(activeMachine)}</CardTitle>
              <CardDescription>{renderMachineMeta(activeMachine)}</CardDescription>
            </CardHeader>
            <CardContent>
              <div id="inspector-card-slot" className="flex flex-col gap-3">
                {isQueueActiveOnCard && signInQueue ? (
                  <div
                    id="signin-queue-bar"
                    className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-primary/40 bg-primary/10 px-3 py-2 text-xs"
                  >
                    <span>
                      Sign-in queue: {displayNameFor(signInQueue.providerId)} · host {signInQueue.currentIndex + 1} of{" "}
                      {signInQueue.hosts.length} ({hostLabelFor(activeMachine)})
                    </span>
                    <div className="flex items-center gap-2">
                      <Button type="button" variant="outline" size="sm" onClick={onSkipQueue}>
                        <SkipForwardIcon size={14} />
                        Skip
                      </Button>
                      <Button type="button" variant="outline" size="sm" onClick={onStopQueue}>
                        <SquareIcon size={14} />
                        Stop queue
                      </Button>
                    </div>
                  </div>
                ) : null}

                {activeCard && activeCard.descriptor.available ? (
                  <ProviderCard
                    card={activeCard}
                    machine={activeMachine.name}
                    isHub={true}
                    isOnline={activeMachine.state === "online"}
                    hasCodexFleet={hasCodexFleet}
                    hasSyncTargets={onlineTargetsFor(activeCard.descriptor.id) > 1}
                    uiState={
                      uiStates[cardKeyFor(activeMachine.name, activeCard.descriptor.id)] ?? DEFAULT_CARD_UI_STATE
                    }
                    nowMs={nowMs}
                    onToggleExpand={onToggleExpand}
                    onCheck={onCheck}
                    onLogin={onLogin}
                    onOpenFleetLogin={onOpenFleetLogin}
                    onOpenFleetSync={onOpenFleetSync}
                    onInputChange={onInputChange}
                    onSubmitSession={onSubmitSession}
                    onCancelSession={onCancelSession}
                    onDismissSession={onDismissSession}
                    onRequestLogout={onRequestLogout}
                    onCancelLogout={onCancelLogout}
                    onConfirmLogout={onConfirmLogout}
                    onSwitchAccount={onSwitchAccount}
                  />
                ) : canShowHostSsh(activeMachine, selectedKey) ? (
                  <SshSummary
                    isHub={true}
                    inventory={sshInventory}
                    isLoading={isSshLoading}
                    errorMessage={sshError}
                    onRefresh={onRefreshSsh}
                    onManage={onManageSsh}
                    onUnlockKey={onUnlockSshKey}
                    onUnloadKey={onUnloadSshKey}
                  />
                ) : (
                  <p className="machine-note m-0 text-xs text-muted-foreground">
                    {activeMachine.state === "waiting"
                      ? "Waiting for this host to report its providers."
                      : activeMachine.providers.length === 0
                        ? "No providers enabled on this host."
                        : activeMachine.providers.some((card) => card.descriptor.available)
                          ? "Select a provider in this host's row to inspect it."
                          : "None of the enabled CLIs are installed on this host."}
                  </p>
                )}
              </div>
            </CardContent>
          </Card>
        ) : null}
      </aside>
    </div>
  );
}
