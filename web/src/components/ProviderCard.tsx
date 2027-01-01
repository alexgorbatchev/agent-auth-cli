import {
  Alert,
  AlertDescription,
  Badge,
  Button,
  ButtonLink,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  CopyButton,
  DescriptionDetails,
  DescriptionList,
  DescriptionListItem,
  DescriptionTerm,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  ErrorAlert,
  IconText,
  Input,
  RelativeTime,
  Spinner,
} from "@alexgorbatchev/shadcn";
import {
  CheckIcon,
  ChevronDownIcon,
  ChevronRightIcon,
  ExternalLinkIcon,
  LogInIcon,
  LogOutIcon,
  RefreshCwIcon,
  Share2Icon,
  XIcon,
} from "lucide-react";
import { Fragment, useLayoutEffect, useRef, useState, type FormEvent, type ReactElement } from "react";
import { INPUT_LABELS, METHOD_LABELS } from "../constants";
import {
  accountFactsFor,
  accountIdentityFor,
  accountRowsFor,
  accountSummaryFor,
  cardKeyFor,
  cellSummaryFor,
  displayNameFor,
  formatCountdown,
  isFleetSyncSource,
  isSessionActive,
  sanitizeWebUrl,
} from "../lib/format";
import type {
  AuthMethod,
  ICardUiState,
  IProviderCard,
  LoginMethod,
  StringCallback,
  StringPairCallback,
} from "../types";
import { ProviderMark } from "./ProviderMark";

const PROFILE_SETTINGS: Record<string, string | undefined> = {
  twg: "TWG_PROFILE",
  aws: "AWS_PROFILE",
  airlift: "AIRLIFT_PROFILE",
};

export type CardLoginHandler = (key: string, method: LoginMethod) => void;
export type FleetSyncOpenHandler = (providerId: string, preferredSource: string | null) => void;

export interface IProviderCardProps {
  card: IProviderCard;
  machine: string | null;
  isHub: boolean;
  isOnline: boolean;
  hasCodexFleet: boolean;
  hasSyncTargets: boolean;
  uiState: ICardUiState;
  nowMs: number;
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
}

export function ProviderCard({
  card,
  machine,
  isHub,
  isOnline,
  hasCodexFleet,
  hasSyncTargets,
  uiState,
  nowMs,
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
}: IProviderCardProps): ReactElement {
  const [uncopiedUrl, setUncopiedUrl] = useState<string | null>(null);
  const checkButton = useRef<HTMLButtonElement>(null);
  const focusedSwitchRow = useRef<HTMLElement | null>(null);
  const switchFeedbackRef = useRef<HTMLParagraphElement>(null);
  const pid = card.descriptor.id;
  const key = cardKeyFor(machine, pid);
  const providerName = displayNameFor(pid);
  const summary = cellSummaryFor(card, isOnline);
  const report = card.check.report;
  const isSignedIn = report?.status === "authenticated";
  const facts = accountFactsFor(card);
  const accountSummary = accountSummaryFor(card);
  const accounts = report?.accounts ?? [];
  const profileSetting = PROFILE_SETTINGS[pid];
  const session = card.session;
  const isActive = isSessionActive(session?.status);
  const isBusy = uiState.busyAction !== null || card.check.state === "checking" || card.logout.state === "running";
  const isControlsDisabled = (isHub && !isOnline) || isBusy;
  const switchNotice = uiState.switchNotice;
  const switchReportError =
    switchNotice?.kind === "error" && report?.error?.message === switchNotice.message ? report.error : null;
  const hasSwitchAccount =
    card.descriptor.supports_accounts && accounts.some((account) => account.id === switchNotice?.accountId);
  const switchFeedback = switchNotice ? (
    <p
      ref={switchFeedbackRef}
      aria-hidden="true"
      data-testid="ProviderCard--switch-result"
      className={`m-0 wrap-anywhere text-xs ${switchNotice.kind === "error" ? "text-destructive" : "text-muted-foreground"}`}
    >
      {switchNotice.message}
      {switchReportError?.hint ? <span className="block text-muted-foreground">{switchReportError.hint}</span> : null}
    </p>
  ) : null;
  useLayoutEffect(() => {
    if (!card.descriptor.supports_account_switch) {
      return;
    }
    function handlePointerDown(event: PointerEvent): void {
      const row = focusedSwitchRow.current;
      if (row && event.target instanceof Node && !row.contains(event.target)) {
        focusedSwitchRow.current = null;
      }
    }
    document.addEventListener("pointerdown", handlePointerDown, true);
    return () => document.removeEventListener("pointerdown", handlePointerDown, true);
  }, [card.descriptor.supports_account_switch]);
  useLayoutEffect(() => {
    const row = focusedSwitchRow.current;
    if (!row || row.isConnected || isControlsDisabled) {
      return;
    }
    focusedSwitchRow.current = null;
    if (document.activeElement === document.body) {
      checkButton.current?.focus();
    }
  }, [report, isControlsDisabled]);
  useLayoutEffect(() => {
    const anchor = hasSwitchAccount ? focusedSwitchRow.current : checkButton.current;
    const feedback = switchFeedbackRef.current;
    if (!anchor || document.activeElement !== anchor || !feedback || isControlsDisabled) {
      return;
    }
    const { top, bottom } = anchor.getBoundingClientRect();
    const headerBottom = document.querySelector("header")?.getBoundingClientRect().bottom ?? 0;
    const overflow = feedback.getBoundingClientRect().bottom + 4 - window.innerHeight;
    const distance = Math.min(overflow, top - headerBottom - 4);
    // Keep the control below the sticky header, even when a long message cannot fit in full.
    if (bottom <= window.innerHeight && distance > 0) {
      window.scrollBy({ top: Math.ceil(distance), behavior: "instant" });
    }
  }, [hasSwitchAccount, isControlsDisabled, switchNotice?.accountId, switchNotice?.message]);
  const isFleetCodexButton = isHub && hasCodexFleet && card.fleet_capable && report?.status === "unauthenticated";
  const badgeVariant =
    summary.kind === "ok"
      ? "success"
      : summary.kind === "warn"
        ? "warning"
        : summary.kind === "bad"
          ? "destructive"
          : summary.kind === "busy"
            ? "secondary"
            : "outline";

  function handleFormSubmit(event: FormEvent<HTMLFormElement>): void {
    event.preventDefault();
    onSubmitSession(key);
  }

  const orderedMethods: AuthMethod[] = [
    card.descriptor.default_method,
    ...card.descriptor.supported_methods.filter((method) => method !== card.descriptor.default_method),
  ];

  const safeAuthUrl = sanitizeWebUrl(session?.auth_url);
  const expectedInput = session?.expected_input ?? null;
  const isSecret = expectedInput?.kind === "secret";
  const isInputStepShown = Boolean(expectedInput && expectedInput.kind !== "none");
  const isInputRequired = Boolean(expectedInput?.required);
  const inputStepLabel =
    session?.method === "pairing"
      ? expectedInput?.prompt || "Enter the 8-character pairing code."
      : (expectedInput ? INPUT_LABELS[expectedInput.kind] : undefined) || expectedInput?.prompt || "Paste code";
  const inputPlaceholder = session?.method === "pairing" ? "8-character code" : isSecret ? "API key" : "Approval code";
  const isStale = isHub && !isOnline;
  // Without a sign-out command, a signed-in provider can only replace its account.
  const signInLabel = isSignedIn
    ? card.descriptor.supports_account_switch
      ? "Add account"
      : "Sign in again"
    : "Sign in";
  const expiry = session ? (
    <span className="text-xs whitespace-nowrap text-muted-foreground tabular-nums">
      Expires in {formatCountdown(session.expires_at, nowMs)}
    </span>
  ) : null;

  return (
    <section
      id={`card-${key}`}
      data-testid="ProviderCard"
      aria-labelledby={`title-${key}`}
      className={`card flex flex-col gap-3 border-b border-border bg-card last:border-b-0 ${isHub ? "px-0 py-1" : "px-4 py-3"} ${isStale ? "stale border-dashed" : ""}`}
    >
      <div className="grid grid-cols-1 items-center gap-2 md:grid-cols-[minmax(0,1fr)_auto] md:gap-3">
        <div className="grid grid-cols-[28px_minmax(0,1fr)_auto] items-start gap-x-3 sm:flex sm:items-center">
          <div className="col-start-1 row-start-1 inline-flex shrink-0">
            <ProviderMark providerId={pid} size="md" />
          </div>
          <div className="contents sm:mr-auto sm:block sm:min-w-0">
            <div className="col-start-2 row-start-1">
              {facts.length > 0 ? (
                <Collapsible open={uiState.isExpanded} onOpenChange={() => onToggleExpand(key)}>
                  <CollapsibleTrigger
                    render={
                      <button
                        type="button"
                        id={`title-${key}`}
                        data-focus="details"
                        className="disclosure inline-flex items-center gap-1 text-left text-sm leading-5 font-semibold text-foreground hover:text-primary"
                      />
                    }
                  >
                    <span>{providerName}</span>
                    <span
                      className={`inline-flex text-muted-foreground transition-transform ${uiState.isExpanded ? "rotate-90" : ""}`}
                    >
                      <ChevronRightIcon size={14} />
                    </span>
                  </CollapsibleTrigger>
                </Collapsible>
              ) : (
                <h2 id={`title-${key}`} className="m-0 text-sm leading-5 font-semibold text-foreground">
                  {providerName}
                </h2>
              )}
            </div>
            {accountSummary && !uiState.isExpanded ? (
              <div className="col-start-2 col-end-4 row-start-2 break-words text-xs text-muted-foreground sm:truncate">
                {accountSummary}
              </div>
            ) : null}
          </div>

          <div className="col-start-3 row-start-1 flex shrink-0 flex-col items-end gap-0.5 md:w-[132px] md:items-start">
            <span className={`badge ${summary.kind === "busy" ? "busy" : ""}`}>
              <Badge variant={badgeVariant}>
                {summary.kind === "busy" ? <Spinner /> : null}
                {summary.label}
              </Badge>
            </span>
            <span className="text-[11px] whitespace-nowrap text-muted-foreground">
              {card.check.checked_at ? (
                <>
                  Checked <RelativeTime value={card.check.checked_at} />
                </>
              ) : (
                "Not checked yet"
              )}
            </span>
          </div>
        </div>

        <div className={`flex flex-wrap items-center justify-end gap-2 ${isHub ? "md:flex-nowrap" : "md:w-[244px]"}`}>
          {isHub && isOnline && isFleetSyncSource(card) && hasSyncTargets && !isActive ? (
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={isControlsDisabled}
              onClick={() => onOpenFleetSync(pid, machine)}
            >
              <Share2Icon size={14} />
              {card.sync_mode === "lease" ? "Lease to fleet…" : "Sync to fleet…"}
            </Button>
          ) : null}

          <div className="slot-check *:focus-visible:outline-2 *:focus-visible:outline-offset-2 *:focus-visible:outline-solid *:focus-visible:outline-ring md:w-[92px]">
            <Button
              ref={checkButton}
              type="button"
              variant="outline"
              size="sm"
              fullWidth
              disabled={isControlsDisabled}
              loading={card.check.state === "checking" || uiState.busyAction === "check"}
              onClick={() => onCheck(key)}
            >
              <RefreshCwIcon size={14} />
              Check
            </Button>
          </div>

          {!isActive ? (
            <div className={`slot-signin ${isHub ? "" : "md:w-[144px]"}`}>
              {isSignedIn && card.descriptor.supports_logout ? (
                !uiState.isConfirmingLogout ? (
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    fullWidth
                    data-focus="logout"
                    disabled={isControlsDisabled}
                    onClick={() => onRequestLogout(key)}
                  >
                    <LogOutIcon size={14} />
                    Sign out
                  </Button>
                ) : null
              ) : isFleetCodexButton ? (
                <Button
                  type="button"
                  variant="default"
                  size="sm"
                  fullWidth
                  disabled={isControlsDisabled}
                  onClick={() => onOpenFleetLogin(pid)}
                >
                  <LogInIcon size={14} />
                  Sign in (fleet)…
                </Button>
              ) : card.descriptor.supported_methods.length > 1 ? (
                <DropdownMenu>
                  <DropdownMenuTrigger
                    render={
                      <Button
                        type="button"
                        variant={isSignedIn ? "outline" : "default"}
                        size="sm"
                        fullWidth
                        disabled={isControlsDisabled}
                        aria-label={`Sign in method for ${providerName}`}
                      />
                    }
                  >
                    <LogInIcon size={14} />
                    <span>{signInLabel}</span>
                    <ChevronDownIcon size={12} />
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end">
                    {orderedMethods.map((method) => (
                      <DropdownMenuItem key={method} onClick={() => onLogin(key, method)}>
                        {METHOD_LABELS[method] ?? method}
                      </DropdownMenuItem>
                    ))}
                  </DropdownMenuContent>
                </DropdownMenu>
              ) : (
                <Button
                  type="button"
                  variant={isSignedIn ? "outline" : "default"}
                  size="sm"
                  fullWidth
                  disabled={isControlsDisabled}
                  onClick={() => onLogin(key, card.descriptor.default_method)}
                >
                  <LogInIcon size={14} />
                  {signInLabel}
                </Button>
              )}
            </div>
          ) : null}
        </div>
      </div>

      <div role="status" className="sr-only">
        {switchNotice?.message}
        {switchReportError?.hint ? ` ${switchReportError.hint}` : null}
      </div>
      {!hasSwitchAccount && switchFeedback ? <div className="md:pl-10">{switchFeedback}</div> : null}

      {accounts.length > 0 && card.descriptor.supports_accounts ? (
        <div className="account-list flex flex-col items-start gap-1 pl-10" data-testid="ProviderCard--accounts">
          {profileSetting && !card.descriptor.supports_account_switch ? (
            <span className="text-xs text-muted-foreground">Saved profiles</span>
          ) : null}
          {accountRowsFor(accounts).map(({ account, label, detail, name, duplicate }) => (
            <Fragment key={account.id}>
              <div
                tabIndex={card.descriptor.supports_account_switch ? -1 : undefined}
                role={card.descriptor.supports_account_switch ? "group" : undefined}
                aria-label={card.descriptor.supports_account_switch ? name : undefined}
                onBlur={(event) => {
                  if (
                    focusedSwitchRow.current === event.currentTarget &&
                    event.relatedTarget &&
                    !event.currentTarget.contains(event.relatedTarget)
                  ) {
                    focusedSwitchRow.current = null;
                  }
                }}
                className={
                  card.descriptor.supports_account_switch
                    ? "flex max-w-full min-w-0 items-center gap-2 rounded-md border border-border bg-card px-2 py-1 text-xs focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
                    : "flex max-w-full min-w-0 items-center gap-2 text-xs"
                }
              >
                <div className={duplicate ? "flex min-w-0 flex-col" : "flex min-w-0 items-center gap-2"}>
                  <span className="max-w-[220px] truncate font-medium" title={label}>
                    {label}
                  </span>
                  {detail ? (
                    <span
                      className={duplicate ? "wrap-anywhere text-muted-foreground" : "truncate text-muted-foreground"}
                      title={detail}
                    >
                      {detail}
                    </span>
                  ) : null}
                </div>
                {account.active ? (
                  <Badge variant={isSignedIn ? "success" : "outline"}>Active</Badge>
                ) : card.descriptor.supports_account_switch ? (
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={isControlsDisabled}
                    aria-label={`Switch ${providerName} to ${name}`}
                    onClick={(event) => {
                      const row = event.currentTarget.parentElement;
                      if (row && event.currentTarget === document.activeElement) {
                        row.focus({ preventScroll: true });
                        focusedSwitchRow.current = row;
                      }
                      onSwitchAccount(key, account.id);
                    }}
                  >
                    {uiState.busyAction === "switch" ? <Spinner /> : null}
                    Switch
                  </Button>
                ) : null}
              </div>
              {switchNotice?.accountId === account.id ? switchFeedback : null}
            </Fragment>
          ))}
          {profileSetting && !card.descriptor.supports_account_switch ? (
            report?.account?.credential_type === "environment_token" ? (
              <p className="text-xs text-muted-foreground">This sign-in uses an environment credential.</p>
            ) : accounts.length > 1 ? (
              <p className="text-xs text-muted-foreground">
                Set {profileSetting} in the dashboard environment on the host.
              </p>
            ) : null
          ) : null}
        </div>
      ) : null}

      {facts.length > 0 ? (
        // Closed, the section has no content and must not take up a gap of the card.
        <div className="has-[>:empty]:hidden">
          <Collapsible open={uiState.isExpanded} onOpenChange={() => onToggleExpand(key)}>
            <CollapsibleContent>
              <div id={`facts-${key}`} className="facts md:pl-10">
                <DescriptionList orientation="aligned">
                  {facts.map((fact) => (
                    <DescriptionListItem key={fact.label}>
                      <DescriptionTerm>{fact.label}</DescriptionTerm>
                      <DescriptionDetails>{fact.value}</DescriptionDetails>
                    </DescriptionListItem>
                  ))}
                </DescriptionList>
              </div>
            </CollapsibleContent>
          </Collapsible>
        </div>
      ) : null}

      {report?.error && report.status !== "authenticated" && !switchReportError && uiState.busyAction !== "switch" ? (
        <div className="pl-0 md:pl-10">
          {report.status === "error" ? (
            <ErrorAlert title={report.error.message}>{report.error.hint}</ErrorAlert>
          ) : (
            <Alert>
              <AlertDescription>
                <span className="note">
                  {report.error.message}
                  {report.error.hint ? <span className="block text-muted-foreground">{report.error.hint}</span> : null}
                </span>
              </AlertDescription>
            </Alert>
          )}
        </div>
      ) : null}

      {uiState.isConfirmingLogout ? (
        <div className="panel confirm rounded-md border border-destructive/60 bg-card p-3">
          <div className="flex flex-col gap-2">
            <h3 className="m-0 text-sm font-semibold">Sign out of {providerName}?</h3>
            <p className="m-0 text-xs text-muted-foreground">
              {pid === "twg" ? "This removes the selected Atlassian profile and all its local tokens. " : ""}
              Agents on {machine ?? "this machine"} that use it will stop working until someone signs in again.
            </p>
            <div className="flex flex-wrap gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                data-focus="confirm"
                onClick={() => onCancelLogout(key)}
              >
                <XIcon size={14} />
                Keep signed in
              </Button>
              <Button
                type="button"
                variant="destructive"
                size="sm"
                disabled={isControlsDisabled}
                onClick={() => onConfirmLogout(key)}
              >
                <LogOutIcon size={14} />
                Sign out
              </Button>
            </div>
          </div>
        </div>
      ) : null}

      {card.logout.state === "running" ? (
        <div className="panel rounded-md border border-border bg-muted/40 p-3">
          <div className="text-sm font-medium">
            <IconText inline={false} gap="md" line="text" startEnhancer={<Spinner />}>
              Signing out…
            </IconText>
          </div>
        </div>
      ) : null}

      {card.logout.error ? (
        <ErrorAlert title="Sign-out failed">
          {card.logout.error.message}
          {card.logout.error.hint ? ` ${card.logout.error.hint}` : ""}
        </ErrorAlert>
      ) : null}

      {session ? (
        <div className="panel rounded-md border border-border bg-muted/40 p-3.5">
          {session.status === "starting" ? (
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="text-sm font-medium">
                <IconText inline={false} gap="md" line="text" startEnhancer={<Spinner />}>
                  <span className="flex flex-wrap items-baseline gap-x-2">
                    <span>Preparing the sign-in page…</span>
                    {expiry}
                  </span>
                </IconText>
              </div>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={isControlsDisabled}
                onClick={() => onCancelSession(key)}
              >
                <XIcon size={14} />
                Cancel
              </Button>
            </div>
          ) : null}

          {session.status === "exchanging" ? (
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-col gap-0.5">
                <div className="text-sm font-medium">
                  <IconText inline={false} gap="md" line="text" startEnhancer={<Spinner />}>
                    Finishing sign-in…
                  </IconText>
                </div>
                <p className="m-0 text-xs text-muted-foreground">This usually takes a few seconds.</p>
              </div>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={isControlsDisabled}
                onClick={() => onCancelSession(key)}
              >
                <XIcon size={14} />
                Cancel
              </Button>
            </div>
          ) : null}

          {session.status === "awaiting_input" ? (
            <div className="flex flex-col gap-3">
              {!isHub ? (
                <h3 className="m-0 text-sm font-semibold">
                  Sign in to {providerName} · {METHOD_LABELS[session.method] ?? session.method}
                </h3>
              ) : null}
              {session.target_account ? (
                <p className="m-0 text-xs text-muted-foreground">Account: {session.target_account}</p>
              ) : null}

              {pid === "fly" ? (
                <p className="m-0 text-xs text-muted-foreground">
                  Signing in to Fly.io clears saved WireGuard peers and other per-login settings on this machine.
                </p>
              ) : null}

              {session.auth_url ? (
                <div className="grid grid-cols-[22px_minmax(0,1fr)] items-start gap-2">
                  <span className="grid size-[22px] place-items-center rounded-full border border-border bg-card text-xs font-bold text-muted-foreground">
                    1
                  </span>
                  <div className="flex min-w-0 flex-col gap-2">
                    <span className="text-xs font-semibold">
                      {session.method === "pairing"
                        ? "Get a one-time pairing code"
                        : isSecret
                          ? "Create an API key in the OpenCode console"
                          : session.user_code
                            ? "Open the sign-in page"
                            : "Open the sign-in page and approve access"}
                    </span>
                    <div className="flex flex-wrap items-center gap-2">
                      {safeAuthUrl ? (
                        <ButtonLink href={safeAuthUrl} target="_blank" rel="noopener noreferrer" size="sm">
                          {isSecret ? "Open OpenCode console" : "Open sign-in page"}
                          <ExternalLinkIcon data-icon="inline-end" />
                        </ButtonLink>
                      ) : (
                        <code className="rounded bg-card px-2 py-1 text-xs break-all">{session.auth_url}</code>
                      )}
                      <CopyButton
                        value={session.auth_url}
                        label="Copy link"
                        size="sm"
                        onCopy={(isCopied) => setUncopiedUrl(isCopied ? null : session.auth_url)}
                      />
                    </div>
                    {safeAuthUrl && uncopiedUrl === session.auth_url ? (
                      <code className="rounded bg-card px-2 py-1 text-xs break-all select-all">{session.auth_url}</code>
                    ) : null}
                  </div>
                </div>
              ) : null}

              {session.user_code ? (
                <div className="grid grid-cols-[22px_minmax(0,1fr)] items-start gap-2">
                  <span className="grid size-[22px] place-items-center rounded-full border border-border bg-card text-xs font-bold text-muted-foreground">
                    2
                  </span>
                  <div className="flex min-w-0 flex-col gap-2">
                    <span className="text-xs font-semibold">
                      Enter this one-time code when asked, then approve access
                    </span>
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="code rounded-md border border-border bg-card px-3 py-1 text-lg font-semibold tracking-wider select-all">
                        {session.user_code}
                      </span>
                      <CopyButton value={session.user_code} label="Copy code" size="sm" />
                    </div>
                  </div>
                </div>
              ) : null}

              {isInputStepShown ? (
                <div className="grid grid-cols-[22px_minmax(0,1fr)] items-start gap-2">
                  <span className="grid size-[22px] place-items-center rounded-full border border-border bg-card text-xs font-bold text-muted-foreground">
                    {session.user_code ? "3" : "2"}
                  </span>
                  <div className="flex min-w-0 flex-col gap-2">
                    <span className="text-xs font-semibold">{inputStepLabel}</span>
                    <form onSubmit={handleFormSubmit} className="flex flex-wrap items-center gap-2">
                      <div className="min-w-[220px] flex-1">
                        <Input
                          type={session.method === "pairing" || isSecret ? "password" : "text"}
                          autoComplete="off"
                          data-focus="input"
                          placeholder={inputPlaceholder}
                          aria-label={inputPlaceholder}
                          aria-invalid={session.error ? true : undefined}
                          value={uiState.inputValue}
                          disabled={isControlsDisabled}
                          onValueChange={(value) => onInputChange(key, value)}
                        />
                      </div>
                      <div className="flex flex-wrap items-center gap-2">
                        <Button type="submit" disabled={isControlsDisabled || uiState.inputValue.trim().length === 0}>
                          <CheckIcon size={14} />
                          Submit
                        </Button>
                        {isInputRequired ? (
                          <Button
                            type="button"
                            variant="outline"
                            disabled={isControlsDisabled}
                            onClick={() => onCancelSession(key)}
                          >
                            <XIcon size={14} />
                            Cancel
                          </Button>
                        ) : null}
                        {isInputRequired ? expiry : null}
                      </div>
                    </form>
                    {session.error ? (
                      <p className="m-0 text-xs text-destructive">
                        {session.error.message}
                        {session.error.hint ? ` ${session.error.hint}` : ""}
                      </p>
                    ) : null}
                  </div>
                </div>
              ) : null}

              {!isInputRequired ? (
                <div className="flex flex-wrap items-center justify-between gap-2 pt-1 pl-7.5">
                  <div className="text-xs text-muted-foreground">
                    <IconText inline={false} gap="md" line="text" startEnhancer={<Spinner />}>
                      <span className="flex flex-wrap gap-x-2">
                        <span>Waiting for you to approve in the browser…</span>
                        {expiry}
                      </span>
                    </IconText>
                  </div>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={isControlsDisabled}
                    onClick={() => onCancelSession(key)}
                  >
                    <XIcon size={14} />
                    Cancel
                  </Button>
                </div>
              ) : null}
            </div>
          ) : null}

          {session.status === "authenticated" ? (
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="text-sm font-medium text-foreground">
                {accountIdentityFor(session.account)
                  ? `Signed in as ${accountIdentityFor(session.account)}`
                  : "Signed in"}
              </div>
              <Button type="button" variant="outline" size="sm" onClick={() => onDismissSession(key)}>
                <XIcon size={14} />
                Dismiss
              </Button>
            </div>
          ) : null}

          {session.status === "failed" || session.status === "expired" || session.status === "cancelled" ? (
            <div className={`flex flex-wrap justify-between gap-2 ${session.error ? "items-start" : "items-center"}`}>
              <div className="flex flex-col gap-1">
                <h3 className="m-0 text-sm font-semibold">
                  {session.status === "failed"
                    ? "Sign-in failed"
                    : session.status === "expired"
                      ? "Sign-in expired"
                      : "Sign-in cancelled"}
                </h3>
                {session.error ? (
                  <p className="m-0 text-xs text-muted-foreground">
                    {session.error.message}
                    {session.error.hint ? ` ${session.error.hint}` : ""}
                  </p>
                ) : null}
              </div>
              <Button type="button" variant="outline" size="sm" onClick={() => onDismissSession(key)}>
                <XIcon size={14} />
                Dismiss
              </Button>
            </div>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}
