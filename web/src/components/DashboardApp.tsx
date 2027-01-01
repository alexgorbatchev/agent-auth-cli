import {
  Alert,
  AlertDescription,
  Card,
  CardContent,
  CardHeader,
  CardTitle,
  DensityProvider,
  IconText,
  Spinner,
  ThemeProvider,
  ToastToaster,
  TooltipProvider,
  toast,
} from "@alexgorbatchev/shadcn";
import { useReconnectingStream } from "@alexgorbatchev/shadcn/reconnecting-stream";
import { useCallback, useEffect, useRef, useState, type ReactElement } from "react";
import {
  DashboardApiError,
  exchangeAccessToken,
  fetchDashboardSnapshot,
  fetchHubSnapshot,
  postCheckAll,
  postProviderCheck,
  postProviderLogin,
  postProviderLogout,
  postProviderSwitch,
  postSessionCancel,
  postSessionDismiss,
  postSessionSubmit,
  postSshList,
  postSshRemove,
} from "../lib/api";
import {
  accountRowsFor,
  cardKeyFor,
  cellSummaryFor,
  compareAlpha,
  DEFAULT_CARD_UI_STATE,
  displayNameFor,
  extractAccessToken,
  hostLabelFor,
  isSessionActive,
  switchNoticeAfterCheck,
  switchReplyExpectation,
} from "../lib/format";
import type {
  ActivePage,
  AuthMethod,
  ICardUiState,
  IMachineView,
  IProviderCard,
  ISignInQueue,
  ISshInventory,
  ISshKeyEntry,
  ISwitchNotice,
  LoginMethod,
} from "../types";
import { filterProviders } from "../lib/filterProviders";
import { AccessGate } from "./AccessGate";
import { DashboardHeader } from "./DashboardHeader";
import { FleetCodexDialog } from "./FleetCodexDialog";
import { FleetSyncDialog } from "./FleetSyncDialog";
import { HubMatrix } from "./HubMatrix";
import { ProviderCard } from "./ProviderCard";
import { ProviderFilter } from "./ProviderFilter";
import { canShowHostSsh } from "../ssh/canShowHostSsh";
import { SshPage } from "./SshPage";
import { SshSummary } from "./SshSummary";
import { SshUnlockDialog } from "./SshUnlockDialog";
import { TokensPage } from "./TokensPage";
import { UpgradesDialog } from "./UpgradesDialog";

export interface IDashboardAppProps {
  initialIsHub?: boolean;
}

interface IParsedCardKey {
  machine: string | null;
  providerId: string;
}

interface IPendingSwitch {
  observedChecks: Set<string | null>;
  isStreamInterrupted: boolean;
}

interface IFleetSyncModalState {
  isOpen: boolean;
  providerId: string | null;
  preferredSource: string | null;
}

interface IAttentionCell {
  machine: string;
  pid: string;
  hostLabel: string;
}

interface IActiveSshTarget {
  shouldFetch: boolean;
  apiMachine: string | null;
}

interface IDashboardRoute {
  page: ActivePage;
  sshFilterMachine: string | null;
}

type CardUiUpdater = (prev: ICardUiState) => ICardUiState;

function parseRouteFromHash(rawHash: string): IDashboardRoute {
  const cleaned = rawHash.replace(/^#\/?/, "");
  if (!cleaned || cleaned.startsWith("token=")) {
    return { page: "main", sshFilterMachine: null };
  }
  if (cleaned === "tokens") {
    return { page: "tokens", sshFilterMachine: null };
  }
  if (cleaned === "ssh") {
    return { page: "ssh", sshFilterMachine: null };
  }
  if (cleaned.startsWith("ssh/")) {
    const machine = decodeURIComponent(cleaned.slice(4));
    return { page: "ssh", sshFilterMachine: machine || null };
  }
  return { page: "main", sshFilterMachine: null };
}

function hashForRoute(page: ActivePage, filterMachine: string | null): string {
  if (page === "tokens") {
    return "#tokens";
  }
  if (page === "ssh") {
    return filterMachine ? `#ssh/${encodeURIComponent(filterMachine)}` : "#ssh";
  }
  return window.location.pathname + window.location.search;
}

function routeKeyFor(page: ActivePage, filterMachine: string | null): string {
  return page === "ssh" && filterMachine ? `ssh:${filterMachine}` : page;
}

function parseCardKey(key: string, isHub: boolean): IParsedCardKey {
  if (!isHub) {
    return { machine: null, providerId: key };
  }
  const separator = key.indexOf("--");
  if (separator < 0) {
    return { machine: null, providerId: key };
  }
  return { machine: key.slice(0, separator), providerId: key.slice(separator + 2) };
}

function DashboardAppContent({ initialIsHub }: IDashboardAppProps): ReactElement {
  const isHub = initialIsHub ?? document.body.dataset.mode === "hub";
  const initialRoute = parseRouteFromHash(window.location.hash);
  const [version, setVersion] = useState("");
  const [isLoaded, setIsLoaded] = useState(false);
  const [loadError, setLoadError] = useState("");
  const [isGated, setIsGated] = useState(false);
  const [gateError, setGateError] = useState("");
  const [isBooted, setIsBooted] = useState(false);
  const [activePage, setActivePage] = useState<ActivePage>(initialRoute.page);
  const [sshFilterMachine, setSshFilterMachine] = useState<string | null>(initialRoute.sshFilterMachine);
  const scrollPositionsRef = useRef<Record<string, number>>({});

  const [providerQuery, setProviderQuery] = useState("");
  const [machineCards, setMachineCards] = useState<IProviderCard[]>([]);
  const [isLocalSshEnabled, setIsLocalSshEnabled] = useState(false);
  const [machines, setMachines] = useState<IMachineView[]>([]);
  const [hasCodexFleet, setHasCodexFleet] = useState(false);

  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [selectedMachine, setSelectedMachine] = useState<string | null>(null);
  const [selectedProvider, setSelectedProvider] = useState<string | null>(null);
  const [uiStates, setUiStates] = useState<Record<string, ICardUiState>>({});
  const pendingSwitches = useRef(new Map<string, IPendingSwitch>());
  const [signInQueue, setSignInQueue] = useState<ISignInQueue | null>(null);

  const [isCheckingAll, setIsCheckingAll] = useState(false);
  const [isUpgradesOpen, setIsUpgradesOpen] = useState(false);
  const [isFleetCodexOpen, setIsFleetCodexOpen] = useState(false);
  const [fleetSyncState, setFleetSyncState] = useState<IFleetSyncModalState>({
    isOpen: false,
    providerId: null,
    preferredSource: null,
  });

  const [sshInventory, setSshInventory] = useState<ISshInventory | null>(null);
  const [isSshLoading, setIsSshLoading] = useState(false);
  const [sshError, setSshError] = useState("");
  const [inlineUnlockKey, setInlineUnlockKey] = useState<ISshKeyEntry | null>(null);

  const [nowMs, setNowMs] = useState(() => Date.now());
  const isCheckAllPendingRef = useRef(false);

  useEffect(() => {
    document.title = isHub ? "agent-auth hub" : "agent-auth dashboard";
  }, [isHub]);

  useEffect(() => {
    const fastTimer = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(fastTimer);
  }, []);

  useEffect(() => {
    function handlePopState(): void {
      const next = parseRouteFromHash(window.location.hash);
      setActivePage(next.page);
      setSshFilterMachine(next.sshFilterMachine);
      const savedY = scrollPositionsRef.current[routeKeyFor(next.page, next.sshFilterMachine)] ?? 0;
      window.requestAnimationFrame(() => window.scrollTo(0, savedY));
    }
    window.addEventListener("popstate", handlePopState);
    return () => window.removeEventListener("popstate", handlePopState);
  }, []);

  const navigateTo = useCallback(
    (nextPage: ActivePage, nextFilter: string | null): void => {
      scrollPositionsRef.current[routeKeyFor(activePage, sshFilterMachine)] = window.scrollY;
      setActivePage(nextPage);
      setSshFilterMachine(nextFilter);
      const targetUrl = hashForRoute(nextPage, nextFilter);
      const currentUrl = window.location.hash || window.location.pathname + window.location.search;
      if (targetUrl !== currentUrl) {
        window.history.pushState({ page: nextPage, sshFilterMachine: nextFilter }, "", targetUrl);
      }
      window.scrollTo(0, 0);
    },
    [activePage, sshFilterMachine],
  );

  const handleUnauthorized = useCallback((): void => {
    setIsGated(true);
    setActivePage("main");
  }, []);

  const updateCardUi = useCallback((key: string, updater: CardUiUpdater): void => {
    setUiStates((current) => ({
      ...current,
      [key]: updater(current[key] ?? DEFAULT_CARD_UI_STATE),
    }));
  }, []);

  const findCard = useCallback(
    (key: string): IProviderCard | null => {
      const { machine, providerId } = parseCardKey(key, isHub);
      if (!isHub) {
        return machineCards.find((card) => card.descriptor.id === providerId) ?? null;
      }
      const host = machines.find((item) => item.name === machine);
      return host?.providers.find((card) => card.descriptor.id === providerId) ?? null;
    },
    [isHub, machineCards, machines],
  );

  const updatedNotices = Object.entries(uiStates).flatMap(([key, state]) => {
    if (!state.switchNotice) {
      return [];
    }
    const check = findCard(key)?.check;
    const switchNotice = check ? switchNoticeAfterCheck(state.switchNotice, check) : null;
    return switchNotice === state.switchNotice ? [] : [[key, { ...state, switchNotice }]];
  });
  if (updatedNotices.length > 0) {
    setUiStates({ ...uiStates, ...Object.fromEntries(updatedNotices) });
  }

  const observeSwitchChecks = useCallback((cards: IProviderCard[], machine: string | null = null): void => {
    for (const card of cards) {
      const pending = pendingSwitches.current.get(cardKeyFor(machine, card.descriptor.id));
      if (pending && pending.observedChecks.size < 3) {
        pending.observedChecks.add(card.check.checked_at);
      }
    }
  }, []);

  const putMachineCard = useCallback(
    (nextCard: IProviderCard): void => {
      observeSwitchChecks([nextCard]);
      setMachineCards((current) => {
        const exists = current.some((card) => card.descriptor.id === nextCard.descriptor.id);
        if (!exists) {
          return [...current, nextCard];
        }
        return current.map((card) => (card.descriptor.id === nextCard.descriptor.id ? nextCard : card));
      });
    },
    [observeSwitchChecks],
  );

  const putHubMachine = useCallback(
    (nextMachine: IMachineView): void => {
      observeSwitchChecks(nextMachine.providers, nextMachine.name);
      setMachines((current) => {
        const exists = current.some((machine) => machine.name === nextMachine.name);
        if (!exists) {
          return [...current, nextMachine];
        }
        return current.map((machine) => (machine.name === nextMachine.name ? nextMachine : machine));
      });
    },
    [observeSwitchChecks],
  );

  const loadSnapshot = useCallback(
    async (includeCards = true): Promise<void> => {
      try {
        if (isHub) {
          const snapshot = await fetchHubSnapshot(handleUnauthorized);
          setVersion(snapshot.hub.version);
          setHasCodexFleet(snapshot.hub.codex_fleet);
          if (includeCards) {
            for (const machine of snapshot.machines) {
              observeSwitchChecks(machine.providers, machine.name);
            }
            setMachines(snapshot.machines);
          }
        } else {
          const snapshot = await fetchDashboardSnapshot(handleUnauthorized);
          setVersion(snapshot.dashboard.version);
          setIsLocalSshEnabled(snapshot.dashboard.ssh_enabled);
          if (includeCards) {
            observeSwitchChecks(snapshot.providers);
            setMachineCards(snapshot.providers);
          }
        }
        setLoadError("");
        setIsLoaded(true);
        setIsGated(false);
      } catch (error) {
        if (error instanceof DashboardApiError && error.status === 401) {
          return;
        }
        setLoadError(error instanceof Error ? error.message : "Failed to load dashboard.");
        setIsLoaded(true);
      }
    },
    [isHub, handleUnauthorized, observeSwitchChecks],
  );

  const { state: streamState, retry: retryStream } = useReconnectingStream({
    url: isBooted && !isGated ? "/api/events" : null,
    connect: (url) => {
      const source = new EventSource(url);
      source.addEventListener("error", () => {
        for (const pending of pendingSwitches.current.values()) {
          pending.isStreamInterrupted = true;
        }
      });
      return source;
    },
    events: {
      provider: (event) => putMachineCard(JSON.parse(event.data as string) as IProviderCard),
      machine: (event) => putHubMachine(JSON.parse(event.data as string) as IMachineView),
    },
    onOpen: ({ isReconnect }) => {
      if (isReconnect) {
        // The stream sends the current cards before its live updates.
        void loadSnapshot(false);
      }
    },
  });

  const boot = useCallback(async (): Promise<void> => {
    const hashToken = extractAccessToken(window.location.hash);
    if (hashToken) {
      window.history.replaceState(null, "", window.location.pathname + window.location.search);
      try {
        await exchangeAccessToken(hashToken);
      } catch (error) {
        if (error instanceof DashboardApiError && error.status === 401) {
          handleUnauthorized();
          setGateError("That link didn't work. It may be from an earlier run of the dashboard.");
          return;
        }
        handleUnauthorized();
        setGateError(error instanceof Error ? error.message : "Access token exchange failed.");
        return;
      }
    }
    if (window.location.hash === "#tokens") {
      setActivePage("tokens");
    }
    await loadSnapshot();
  }, [handleUnauthorized, loadSnapshot]);

  useEffect(() => {
    let isCancelled = false;
    async function runBoot(): Promise<void> {
      await boot();
      if (!isCancelled) {
        setIsBooted(true);
      }
    }
    void runBoot();
    return () => {
      isCancelled = true;
    };
  }, [boot]);

  const { ids: providerIds, total: providerCount } = filterProviders(
    (isHub ? machines.flatMap((machine) => machine.providers) : machineCards).map((card) => card.descriptor),
    providerQuery,
    isHub,
  );
  const hasNoMatches = providerCount > 0 && providerIds.length === 0;
  const isVisible = (card: IProviderCard): boolean =>
    card.descriptor.available && providerIds.includes(card.descriptor.id);
  const compareProviders = (left: IProviderCard, right: IProviderCard): number =>
    providerIds.indexOf(left.descriptor.id) - providerIds.indexOf(right.descriptor.id);

  // Derive effective selection in hub mode without synchronous setState in effects.
  const sortedHubMachines = isHub
    ? [...machines].sort(
        (left, right) => compareAlpha(hostLabelFor(left), hostLabelFor(right)) || compareAlpha(left.name, right.name),
      )
    : [];

  let effectiveSelectedProvider = selectedProvider;
  let effectiveSelectedMachine = selectedMachine;
  let effectiveSelectedKey = selectedKey;

  if (isHub && sortedHubMachines.length > 0) {
    if (effectiveSelectedProvider && !providerIds.includes(effectiveSelectedProvider)) {
      effectiveSelectedProvider = providerQuery.trim() ? (providerIds[0] ?? null) : null;
    }

    if (!effectiveSelectedProvider) {
      const hasValidMachine =
        effectiveSelectedMachine !== null &&
        sortedHubMachines.some((machine) => machine.name === effectiveSelectedMachine);
      const hasValidKey = (() => {
        if (!hasValidMachine || !effectiveSelectedKey || !effectiveSelectedMachine) {
          return false;
        }
        const host = sortedHubMachines.find((machine) => machine.name === effectiveSelectedMachine);
        const prefix = `${effectiveSelectedMachine}--`;
        const pid = effectiveSelectedKey.startsWith(prefix) ? effectiveSelectedKey.slice(prefix.length) : "";
        return Boolean(host?.providers.some((card) => card.descriptor.id === pid && isVisible(card)));
      })();

      if (!hasValidMachine || (effectiveSelectedKey !== null && !hasValidKey)) {
        const attentionCells: IAttentionCell[] = [];
        for (const machine of sortedHubMachines) {
          if (machine.state !== "online") {
            continue;
          }
          for (const card of machine.providers) {
            if (isVisible(card) && cellSummaryFor(card, true).hasTrouble) {
              attentionCells.push({
                machine: machine.name,
                pid: card.descriptor.id,
                hostLabel: hostLabelFor(machine),
              });
            }
          }
        }
        attentionCells.sort(
          (left, right) =>
            providerIds.indexOf(left.pid) - providerIds.indexOf(right.pid) ||
            compareAlpha(left.hostLabel, right.hostLabel) ||
            compareAlpha(left.machine, right.machine),
        );
        const firstAttention = attentionCells[0];
        if (firstAttention) {
          effectiveSelectedMachine = firstAttention.machine;
          effectiveSelectedKey = cardKeyFor(firstAttention.machine, firstAttention.pid);
        } else {
          const firstHost =
            sortedHubMachines.find((machine) => machine.providers.some(isVisible)) ?? sortedHubMachines[0];
          if (firstHost) {
            effectiveSelectedMachine = firstHost.name;
            const firstProvider = firstHost.providers.filter(isVisible).sort(compareProviders)[0];
            effectiveSelectedKey = firstProvider ? cardKeyFor(firstHost.name, firstProvider.descriptor.id) : null;
          }
        }
      }
    }
  }

  // Load the inline SSH summary only for a selected host or the local machine.
  const activeSshTarget: IActiveSshTarget = isHub
    ? (() => {
        if (hasNoMatches || effectiveSelectedProvider || !effectiveSelectedMachine) {
          return { shouldFetch: false, apiMachine: null };
        }
        const host = machines.find((item) => item.name === effectiveSelectedMachine);
        return {
          shouldFetch: canShowHostSsh(host, effectiveSelectedKey),
          apiMachine: host?.name ?? null,
        };
      })()
    : { shouldFetch: isLocalSshEnabled, apiMachine: null };

  async function refreshInlineSsh(): Promise<void> {
    if (!activeSshTarget.shouldFetch) {
      return;
    }
    try {
      const inv = await postSshList(activeSshTarget.apiMachine, handleUnauthorized);
      setSshInventory(inv);
      setSshError("");
    } catch (error) {
      setSshError(error instanceof Error ? error.message : "Failed to load SSH keys");
    } finally {
      setIsSshLoading(false);
    }
  }

  useEffect(() => {
    if (!(activePage === "main" && !isGated && isLoaded && activeSshTarget.shouldFetch)) {
      return;
    }
    let isCancelled = false;
    async function run(): Promise<void> {
      try {
        const inv = await postSshList(activeSshTarget.apiMachine, handleUnauthorized);
        if (!isCancelled) {
          setSshInventory(inv);
          setSshError("");
        }
      } catch (error) {
        if (!isCancelled) {
          setSshError(error instanceof Error ? error.message : "Failed to load SSH keys");
        }
      } finally {
        if (!isCancelled) {
          setIsSshLoading(false);
        }
      }
    }
    void run();
    return () => {
      isCancelled = true;
    };
  }, [activePage, isGated, isLoaded, activeSshTarget.shouldFetch, activeSshTarget.apiMachine, handleUnauthorized]);

  const anyCardChecking = isHub
    ? machines.some(
        (machine) =>
          machine.state === "online" &&
          machine.providers.some((card) => card.descriptor.available && card.check.state === "checking"),
      )
    : machineCards.some((card) => card.descriptor.available && card.check.state === "checking");

  useEffect(() => {
    if (isCheckAllPendingRef.current && !anyCardChecking && !isCheckingAll) {
      isCheckAllPendingRef.current = false;
      toast.success(isHub ? "All online machines checked." : "All providers checked.");
    }
  }, [anyCardChecking, isCheckingAll, isHub]);

  const isCheckAllDisabled = isHub
    ? !machines.some((machine) => machine.state === "online")
    : !machineCards.some((card) => card.descriptor.available);

  async function handleCheckAll(): Promise<void> {
    setActivePage("main");
    setUiStates((current) =>
      Object.fromEntries(Object.entries(current).map(([key, state]) => [key, { ...state, switchNotice: null }])),
    );
    setIsCheckingAll(true);
    isCheckAllPendingRef.current = true;
    try {
      const response = await postCheckAll(handleUnauthorized);
      if (isHub && Array.isArray(response.machines) && response.machines.length === 0) {
        isCheckAllPendingRef.current = false;
        toast.info("No online machines to check.");
      }
    } catch (error) {
      isCheckAllPendingRef.current = false;
      toast.error(error instanceof Error ? error.message : "Check failed");
    } finally {
      setIsCheckingAll(false);
    }
  }

  async function handleCardCheck(key: string): Promise<void> {
    const { machine, providerId } = parseCardKey(key, isHub);
    updateCardUi(key, (prev) => ({ ...prev, busyAction: "check", switchNotice: null }));
    try {
      const updated = await postProviderCheck(machine, providerId, handleUnauthorized);
      if (!isHub) {
        putMachineCard(updated);
      }
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Check failed");
    } finally {
      updateCardUi(key, (prev) => ({ ...prev, busyAction: null }));
    }
  }

  async function handleCardLogin(key: string, method: LoginMethod): Promise<void> {
    const { machine, providerId } = parseCardKey(key, isHub);
    updateCardUi(key, (prev) => ({ ...prev, busyAction: "login", inputValue: "", switchNotice: null }));
    try {
      const session = await postProviderLogin(machine, providerId, method, handleUnauthorized);
      const current = findCard(key);
      if (current && !isHub) {
        putMachineCard({ ...current, session });
      }
    } catch (error) {
      if (error instanceof DashboardApiError && error.status === 409 && error.session) {
        const current = findCard(key);
        if (current && !isHub) {
          putMachineCard({ ...current, session: error.session });
        }
      } else {
        toast.error(error instanceof Error ? error.message : "Sign-in failed");
      }
    } finally {
      updateCardUi(key, (prev) => ({ ...prev, busyAction: null }));
    }
  }

  async function handleSwitchAccount(key: string, account: string): Promise<void> {
    const { machine, providerId } = parseCardKey(key, isHub);
    const checkedAt = findCard(key)?.check.checked_at ?? null;
    const pending: IPendingSwitch = {
      observedChecks: new Set([checkedAt]),
      isStreamInterrupted: streamState !== "open",
    };
    pendingSwitches.current.set(key, pending);
    updateCardUi(key, (prev) => ({ ...prev, busyAction: "switch", switchNotice: null }));
    let switchNotice: ISwitchNotice | null = null;
    try {
      // The live event carries the full card, including fields outside the switch response.
      const report = await postProviderSwitch(machine, providerId, account, handleUnauthorized);
      const expected = switchReplyExpectation(report, pending.observedChecks.size, pending.isStreamInterrupted);
      if (expected) {
        const selected = accountRowsFor(report.accounts ?? []).find(
          (row) => row.account.active && row.account.id === account,
        );
        switchNotice = {
          kind: selected ? "success" : "error",
          message: selected
            ? `${displayNameFor(providerId)} switched to ${selected.name}.`
            : (report.error?.message ?? "Could not confirm the selected account."),
          accountId: account,
          checkedAt,
          expected,
        };
      }
    } catch (error) {
      switchNotice = {
        kind: "error",
        message: error instanceof Error ? error.message : "Switch failed",
        accountId: account,
        checkedAt: undefined,
        expected: null,
      };
    } finally {
      pendingSwitches.current.delete(key);
    }
    updateCardUi(key, (prev) => ({ ...prev, busyAction: null, switchNotice }));
  }

  async function handleSubmitSession(key: string): Promise<void> {
    const card = findCard(key);
    const session = card?.session;
    if (!session) {
      return;
    }
    const { machine } = parseCardKey(key, isHub);
    const input = uiStates[key]?.inputValue ?? "";
    updateCardUi(key, (prev) => ({ ...prev, busyAction: "submit" }));
    try {
      const nextSession = await postSessionSubmit(machine, session.session_id, input, handleUnauthorized);
      if (!isHub && card) {
        putMachineCard({ ...card, session: nextSession });
      }
      if (!nextSession.error) {
        updateCardUi(key, (prev) => ({ ...prev, inputValue: "" }));
      }
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Submit failed");
    } finally {
      updateCardUi(key, (prev) => ({ ...prev, busyAction: null }));
    }
  }

  async function handleCancelSession(key: string): Promise<void> {
    const card = findCard(key);
    const session = card?.session;
    if (!session) {
      return;
    }
    const { machine } = parseCardKey(key, isHub);
    updateCardUi(key, (prev) => ({ ...prev, busyAction: "cancel" }));
    try {
      const nextSession = await postSessionCancel(machine, session.session_id, handleUnauthorized);
      if (!isHub && card) {
        putMachineCard({ ...card, session: nextSession });
      }
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Cancel failed");
    } finally {
      updateCardUi(key, (prev) => ({ ...prev, busyAction: null }));
    }
  }

  async function handleDismissSession(key: string): Promise<void> {
    const card = findCard(key);
    const session = card?.session;
    if (!session) {
      return;
    }
    const { machine } = parseCardKey(key, isHub);
    updateCardUi(key, (prev) => ({ ...prev, busyAction: "dismiss" }));
    try {
      await postSessionDismiss(machine, session.session_id, handleUnauthorized);
      if (!isHub && card) {
        putMachineCard({ ...card, session: null });
      }
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Dismiss failed");
    } finally {
      updateCardUi(key, (prev) => ({ ...prev, busyAction: null }));
    }
  }

  async function handleConfirmLogout(key: string): Promise<void> {
    const card = findCard(key);
    const { machine, providerId } = parseCardKey(key, isHub);
    updateCardUi(key, (prev) => ({ ...prev, isConfirmingLogout: false, busyAction: "logout", switchNotice: null }));
    try {
      if (card?.session && !isSessionActive(card.session.status)) {
        await postSessionDismiss(machine, card.session.session_id, handleUnauthorized).catch(() => undefined);
      }
      const updated = await postProviderLogout(machine, providerId, handleUnauthorized);
      if (!isHub) {
        putMachineCard(updated);
      }
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Sign-out failed");
    } finally {
      updateCardUi(key, (prev) => ({ ...prev, busyAction: null }));
    }
  }

  function handleOpenTokens(): void {
    navigateTo(activePage === "tokens" ? "main" : "tokens", null);
  }

  const visibleMachineCards = machineCards.filter(isVisible).sort(compareProviders);
  const showProviderFilter = !isGated && isLoaded && !loadError && activePage === "main" && providerCount > 0;
  const noMatches = (
    <p className="machine-note m-0 rounded-lg border border-dashed border-border p-4 text-center text-sm text-muted-foreground">
      No providers match this filter.
    </p>
  );

  const sampleMachine = machines.find((machine) => machine.state === "online")?.name ?? machines[0]?.name ?? "NAME";

  const codexDescriptor = machines
    .flatMap((machine) => machine.providers)
    .find((card) => card.descriptor.id === "codex")?.descriptor;

  const maxWidthClass = isHub ? "max-w-[1380px]" : "max-w-[880px]";

  return (
    <div className="min-h-screen bg-background text-foreground">
      <DashboardHeader
        isHub={isHub}
        version={version}
        machineCount={machines.length}
        streamState={streamState}
        onRetryStream={retryStream}
        isGated={isGated}
        activePage={activePage}
        isCheckingAll={isCheckingAll || anyCardChecking}
        isCheckAllDisabled={isCheckAllDisabled}
        onOpenSsh={() => {
          if (activePage !== "ssh" && streamState !== "open") {
            void loadSnapshot();
          }
          navigateTo(activePage === "ssh" ? "main" : "ssh", null);
        }}
        onOpenUpgrades={() => {
          navigateTo("main", null);
          setIsUpgradesOpen(true);
        }}
        onToggleTokens={handleOpenTokens}
        onCheckAll={() => void handleCheckAll()}
      />

      <main className={`mx-auto px-4 ${showProviderFilter ? "py-3 sm:py-5" : "py-5"} ${maxWidthClass}`}>
        {showProviderFilter ? (
          <div className="mb-3">
            <ProviderFilter
              query={providerQuery}
              count={providerIds.length}
              total={providerCount}
              onQueryChange={setProviderQuery}
            />
          </div>
        ) : null}
        {isGated ? (
          <AccessGate
            isHub={isHub}
            initialError={gateError}
            onAuthenticated={() => {
              setIsGated(false);
              setGateError("");
              void boot();
            }}
          />
        ) : !isLoaded ? (
          <div className="py-6 text-xs text-muted-foreground">
            <IconText gap="md" inline={false} line="text" startEnhancer={<Spinner />}>
              Loading…
            </IconText>
          </div>
        ) : loadError ? (
          <Alert variant="destructive">
            <AlertDescription>Couldn&apos;t load the dashboard: {loadError}</AlertDescription>
          </Alert>
        ) : activePage === "tokens" ? (
          <TokensPage
            isHub={isHub}
            sampleMachine={sampleMachine}
            onBack={() => navigateTo("main", null)}
            onToastError={(message) => toast.error(message)}
            onUnauthorized={handleUnauthorized}
          />
        ) : activePage === "ssh" ? (
          <SshPage
            isHub={isHub}
            machines={machines}
            isLocalSshEnabled={isLocalSshEnabled}
            filterMachine={sshFilterMachine}
            onRefreshMachines={loadSnapshot}
            onBack={() => navigateTo("main", null)}
            onClearFilter={() => navigateTo("ssh", null)}
            onUnauthorized={handleUnauthorized}
          />
        ) : isHub && hasNoMatches ? (
          noMatches
        ) : isHub ? (
          <HubMatrix
            machines={machines}
            providerIds={providerIds}
            hasCodexFleet={hasCodexFleet}
            selectedKey={effectiveSelectedKey}
            selectedMachine={effectiveSelectedMachine}
            selectedProvider={effectiveSelectedProvider}
            uiStates={uiStates}
            signInQueue={signInQueue}
            nowMs={nowMs}
            sshInventory={sshInventory}
            isSshLoading={isSshLoading}
            sshError={sshError}
            onSelectCell={(machine, pid) => {
              setSelectedProvider(null);
              setSelectedMachine(machine);
              setSelectedKey(cardKeyFor(machine, pid));
            }}
            onSelectMachine={(machine) => {
              setSelectedProvider(null);
              setSelectedMachine(machine);
              const host = machines.find((item) => item.name === machine);
              if (canShowHostSsh(host, null)) {
                if (!activeSshTarget.shouldFetch || activeSshTarget.apiMachine !== machine) {
                  setSshInventory(null);
                  setSshError("");
                }
                setSelectedKey(null);
                return;
              }
              const firstAvail = host?.providers.filter(isVisible).sort(compareProviders)[0];
              setSelectedKey(firstAvail ? cardKeyFor(machine, firstAvail.descriptor.id) : null);
            }}
            onSelectProvider={(pid) => {
              setSelectedProvider(pid);
              setSelectedKey(null);
            }}
            onStartQueue={(pid, hosts) => {
              const first = hosts[0];
              if (!first) {
                return;
              }
              setSignInQueue({ providerId: pid, hosts, currentIndex: 0 });
              setSelectedProvider(null);
              setSelectedMachine(first);
              setSelectedKey(cardKeyFor(first, pid));
            }}
            onSkipQueue={() => {
              if (!signInQueue) {
                return;
              }
              const nextIndex = signInQueue.currentIndex + 1;
              const nextHost = signInQueue.hosts[nextIndex];
              if (nextHost) {
                setSignInQueue({ ...signInQueue, currentIndex: nextIndex });
                setSelectedProvider(null);
                setSelectedMachine(nextHost);
                setSelectedKey(cardKeyFor(nextHost, signInQueue.providerId));
              } else {
                setSignInQueue(null);
              }
            }}
            onStopQueue={() => setSignInQueue(null)}
            onToggleExpand={(key) => updateCardUi(key, (prev) => ({ ...prev, isExpanded: !prev.isExpanded }))}
            onCheck={(key) => void handleCardCheck(key)}
            onLogin={(key, method) => void handleCardLogin(key, method)}
            onOpenFleetLogin={() => setIsFleetCodexOpen(true)}
            onOpenFleetSync={(pid, preferredSource) =>
              setFleetSyncState({ isOpen: true, providerId: pid, preferredSource })
            }
            onInputChange={(key, value) => updateCardUi(key, (prev) => ({ ...prev, inputValue: value }))}
            onSubmitSession={(key) => void handleSubmitSession(key)}
            onCancelSession={(key) => void handleCancelSession(key)}
            onDismissSession={(key) => void handleDismissSession(key)}
            onRequestLogout={(key) => updateCardUi(key, (prev) => ({ ...prev, isConfirmingLogout: true }))}
            onCancelLogout={(key) => updateCardUi(key, (prev) => ({ ...prev, isConfirmingLogout: false }))}
            onConfirmLogout={(key) => void handleConfirmLogout(key)}
            onSwitchAccount={(key, account) => void handleSwitchAccount(key, account)}
            onRefreshSsh={() => void refreshInlineSsh()}
            onManageSsh={() => navigateTo("ssh", effectiveSelectedMachine)}
            onUnlockSshKey={(entry) => setInlineUnlockKey(entry)}
            onUnloadSshKey={(entry) => {
              void postSshRemove(activeSshTarget.apiMachine, entry.fingerprint, handleUnauthorized)
                .then(() => refreshInlineSsh())
                .catch((error: unknown) => {
                  toast.error(error instanceof Error ? error.message : "Unload failed");
                });
            }}
          />
        ) : (
          <div className="flex flex-col gap-3">
            {machineCards.length === 0 ? (
              <Card>
                <CardHeader>
                  <CardTitle>No providers enabled</CardTitle>
                </CardHeader>
                <CardContent>
                  <div className="machine-note flex flex-col gap-2 text-xs text-muted-foreground">
                    <p className="m-0">
                      Save a provider selection in{" "}
                      <code className="rounded bg-muted px-1 py-0.5">~/.config/agent-auth/config.toml</code> (or{" "}
                      <code className="rounded bg-muted px-1 py-0.5">$XDG_CONFIG_HOME/agent-auth/config.toml</code>) or
                      pass <code className="rounded bg-muted px-1 py-0.5 whitespace-nowrap">--config</code>:
                    </p>
                    <pre className="m-0 rounded-md bg-muted p-3 text-xs text-foreground">
                      {`[dashboard]\nproviders = ["codex", "claude", "gh"]`}
                    </pre>
                  </div>
                </CardContent>
              </Card>
            ) : hasNoMatches ? (
              noMatches
            ) : providerCount === 0 ? (
              <p className="machine-note rounded-lg border border-dashed border-border p-4 text-xs text-muted-foreground">
                None of the enabled CLIs are installed on this machine.
              </p>
            ) : (
              <div className="overflow-hidden rounded-lg border border-border bg-card">
                {visibleMachineCards.map((card) => {
                  const key = card.descriptor.id;
                  return (
                    <ProviderCard
                      key={key}
                      card={card}
                      machine={null}
                      isHub={false}
                      isOnline={true}
                      hasCodexFleet={false}
                      hasSyncTargets={false}
                      uiState={uiStates[key] ?? DEFAULT_CARD_UI_STATE}
                      nowMs={nowMs}
                      onToggleExpand={(targetKey) =>
                        updateCardUi(targetKey, (prev) => ({ ...prev, isExpanded: !prev.isExpanded }))
                      }
                      onCheck={(targetKey) => void handleCardCheck(targetKey)}
                      onLogin={(targetKey, method) => void handleCardLogin(targetKey, method)}
                      onOpenFleetLogin={() => undefined}
                      onOpenFleetSync={() => undefined}
                      onInputChange={(targetKey, value) =>
                        updateCardUi(targetKey, (prev) => ({ ...prev, inputValue: value }))
                      }
                      onSubmitSession={(targetKey) => void handleSubmitSession(targetKey)}
                      onCancelSession={(targetKey) => void handleCancelSession(targetKey)}
                      onDismissSession={(targetKey) => void handleDismissSession(targetKey)}
                      onRequestLogout={(targetKey) =>
                        updateCardUi(targetKey, (prev) => ({ ...prev, isConfirmingLogout: true }))
                      }
                      onCancelLogout={(targetKey) =>
                        updateCardUi(targetKey, (prev) => ({ ...prev, isConfirmingLogout: false }))
                      }
                      onConfirmLogout={(targetKey) => void handleConfirmLogout(targetKey)}
                      onSwitchAccount={(targetKey, account) => void handleSwitchAccount(targetKey, account)}
                    />
                  );
                })}
              </div>
            )}

            {isLocalSshEnabled ? (
              <SshSummary
                isHub={false}
                inventory={sshInventory}
                isLoading={isSshLoading}
                errorMessage={sshError}
                onRefresh={() => void refreshInlineSsh()}
                onManage={() => navigateTo("ssh", null)}
                onUnlockKey={(entry) => setInlineUnlockKey(entry)}
                onUnloadKey={(entry) => {
                  void postSshRemove(null, entry.fingerprint, handleUnauthorized)
                    .then(() => refreshInlineSsh())
                    .catch((error: unknown) => {
                      toast.error(error instanceof Error ? error.message : "Unload failed");
                    });
                }}
              />
            ) : null}
          </div>
        )}
      </main>

      {isHub ? (
        <>
          <UpgradesDialog
            isOpen={isUpgradesOpen}
            machines={machines}
            onClose={() => setIsUpgradesOpen(false)}
            onUnauthorized={handleUnauthorized}
          />
          {isFleetCodexOpen ? (
            <FleetCodexDialog
              isOpen={true}
              machines={machines}
              fallbackMachine={effectiveSelectedMachine}
              supportedMethods={codexDescriptor?.supported_methods ?? ["device", "oauth"]}
              defaultMethod={codexDescriptor?.default_method ?? "device"}
              onClose={() => setIsFleetCodexOpen(false)}
              onSingleMachineLogin={(machine: string, method: AuthMethod) => {
                void handleCardLogin(cardKeyFor(machine, "codex"), method);
              }}
              onUnauthorized={handleUnauthorized}
            />
          ) : null}
          {fleetSyncState.isOpen ? (
            <FleetSyncDialog
              key={`${fleetSyncState.providerId ?? ""}-${fleetSyncState.preferredSource ?? ""}`}
              isOpen={true}
              providerId={fleetSyncState.providerId}
              preferredSource={fleetSyncState.preferredSource}
              machines={machines}
              onClose={() => setFleetSyncState({ isOpen: false, providerId: null, preferredSource: null })}
              onCheckAll={() => void handleCheckAll()}
              onUnauthorized={handleUnauthorized}
            />
          ) : null}
        </>
      ) : null}

      {inlineUnlockKey ? (
        <SshUnlockDialog
          key={inlineUnlockKey.fingerprint}
          isOpen={true}
          isHub={isHub}
          title={inlineUnlockKey.name || inlineUnlockKey.file || inlineUnlockKey.algorithm}
          fingerprint={inlineUnlockKey.fingerprint}
          rows={[
            {
              machine: activeSshTarget.apiMachine ?? "local",
              hostLabel: activeSshTarget.apiMachine
                ? hostLabelFor(
                    machines.find((item) => item.name === activeSshTarget.apiMachine) ?? {
                      ssh_enabled: true,
                      name: activeSshTarget.apiMachine,
                      display_name: null,
                      state: "online",
                      since: null,
                      version: null,
                      providers: [],
                    },
                  )
                : "This machine",
              available: Boolean(sshInventory?.available),
              loaded: inlineUnlockKey.loaded,
              requested: inlineUnlockKey.requested,
              file: inlineUnlockKey.file,
              name: inlineUnlockKey.name,
            },
          ]}
          onClose={() => setInlineUnlockKey(null)}
          onUnlocked={() => void refreshInlineSsh()}
          onUnauthorized={handleUnauthorized}
        />
      ) : null}

      <ToastToaster />
    </div>
  );
}

export function DashboardApp({ initialIsHub }: IDashboardAppProps): ReactElement {
  return (
    <div data-testid="DashboardApp">
      <ThemeProvider defaultTheme="system">
        <TooltipProvider>
          <DensityProvider density="comfortable" touchOnMobile>
            <DashboardAppContent initialIsHub={initialIsHub} />
          </DensityProvider>
        </TooltipProvider>
      </ThemeProvider>
    </div>
  );
}
