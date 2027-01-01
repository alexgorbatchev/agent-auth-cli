import type {
  ICardUiState,
  IMachineView,
  IProviderCard,
  ISshInventory,
  ISshMachineKeyRow,
  VoidCallback,
} from "../../types";

export const fixture_providerCardSignedIn: IProviderCard = {
  descriptor: {
    id: "codex",
    available: true,
    default_method: "device",
    supported_methods: ["device", "oauth"],
    supports_logout: true,
  },
  check: {
    state: "idle",
    checked_at: "2026-12-21T18:00:00Z",
    report: {
      status: "authenticated",
      account: {
        identity: { value: "dana@example.com" },
        email: "dana@example.com",
        plan: "pro",
        workspace: "Acme",
      },
      error: null,
    },
  },
  session: null,
  logout: { state: "idle", error: null },
  fleet_capable: true,
  fleet_managed: false,
  sync_mode: "none",
};

export const fixture_cardUiStateIdle: ICardUiState = {
  isExpanded: false,
  isConfirmingLogout: false,
  busyAction: null,
  switchNotice: null,
  inputValue: "",
  selectedMethod: null,
};

export const fixture_hubMachines: IMachineView[] = [
  {
    ssh_enabled: true,
    name: "workstation",
    display_name: "Desktop",
    state: "online",
    since: "2026-12-21T18:00:00Z",
    version: "2.8.0",
    providers: [fixture_providerCardSignedIn],
  },
];

export const fixture_sshInventory: ISshInventory = {
  available: true,
  socket: "/tmp/ssh-agent.sock",
  keys: [
    {
      fingerprint: "SHA256:examplefingerprint1234567890",
      algorithm: "ED25519",
      file: "id_ed25519",
      loaded: true,
      name: "Work key",
      requested: false,
    },
  ],
};

export const fixture_sshUnlockRows: ISshMachineKeyRow[] = [
  {
    machine: "workstation",
    hostLabel: "Desktop",
    available: true,
    loaded: false,
    requested: false,
    file: "id_ed25519",
    name: "Work key",
  },
];

export const fixture_noop: VoidCallback = () => undefined;
