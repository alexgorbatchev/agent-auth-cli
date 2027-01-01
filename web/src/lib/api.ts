import type {
  IApiRequestOptions,
  ICheckAllResponse,
  ICreateTokenRequest,
  IDashboardSnapshot,
  IErrorDetail,
  IFleetCodexJob,
  IFleetSyncRequest,
  IFleetSyncResponse,
  IHubSnapshot,
  IProviderCard,
  IProviderSwitchReport,
  ISessionSnapshot,
  ISshAddRequest,
  ISshChallengeRequest,
  ISshChallengeResponse,
  ISshInventory,
  ITokenCreateResponse,
  ITokenListResponse,
  IUpgradePlan,
  LoginMethod,
  VoidCallback,
} from "../types";

export interface IApiErrorPayload {
  error?: IErrorDetail;
  session?: ISessionSnapshot;
}

export class DashboardApiError extends Error {
  readonly status: number;
  readonly session?: ISessionSnapshot;
  readonly code?: string;

  constructor(message: string, status: number, session?: ISessionSnapshot, code?: string) {
    super(message);
    this.name = "DashboardApiError";
    this.status = status;
    this.session = session;
    this.code = code;
  }
}

export function apiBaseFor(machine: string | null): string {
  return machine ? `/api/machines/${encodeURIComponent(machine)}` : "/api";
}

export async function apiRequest<T>(
  path: string,
  options?: IApiRequestOptions,
  onUnauthorized?: VoidCallback,
): Promise<T> {
  const method = options?.method ?? "GET";
  const headers: Record<string, string> = {};
  let serializedBody: string | undefined;
  if (method === "POST") {
    headers["Content-Type"] = "application/json";
    serializedBody = JSON.stringify(options?.body ?? {});
  }
  const response = await fetch(path, {
    method,
    headers,
    body: serializedBody,
    credentials: "same-origin",
  });
  if (response.status === 401) {
    onUnauthorized?.();
    throw new DashboardApiError("Unauthorized", 401);
  }
  if (response.status === 204) {
    return undefined as T;
  }
  const raw: unknown = await response.json().catch(() => ({}));
  if (!response.ok) {
    const errorPayload = raw as IApiErrorPayload;
    const message = errorPayload.error?.message ?? `Request failed (${response.status})`;
    throw new DashboardApiError(message, response.status, errorPayload.session, errorPayload.error?.code);
  }
  return raw as T;
}

export function exchangeAccessToken(token: string): Promise<void> {
  return apiRequest<void>("/api/access", { method: "POST", body: { token } });
}

export function fetchDashboardSnapshot(onUnauthorized: VoidCallback): Promise<IDashboardSnapshot> {
  return apiRequest<IDashboardSnapshot>("/api/dashboard", undefined, onUnauthorized);
}

export function fetchHubSnapshot(onUnauthorized: VoidCallback): Promise<IHubSnapshot> {
  return apiRequest<IHubSnapshot>("/api/hub", undefined, onUnauthorized);
}

export function postCheckAll(onUnauthorized: VoidCallback): Promise<ICheckAllResponse> {
  return apiRequest<ICheckAllResponse>("/api/check", { method: "POST" }, onUnauthorized);
}

export function postProviderCheck(
  machine: string | null,
  providerId: string,
  onUnauthorized: VoidCallback,
): Promise<IProviderCard> {
  return apiRequest<IProviderCard>(
    `${apiBaseFor(machine)}/providers/${encodeURIComponent(providerId)}/check`,
    { method: "POST" },
    onUnauthorized,
  );
}

export function postProviderLogin(
  machine: string | null,
  providerId: string,
  method: LoginMethod,
  onUnauthorized: VoidCallback,
  account?: string,
): Promise<ISessionSnapshot> {
  return apiRequest<ISessionSnapshot>(
    `${apiBaseFor(machine)}/providers/${encodeURIComponent(providerId)}/login`,
    { method: "POST", body: account ? { method, account } : { method } },
    onUnauthorized,
  );
}

export function postProviderLogout(
  machine: string | null,
  providerId: string,
  onUnauthorized: VoidCallback,
  account?: string,
): Promise<IProviderCard> {
  return apiRequest<IProviderCard>(
    `${apiBaseFor(machine)}/providers/${encodeURIComponent(providerId)}/logout`,
    { method: "POST", body: account ? { account } : {} },
    onUnauthorized,
  );
}

export function postProviderSwitch(
  machine: string | null,
  providerId: string,
  account: string,
  onUnauthorized: VoidCallback,
): Promise<IProviderSwitchReport> {
  return apiRequest<IProviderSwitchReport>(
    `${apiBaseFor(machine)}/providers/${encodeURIComponent(providerId)}/switch`,
    { method: "POST", body: { account, include_checked_at: true } },
    onUnauthorized,
  );
}

export function postSessionSubmit(
  machine: string | null,
  sessionId: string,
  input: string,
  onUnauthorized: VoidCallback,
): Promise<ISessionSnapshot> {
  return apiRequest<ISessionSnapshot>(
    `${apiBaseFor(machine)}/sessions/${encodeURIComponent(sessionId)}/submit`,
    { method: "POST", body: { input } },
    onUnauthorized,
  );
}

export function postSessionCancel(
  machine: string | null,
  sessionId: string,
  onUnauthorized: VoidCallback,
): Promise<ISessionSnapshot> {
  return apiRequest<ISessionSnapshot>(
    `${apiBaseFor(machine)}/sessions/${encodeURIComponent(sessionId)}/cancel`,
    { method: "POST" },
    onUnauthorized,
  );
}

export function postSessionDismiss(
  machine: string | null,
  sessionId: string,
  onUnauthorized: VoidCallback,
): Promise<void> {
  return apiRequest<void>(
    `${apiBaseFor(machine)}/sessions/${encodeURIComponent(sessionId)}/dismiss`,
    { method: "POST" },
    onUnauthorized,
  );
}

export function fetchTokens(onUnauthorized: VoidCallback): Promise<ITokenListResponse> {
  return apiRequest<ITokenListResponse>("/api/tokens", undefined, onUnauthorized);
}

export function postCreateToken(
  body: ICreateTokenRequest,
  onUnauthorized: VoidCallback,
): Promise<ITokenCreateResponse> {
  return apiRequest<ITokenCreateResponse>("/api/tokens", { method: "POST", body: { ...body } }, onUnauthorized);
}

export function postRevokeToken(id: string, onUnauthorized: VoidCallback): Promise<void> {
  return apiRequest<void>(`/api/tokens/${encodeURIComponent(id)}/revoke`, { method: "POST" }, onUnauthorized);
}

export function fetchUpgrades(onUnauthorized: VoidCallback): Promise<IUpgradePlan> {
  return apiRequest<IUpgradePlan>("/api/upgrades", undefined, onUnauthorized);
}

export function postUpgradeApply(machine: string | undefined, onUnauthorized: VoidCallback): Promise<IUpgradePlan> {
  const body: Record<string, unknown> = machine ? { action: "apply", machine } : { action: "apply" };
  return apiRequest<IUpgradePlan>("/api/upgrades", { method: "POST", body }, onUnauthorized);
}

export function postUpgradePolicy(
  machine: string,
  policy: string,
  onUnauthorized: VoidCallback,
): Promise<IUpgradePlan> {
  return apiRequest<IUpgradePlan>(
    "/api/upgrades",
    { method: "POST", body: { action: "policy", machine, policy } },
    onUnauthorized,
  );
}

export function postFleetCodexStart(machines: string[], onUnauthorized: VoidCallback): Promise<IFleetCodexJob> {
  return apiRequest<IFleetCodexJob>("/api/fleet/codex", { method: "POST", body: { machines } }, onUnauthorized);
}

export function fetchFleetCodexJob(id: string, onUnauthorized: VoidCallback): Promise<IFleetCodexJob> {
  return apiRequest<IFleetCodexJob>(`/api/fleet/${encodeURIComponent(id)}`, undefined, onUnauthorized);
}

export function postFleetCodexCancel(id: string, onUnauthorized: VoidCallback): Promise<void> {
  return apiRequest<void>(`/api/fleet/${encodeURIComponent(id)}/cancel`, { method: "POST" }, onUnauthorized);
}

export function postFleetSync(body: IFleetSyncRequest, onUnauthorized: VoidCallback): Promise<IFleetSyncResponse> {
  return apiRequest<IFleetSyncResponse>("/api/fleet/sync", { method: "POST", body: { ...body } }, onUnauthorized);
}

export function postSshList(machine: string | null, onUnauthorized: VoidCallback): Promise<ISshInventory> {
  return apiRequest<ISshInventory>(
    `${apiBaseFor(machine)}/ssh`,
    { method: "POST", body: { action: "list" } },
    onUnauthorized,
  );
}

export function postSshName(
  machine: string | null,
  fingerprint: string,
  name: string,
  onUnauthorized: VoidCallback,
): Promise<void> {
  return apiRequest<void>(
    `${apiBaseFor(machine)}/ssh`,
    { method: "POST", body: { action: "name", fingerprint, name } },
    onUnauthorized,
  );
}

export function postSshRemove(
  machine: string | null,
  fingerprint: string,
  onUnauthorized: VoidCallback,
): Promise<void> {
  return apiRequest<void>(
    `${apiBaseFor(machine)}/ssh`,
    { method: "POST", body: { action: "remove", fingerprint } },
    onUnauthorized,
  );
}

export function postSshChallenge(
  machine: string | null,
  body: ISshChallengeRequest,
  onUnauthorized: VoidCallback,
): Promise<ISshChallengeResponse> {
  return apiRequest<ISshChallengeResponse>(
    `${apiBaseFor(machine)}/ssh`,
    { method: "POST", body: { action: "challenge", ...body } },
    onUnauthorized,
  );
}

export function postSshAdd(machine: string | null, body: ISshAddRequest, onUnauthorized: VoidCallback): Promise<void> {
  return apiRequest<void>(
    `${apiBaseFor(machine)}/ssh`,
    { method: "POST", body: { action: "add", ...body } },
    onUnauthorized,
  );
}
