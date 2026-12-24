import {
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
  CardContent,
  CardHeader,
  CardTitle,
  CopyButton,
  ErrorAlert,
  Field,
  FieldGroup,
  FieldLabel,
  Input,
  LoadState,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@alexgorbatchev/shadcn";
import { ArrowLeftIcon, PlusIcon, Trash2Icon } from "lucide-react";
import { useCallback, useEffect, useState, type FormEvent, type ReactElement } from "react";
import { TOKEN_DAY_OPTIONS } from "../constants";
import { fetchTokens, postCreateToken, postRevokeToken } from "../lib/api";
import { errorMessageFor } from "../lib/format";
import type { ICliTokenEntry, ITokenListResponse, StringCallback, VoidCallback } from "../types";

export interface ITokensPageProps {
  isHub: boolean;
  sampleMachine: string;
  onBack: VoidCallback;
  onToastError: StringCallback;
  onUnauthorized: VoidCallback;
}

function formatExpiryDate(unixSeconds: number): string {
  return new Date(unixSeconds * 1000).toISOString().slice(0, 10);
}

export function TokensPage({
  isHub,
  sampleMachine,
  onBack,
  onToastError,
  onUnauthorized,
}: ITokensPageProps): ReactElement {
  const [tokenList, setTokenList] = useState<ITokenListResponse>();
  const [loadError, setLoadError] = useState<unknown>(null);
  const [isFetching, setIsFetching] = useState(true);
  const [name, setName] = useState("");
  const [days, setDays] = useState("30");
  const [scope, setScope] = useState("control");
  const [isCreating, setIsCreating] = useState(false);
  const [createdSecret, setCreatedSecret] = useState<string | null>(null);
  const [createdCommand, setCreatedCommand] = useState<string | null>(null);
  const [uncopiedCommand, setUncopiedCommand] = useState<string | null>(null);
  const [errorMessage, setErrorMessage] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<ICliTokenEntry | null>(null);
  const [isDeleteOpen, setIsDeleteOpen] = useState(false);
  const [isDeleting, setIsDeleting] = useState(false);

  const loadTokens = useCallback(
    (): Promise<void> =>
      fetchTokens(onUnauthorized)
        .then((next) => {
          setTokenList(next);
          setLoadError(null);
        })
        .catch((error: unknown) => setLoadError(error))
        .finally(() => setIsFetching(false)),
    [onUnauthorized],
  );

  useEffect(() => {
    void loadTokens();
  }, [loadTokens]);

  function handleRetryLoad(): void {
    setIsFetching(true);
    void loadTokens();
  }

  const groups = tokenList?.groups ?? [];
  const origin = window.location.origin;
  const exampleCommand =
    scope === "upgrades"
      ? `agent-auth remote --url ${origin} --token-file ./cli-token upgrade status`
      : scope === "control"
        ? `agent-auth remote --url ${origin} --token-file ./cli-token ${isHub ? `--machine ${sampleMachine} ` : ""}status codex`
        : `agent-auth remote --url ${origin} --token-file ./cli-token receive --follow`;

  const permissionDescription =
    scope === "upgrades"
      ? "Read fleet upgrade status, change upgrade policies, and start upgrades."
      : scope === "control"
        ? "Read status, manage sign-ins and manage SSH keys where enabled on all enrolled machines."
        : "Anyone with this token can use the selected Codex account. Revocation stops renewal. Current access lasts until expiry.";

  async function handleCreate(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    const trimmed = name.trim();
    if (!trimmed) {
      return;
    }
    setIsCreating(true);
    setErrorMessage("");
    const isUpgrades = scope === "upgrades";
    const groupId = isUpgrades || scope === "control" ? null : scope;
    try {
      const created = await postCreateToken(
        { name: trimmed, days: Number(days), group: groupId, upgrades: isUpgrades },
        onUnauthorized,
      );
      setCreatedSecret(created.token);
      setCreatedCommand(exampleCommand);
      setName("");
      await loadTokens();
    } catch (error) {
      if (error instanceof Error) {
        setErrorMessage(error.message);
      }
    } finally {
      setIsCreating(false);
    }
  }

  async function handleConfirmDelete(): Promise<void> {
    if (!isDeleteOpen || !deleteTarget) {
      return;
    }
    setIsDeleting(true);
    try {
      await postRevokeToken(deleteTarget.id, onUnauthorized);
      setIsDeleteOpen(false);
      await loadTokens();
    } catch (error) {
      if (error instanceof Error) {
        onToastError(error.message);
      }
    } finally {
      setIsDeleting(false);
    }
  }

  return (
    <section
      id="tokens-page"
      data-testid="TokensPage"
      aria-label="CLI tokens"
      className="mx-auto flex max-w-2xl flex-col gap-4"
    >
      <div className="flex flex-wrap items-center gap-3">
        <Button type="button" variant="outline" size="sm" onClick={onBack}>
          <ArrowLeftIcon size={14} />
          Back
        </Button>
        <h2 className="m-0 text-lg font-semibold">CLI tokens</h2>
      </div>

      <p className="m-0 text-xs leading-relaxed text-muted-foreground">
        Create a scoped token so a terminal, script, or agent can run{" "}
        <code className="rounded bg-muted px-1.5 py-0.5 text-[11px]">agent-auth remote</code> without a browser session.
        Save the secret to a private file and pass{" "}
        <code className="rounded bg-muted px-1.5 py-0.5 text-[11px]">--token-file</code>.
      </p>

      <Card>
        <CardHeader>
          <CardTitle>Create a token</CardTitle>
        </CardHeader>
        <CardContent>
          <form onSubmit={handleCreate} className="flex flex-col gap-4">
            <FieldGroup>
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-[minmax(0,1fr)_136px]">
                <Field>
                  <FieldLabel htmlFor="token-name">Name</FieldLabel>
                  <Input
                    id="token-name"
                    required
                    maxLength={80}
                    placeholder="e.g. laptop or ci-runner"
                    value={name}
                    onValueChange={setName}
                  />
                </Field>

                <Field>
                  <FieldLabel htmlFor="token-days">Expires in</FieldLabel>
                  <Select
                    value={days}
                    items={{
                      "1": "1 day",
                      "7": "7 days",
                      "30": "30 days",
                      "90": "90 days",
                      "365": "365 days",
                    }}
                    onValueChange={(value) => {
                      if (typeof value === "string") {
                        setDays(value);
                      }
                    }}
                  >
                    <SelectTrigger id="token-days">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {TOKEN_DAY_OPTIONS.map((option) => (
                        <SelectItem key={option} value={String(option)}>
                          {option === 1 ? "1 day" : `${option} days`}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </Field>
              </div>

              <Field>
                <FieldLabel htmlFor="token-scope">Permission</FieldLabel>
                <Select
                  value={scope}
                  items={{
                    control: "Manage remote sign-ins",
                    ...(isHub ? { upgrades: "Manage fleet upgrades" } : {}),
                    ...Object.fromEntries(
                      groups.map((group) => [group.id, `Receive Codex · ${group.machines.join(", ")}`]),
                    ),
                  }}
                  onValueChange={(value) => {
                    if (typeof value === "string") {
                      setScope(value);
                    }
                  }}
                >
                  <SelectTrigger id="token-scope">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="control">Manage remote sign-ins</SelectItem>
                    {isHub ? <SelectItem value="upgrades">Manage fleet upgrades</SelectItem> : null}
                    {groups.map((group) => (
                      <SelectItem key={group.id} value={group.id}>
                        Receive Codex · {group.machines.join(", ")}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            </FieldGroup>

            <p className="m-0 text-xs text-muted-foreground">{permissionDescription}</p>

            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs text-muted-foreground">Example command</span>
                <CopyButton value={exampleCommand} size="sm" />
              </div>
              <code id="token-example" className="block rounded-md bg-muted p-3 text-xs break-words">
                {exampleCommand}
              </code>
            </div>

            {errorMessage ? <ErrorAlert title="Could not create the token">{errorMessage}</ErrorAlert> : null}

            <div>
              <Button type="submit" variant="default" loading={isCreating}>
                <PlusIcon size={14} />
                Create token
              </Button>
            </div>

            {createdSecret ? (
              <div className="flex flex-col gap-2 rounded-md border border-border bg-muted/60 p-3">
                <p className="m-0 text-xs font-semibold text-foreground">Save this token now — it appears only once.</p>
                <code className="block rounded bg-card p-2 text-xs break-all select-all">{createdSecret}</code>
                <div className="flex flex-wrap gap-2">
                  <CopyButton key={createdSecret} value={createdSecret} label="Copy token" size="sm" />
                  {createdCommand ? (
                    <CopyButton
                      key={createdCommand}
                      value={createdCommand}
                      label="Copy command"
                      size="sm"
                      onCopy={(isCopied) => setUncopiedCommand(isCopied ? null : createdCommand)}
                    />
                  ) : null}
                </div>
                {createdCommand && uncopiedCommand === createdCommand ? (
                  <code className="block rounded bg-card p-2 text-xs break-words select-all">{createdCommand}</code>
                ) : null}
              </div>
            ) : null}
          </form>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>
            <span className="inline-flex items-center gap-2">
              <span>Active tokens</span>
              {tokenList ? <Badge variant="outline">{tokenList.tokens.length}</Badge> : null}
            </span>
          </CardTitle>
        </CardHeader>
        <CardContent>
          <LoadState
            state={{ data: tokenList, error: loadError, isFetching, refetch: handleRetryLoad }}
            label="tokens"
            describeError={errorMessageFor}
          >
            {({ tokens }) =>
              tokens.length === 0 ? (
                <p className="m-0 text-xs text-muted-foreground">
                  No active tokens yet. Create one above to authorize a CLI or script.
                </p>
              ) : (
                <div className="flex flex-col divide-y divide-border">
                  {tokens.map((token) => {
                    const scopeLabel = token.upgrades
                      ? "Fleet upgrades"
                      : token.group
                        ? "Receive Codex"
                        : "Remote sign-ins";
                    return (
                      <div
                        key={token.id}
                        className="token flex flex-wrap items-center justify-between gap-2 py-2.5 first:pt-0 last:pb-0"
                      >
                        <div className="min-w-0">
                          <div className="text-xs font-semibold text-foreground">{token.name}</div>
                          <div className="text-xs text-muted-foreground">
                            {scopeLabel} · expires {formatExpiryDate(token.expires_at)}
                          </div>
                        </div>
                        <Button
                          type="button"
                          variant="destructive"
                          size="sm"
                          onClick={() => {
                            setDeleteTarget(token);
                            setIsDeleteOpen(true);
                          }}
                        >
                          <Trash2Icon size={14} />
                          Delete
                        </Button>
                      </div>
                    );
                  })}
                </div>
              )
            }
          </LoadState>
        </CardContent>
      </Card>

      <AlertDialog
        open={isDeleteOpen}
        onOpenChange={(nextOpen) => {
          if (!nextOpen) {
            setIsDeleteOpen(false);
          }
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete CLI token</AlertDialogTitle>
            <AlertDialogDescription>
              {deleteTarget
                ? `Delete token "${deleteTarget.name}"? ${
                    deleteTarget.group
                      ? "Revocation stops renewal; current Codex access lasts until expiry."
                      : "Any terminal or script using it will immediately lose access."
                  }`
                : ""}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction variant="destructive" disabled={isDeleting} onClick={() => void handleConfirmDelete()}>
              <Trash2Icon size={14} />
              Delete token
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}
