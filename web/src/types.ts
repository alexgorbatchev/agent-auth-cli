export type AuthMethod = "device" | "oauth" | "pairing" | "api_key";

export type LoginMethod = AuthMethod | "auto";

export type CheckState = "idle" | "checking";

export type ProviderReportStatus = "authenticated" | "unauthenticated" | "error";

export type SessionStatus =
  | "starting"
  | "awaiting_input"
  | "exchanging"
  | "authenticated"
  | "failed"
  | "expired"
  | "cancelled";

export type ExpectedInputKind = "none" | "code" | "code_or_url" | "callback_url_optional" | "secret";

export type SyncMode = "none" | "portable" | "lease";

export type MachineConnectionState = "waiting" | "online" | "offline";

export type CellStatusKind = "ok" | "warn" | "bad" | "busy" | "offline";

export type ActivePage = "main" | "tokens" | "ssh";

export interface IErrorDetail {
  code?: string;
  message: string;
  hint?: string | null;
}

export interface IAccountIdentity {
  value: string;
}

export interface IAccountInfo {
  identity?: IAccountIdentity | null;
  profile?: string | null;
  login?: string | null;
  host?: string | null;
  email?: string | null;
  plan?: string | null;
  auth_method?: string | null;
  credential_type?: string;
  workspace?: string | null;
}

export interface IProviderAccount {
  id: string;
  account: IAccountInfo;
  active: boolean;
}

export interface IProviderStatusReport {
  status: ProviderReportStatus;
  account?: IAccountInfo | null;
  accounts?: IProviderAccount[];
  error?: IErrorDetail | null;
}

export interface IProviderSwitchReport extends IProviderStatusReport {
  checked_at?: string | null;
}

export interface IProviderCheckState {
  state: CheckState;
  checked_at: string | null;
  report: IProviderStatusReport | null;
}

export interface IExpectedInput {
  kind: ExpectedInputKind;
  required: boolean;
  prompt: string;
}

export interface ISessionSnapshot {
  session_id: string;
  method: AuthMethod;
  status: SessionStatus;
  auth_url: string | null;
  user_code: string | null;
  expected_input: IExpectedInput | null;
  account: IAccountInfo | null;
  target_account?: string | null;
  expires_at: string;
  error: IErrorDetail | null;
}

export interface ILogoutState {
  state: "idle" | "running";
  error: IErrorDetail | null;
}

export interface IProviderDescriptor {
  id: string;
  aliases?: string[];
  available: boolean;
  default_method: AuthMethod;
  supported_methods: AuthMethod[];
  supports_logout: boolean;
  supports_accounts?: boolean;
  supports_account_switch?: boolean;
}

export interface IProviderCard {
  descriptor: IProviderDescriptor;
  check: IProviderCheckState;
  session: ISessionSnapshot | null;
  logout: ILogoutState;
  fleet_capable: boolean;
  fleet_managed: boolean;
  sync_mode: SyncMode;
}

export interface IDashboardMeta {
  ssh_enabled: boolean;
  version: string;
}

export interface IDashboardSnapshot {
  dashboard: IDashboardMeta;
  providers: IProviderCard[];
}

export interface IHubMeta {
  codex_fleet: boolean;
  version: string;
}

export interface IMachineView {
  ssh_enabled: boolean;
  name: string;
  display_name: string | null;
  state: MachineConnectionState;
  since: string | null;
  version: string | null;
  providers: IProviderCard[];
}

export interface IHubSnapshot {
  hub: IHubMeta;
  machines: IMachineView[];
}

export interface ICardUiState {
  isExpanded: boolean;
  isConfirmingLogout: boolean;
  busyAction: "check" | "login" | "submit" | "cancel" | "dismiss" | "logout" | "switch" | null;
  switchNotice: ISwitchNotice | null;
  inputValue: string;
  selectedMethod: AuthMethod | null;
}

export interface ISwitchNotice {
  kind: "success" | "error";
  message: string;
  accountId: string;
  checkedAt: string | null | undefined;
  expected: { checkedAt: string } | { result: string } | null;
}

export interface ISignInQueue {
  providerId: string;
  hosts: string[];
  currentIndex: number;
}

export interface ICellSummary {
  kind: CellStatusKind;
  label: string;
  hasTrouble: boolean;
}

export interface ICliTokenEntry {
  id: string;
  name: string;
  expires_at: number;
  group: string | null;
  upgrades: boolean;
}

export interface ICliTokenGroup {
  id: string;
  machines: string[];
}

export interface ITokenListResponse {
  tokens: ICliTokenEntry[];
  groups: ICliTokenGroup[];
}

export interface ITokenCreateResponse {
  token: string;
}

export interface IUpgradeHubStatus {
  installed: string;
  target: string | null;
  status: string;
}

export interface IUpgradeMachineStatus {
  name: string;
  installed: string | null;
  target: string | null;
  policy: string;
  status: string;
}

export interface IUpgradePlan {
  latest: string | null;
  ready: boolean;
  hub: IUpgradeHubStatus;
  machines: IUpgradeMachineStatus[];
}

export interface IFleetCodexJob {
  id: string;
  status: "starting" | "awaiting_input" | "verifying" | "complete" | "cancelled" | "failed";
  machines: Record<string, string>;
  auth_url: string | null;
  user_code: string | null;
}

export interface IFleetSyncResultEntry {
  status: "synced" | "failed";
  error?: string;
  confirmation_pending?: boolean;
  recovery_command?: string;
}

export interface IFleetSyncResponse {
  mode: "portable" | "lease";
  results: Record<string, IFleetSyncResultEntry>;
}

export interface ISshKeyEntry {
  fingerprint: string;
  algorithm: string;
  file: string | null;
  loaded: boolean;
  name: string | null;
  requested: boolean;
}

export interface ISshInventory {
  available: boolean;
  socket: string;
  keys: ISshKeyEntry[];
}

export interface ISshChallengeResponse {
  id: string;
  recipient: string;
  signature: string;
}

export interface ISshSealedEnvelope {
  id: string;
  sender: string;
  ciphertext: string;
}

export interface ISshMachineKeyRow {
  machine: string;
  hostLabel: string;
  available: boolean;
  loaded: boolean;
  requested: boolean;
  file: string | null;
  name: string | null;
}

export interface ISshKeyGroup {
  fingerprint: string;
  algorithm: string;
  displayName: string;
  rows: ISshMachineKeyRow[];
  hasEligibleUnlock: boolean;
}

export interface IAccountFact {
  label: string;
  value: string;
}

export type VoidCallback = () => void;

export type StringCallback = (value: string) => void;

export type StringPairCallback = (first: string, second: string) => void;

export interface IApiRequestOptions {
  method?: "GET" | "POST";
  body?: Record<string, unknown>;
}

export interface ICheckAllResponse {
  machines?: string[];
}

export interface ICreateTokenRequest {
  name: string;
  days: number;
  group: string | null;
  upgrades: boolean;
}

export interface IFleetSyncRequest {
  provider: string;
  source: string;
  source_account?: { login: string; host: string };
  targets: string[];
}

export interface ISshChallengeRequest {
  fingerprint: string;
  machine: string;
  seconds: number;
}

export interface ISshAddRequest {
  fingerprint: string;
  machine: string;
  seconds: number;
  sealed: ISshSealedEnvelope;
}

export interface ISealSshPassphraseParams {
  challenge: ISshChallengeResponse;
  pin: string;
  machine: string;
  fingerprint: string;
  seconds: number;
  passphrase: string;
}
