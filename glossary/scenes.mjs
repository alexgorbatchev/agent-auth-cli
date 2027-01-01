// Made-up data for the glossary's pictures. Every name, address, code and key here is invented.
// Shapes follow web/src/types.ts; provider abilities follow src/providers.

/** The moment every picture is taken. `captures.mjs` stops the page's clock here. */
export const now = new Date("2026-03-02T10:00:00Z");
const ago = (minutes) => new Date(now.getTime() - minutes * 60_000).toISOString();
const inMinutes = (minutes) => ago(-minutes);
const version = "2.10.0";

export class NotFound extends Error {}

const abilities = {
  agy: { methods: ["oauth"], logout: true },
  amp: { methods: ["device"], accounts: true, switch: true },
  aws: { methods: ["oauth"], logout: true, sync: "lease" },
  claude: { methods: ["oauth"], logout: true, sync: "lease" },
  codex: { methods: ["device", "oauth"], logout: true },
  docker: { methods: ["device"], sync: "portable" },
  fly: { methods: ["oauth"], sync: "portable" },
  gcloud: { methods: ["oauth"] },
  gh: { methods: ["device"], sync: "lease", accounts: true, switch: true },
  "issue-tracker": { methods: ["device"] },
  npm: { methods: ["oauth"], sync: "portable" },
  remarkable: { methods: ["pairing"] },
  opencode: { methods: ["device", "api_key"], logout: true },
  twg: { methods: ["device"], logout: true },
  vercel: { methods: ["device"], sync: "lease" },
};

const accountLists = {
  gh: [
    { id: "dana", account: { login: "dana", host: "github.com", auth_method: "GitHub CLI" }, active: true },
    { id: "dana-ops", account: { login: "dana-ops", host: "github.com", auth_method: "GitHub CLI" }, active: false },
  ],
};

const accounts = {
  agy: { email: "dana@example.com", auth_method: "google_oauth" },
  claude: { email: "dana@example.com", plan: "max", workspace: "Acme", auth_method: "claudeai" },
  codex: { email: "dana@example.com", plan: "pro", workspace: "Acme", auth_method: "chatgpt" },
  gh: { login: "dana", host: "github.com", auth_method: "keyring" },
  "issue-tracker": { login: "dana", host: "github.com", auth_method: "GitHub CLI" },
  remarkable: { auth_method: "Device pairing" },
  opencode: { email: "dana@example.com", auth_method: "oauth" },
  twg: { email: "dana@example.com", auth_method: "Atlassian TWG" },
};

/** A provider row. `status` is in, out, error, or checking. */
function card(id, status = "in", extra = {}) {
  const { methods, logout = false, sync = "none", accounts: hasAccounts = false, switch: canSwitch = false } = abilities[id];
  const isSignedIn = status === "in" || status === "checking";
  return {
    descriptor: {
      id,
      available: true,
      default_method: methods[0],
      supported_methods: methods,
      supports_logout: logout,
      supports_accounts: hasAccounts,
      supports_account_switch: canSwitch,
    },
    check: {
      state: status === "checking" ? "checking" : "idle",
      checked_at: ago(4),
      report: {
        status: isSignedIn ? "authenticated" : status === "error" ? "error" : "unauthenticated",
        account: isSignedIn ? (accounts[id] ?? { email: "dana@example.com" }) : null,
        accounts: isSignedIn ? accountLists[id] : undefined,
        error: null,
      },
    },
    session: null,
    logout: { state: "idle", error: null },
    fleet_capable: id === "codex",
    fleet_managed: false,
    sync_mode: sync,
    ...extra,
  };
}

function failed(id, message, hint = null) {
  const failure = card(id, "error");
  failure.check.report.error = { message, hint };
  return failure;
}

function session(id, status, extra = {}) {
  return {
    session_id: `demo-${id}`,
    method: abilities[id].methods[0],
    status,
    auth_url: null,
    user_code: null,
    expected_input: null,
    account: null,
    expires_at: inMinutes(12.5),
    error: null,
    ...extra,
  };
}

const signIns = {
  codex: session("codex", "awaiting_input", {
    auth_url: "https://auth.openai.com/codex/device",
    user_code: "K7QF-2MXR",
    expected_input: { kind: "none", required: false, prompt: "" },
  }),
  claude: session("claude", "awaiting_input", {
    auth_url: "https://claude.ai/oauth/authorize?code=true&state=demo",
    expected_input: { kind: "code_or_url", required: true, prompt: "" },
  }),
  opencode: session("opencode", "awaiting_input", {
    method: "api_key",
    auth_url: "https://opencode.ai/console",
    expected_input: { kind: "secret", required: true, prompt: "" },
  }),
};

function machineScene(providers, { ssh = false, switchReport, ...extra } = {}) {
  return {
    isHub: false,
    async answer(method, path, body) {
      if (path === "/api/dashboard") {
        return { body: { dashboard: { ssh_enabled: ssh, version }, providers } };
      }
      if (path === "/api/tokens" && method === "GET") return { body: { tokens: [], groups: [] } };
      if (path === "/api/ssh" && body.action === "list") return { body: inventories.workstation };
      if (path === "/api/check") return { body: {} };
      if (path === "/api/providers/amp/switch" && method === "POST" && switchReport) return { body: switchReport };
      throw new NotFound(`${method} ${path} has no demo answer`);
    },
    ...extra,
  };
}

const workKey = "SHA256:DemoWorkKeyFingerprintDemoWorkKeyFingerprint";
const personalKey = "SHA256:DemoHomeKeyFingerprintDemoHomeKeyFingerprint";

function key(fingerprint, file, name, state) {
  return {
    fingerprint,
    algorithm: "ssh-ed25519",
    file,
    name,
    loaded: state === "loaded",
    requested: state === "requested",
  };
}

const inventories = {
  workstation: {
    available: true,
    socket: "/run/user/1000/ssh-agent.socket",
    keys: [key(workKey, "work", "Engineering", "loaded"), key(personalKey, "personal", "Personal", "locked")],
  },
  "build-server": {
    available: true,
    socket: "/run/user/1000/ssh-agent.socket",
    keys: [key(workKey, "work", "Engineering", "locked")],
  },
  "dev-sandbox": {
    available: true,
    socket: "/run/user/1000/ssh-agent.socket",
    keys: [key(workKey, "id_ed25519", "Engineering", "requested")],
  },
};

function machine(name, label, providers, extra = {}) {
  return {
    name,
    display_name: label,
    ssh_enabled: Object.hasOwn(inventories, name),
    state: "online",
    since: ago(180),
    version,
    providers,
    ...extra,
  };
}

const ids = ["agy", "claude", "codex", "gh", "remarkable", "twg"];
const row = (states = {}) => ids.filter((id) => states[id] !== "none").map((id) => card(id, states[id] ?? "in"));

function withGitHubAccount(providers, login) {
  const account = accountLists.gh.find((entry) => entry.id === login);
  return providers.map((provider) => {
    if (provider.descriptor.id !== "gh") return provider;
    const { report } = provider.check;
    return {
      ...provider,
      check: { ...provider.check, report: { ...report, account: account.account, accounts: [{ ...account, active: true }] } },
    };
  });
}

const fleet = [
  machine(
    "build-server",
    "Build runner",
    withGitHubAccount(row({ agy: "out", claude: "out", codex: "out", remarkable: "none", twg: "out" }), "dana"),
  ),
  machine("workstation", "Desktop", [...row(), card("issue-tracker")]),
  machine(
    "dev-sandbox",
    "Dev sandbox",
    row({ codex: "out", remarkable: "out" }).map((item) =>
      item.descriptor.id === "gh" ? failed("gh", "timed out: gh auth status") : item,
    ),
  ),
  machine("home-server", "Home server", withGitHubAccount(row({ claude: "checking", remarkable: "out" }), "dana-ops")),
  machine("travel-laptop", "Travel laptop", row(), { state: "offline", since: ago(95) }),
];

const upgrades = {
  latest: "2.11.0",
  ready: true,
  hub: { installed: version, target: "2.11.0", status: "queued" },
  machines: [
    { name: "build-server", installed: version, target: null, policy: "manual", status: "manual" },
    { name: "dev-sandbox", installed: "2.9.1", target: "2.9.1", policy: "2.9.1", status: "current" },
    { name: "travel-laptop", installed: "2.9.0", target: "2.11.0", policy: "auto", status: "offline" },
    { name: "workstation", installed: version, target: "2.11.0", policy: "auto", status: "waiting_hub" },
  ],
};

const day = 86_400;
const tokens = {
  groups: [],
  tokens: [
    { id: "t1", name: "Build runner", expires_at: now / 1000 + 30 * day, group: null, upgrades: false },
    { id: "t2", name: "Release script", expires_at: now / 1000 + 90 * day, group: null, upgrades: true },
  ],
};

const approval = {
  id: "demo-fleet",
  status: "awaiting_input",
  machines: { "build-server": "pending", "dev-sandbox": "pending" },
  auth_url: "https://auth.openai.com/codex/device",
  user_code: "K7QF-2MXR",
};

function hubScene(machines = fleet, extra = {}) {
  return {
    isHub: true,
    async answer(method, path, body) {
      const sshHost = /^\/api\/machines\/([\w-]+)\/ssh$/.exec(path)?.[1];
      if (path === "/api/hub") return { body: { hub: { codex_fleet: true, version }, machines } };
      if (sshHost && body.action === "list" && inventories[sshHost]) return { body: inventories[sshHost] };
      if (path === "/api/upgrades" && method === "GET") return { body: upgrades };
      if (path === "/api/tokens" && method === "GET") return { body: tokens };
      if (path === "/api/tokens") return { body: { token: "example-token-shown-only-once" } };
      if (path === "/api/fleet/codex" || path === "/api/fleet/demo-fleet") return { body: approval };
      if (path === "/api/fleet/sync") {
        const results = Object.fromEntries(body.targets.map((name) => [name, { status: "synced" }]));
        if (body.targets.includes("dev-sandbox")) {
          results["dev-sandbox"] = {
            status: "failed",
            confirmation_pending: body.provider === "gh",
            error: body.provider === "gh"
              ? "Delivery unconfirmed. The hub will check whether the target installed the lease."
              : "imported credentials did not verify as authenticated",
          };
        }
        if (body.provider === "gh" && body.targets.includes("home-server")) {
          results["home-server"] = {
            status: "failed",
            error: "This machine already has a GitHub fleet lease.",
            recovery_command: "GH_HOST=github.com agent-auth provider login gh --account=dana-ops",
          };
        }
        return { body: { mode: abilities[body.provider].sync, results } };
      }
      if (path === "/api/check") return { body: { machines: machines.map(({ name }) => name) } };
      throw new NotFound(`${method} ${path} has no demo answer`);
    },
    ...extra,
  };
}

const wide = Object.keys(abilities).filter((id) => id !== "amp").map((id) => card(id));
const ampChoices = card("amp");
const ampIdentity = { identity: { kind: "email", value: "dana@example.com" } };
ampChoices.check.report.account = ampIdentity;
ampChoices.check.report.accounts = [
  { id: "user-personal", account: ampIdentity, active: true },
  { id: "user-work", account: ampIdentity, active: false },
];

export const scenes = {
  "account-choices": machineScene([card("claude"), ampChoices]),
  "switch-unconfirmed": machineScene([ampChoices, card("gh")], {
    switchReport: { ...ampChoices.check.report, checked_at: ampChoices.check.checked_at },
  }),
  machine: machineScene([
    card("claude"),
    card("codex"),
    card("gh"),
    card("issue-tracker"),
    card("agy", "out"),
    card("remarkable", "out"),
    card("twg", "checking"),
  ]),
  "signed-in": machineScene([card("claude"), card("codex"), card("gh")]),
  "signed-out": machineScene([card("codex", "out"), card("gh", "out")]),
  "check-failed": machineScene([
    failed(
      "aws",
      "AWS login session exceeded the 12-hour limit (started 2026-03-01T21:00:00Z). Asynchronous AWS operations fail until you sign in again.",
      "Run `agent-auth provider login aws` (or `aws login`) to start a fresh session.",
    ),
    card("codex"),
  ]),
  "sign-in-code": machineScene([card("codex", "out", { session: signIns.codex })]),
  "sign-in-paste": machineScene([card("claude", "out", { session: signIns.claude })]),
  "sign-in-secret": machineScene([card("opencode", "out", { session: signIns.opencode })]),
  "sign-in-refused": machineScene([
    card("claude", "out", {
      session: { ...signIns.claude, error: { message: "invalid input: that code was not accepted.", hint: null } },
    }),
  ]),
  "sign-in-preparing": machineScene([card("codex", "out", { session: session("codex", "starting") })]),
  "sign-in-finishing": machineScene([card("claude", "out", { session: session("claude", "exchanging") })]),
  "sign-in-done": machineScene([
    card("codex", "in", { session: session("codex", "authenticated", { account: accounts.codex }) }),
  ]),
  "sign-in-expired": machineScene([
    card("codex", "out", {
      session: session("codex", "expired", {
        error: {
          message: "session expired: the one-time code was not approved in time.",
          hint: "Start a new login with `agent-auth provider login <name>`.",
        },
      }),
    }),
  ]),
  ssh: machineScene([card("codex")], { ssh: true }),
  "no-providers": machineScene([]),
  "not-installed": machineScene([
    { ...card("codex", "out"), descriptor: { ...card("codex").descriptor, available: false } },
  ]),
  locked: machineScene([], {
    answer: async () => ({ status: 401, body: { error: { message: "Unauthorized" } } }),
  }),
  "load-failed": machineScene([], {
    answer: async () => ({ status: 500, body: { error: { message: "io error: no space left on device" } } }),
  }),
  disconnected: machineScene([card("codex")], { isDisconnected: true }),
  hub: hubScene(),
  "hub-empty": hubScene([]),
  "hub-wide": hubScene([
    machine("workstation", "Desktop", wide),
    machine("home-server", "Home server", wide),
    machine("travel-laptop", "Travel laptop", wide, { state: "offline", since: ago(95) }),
  ]),
};
