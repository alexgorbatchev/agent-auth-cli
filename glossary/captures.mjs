// How to photograph each entry of site/entries.js. `node refresh.mjs --help` lists the commands.
import { now } from "./scenes.mjs";

const url = "http://127.0.0.1:47911";
const header = (line) => `web/src/components/DashboardHeader.tsx#${line}`;
const provider = (line) => `web/src/components/ProviderCard.tsx#${line}`;
const matrix = (line) => `web/src/components/HubMatrix.tsx#${line}`;
const ssh = (line) => `web/src/components/SshPage.tsx#${line}`;
const tokens = (line) => `web/src/components/TokensPage.tsx#${line}`;
const dashboard = (line) => `web/src/components/DashboardApp.tsx#${line}`;
const fleetSignIn = (line) => `web/src/components/FleetCodexDialog.tsx#${line}`;
const fleetSync = (line) => `web/src/components/FleetSyncDialog.tsx#${line}`;
const scene = (name, hash = "") => `/?scene=${name}${hash}`;
const button = (page, name) => page.getByRole("button", { name, exact: true });
const card = (title) => `[data-slot="card"]:has([data-slot="card-title"]:text-is("${title}"))`;
const filterBy = (query) => (page) => page.locator("#provider-filter").fill(query);

// The narrowest window that still puts a provider's status and buttons on one line.
const narrow = { width: 780, height: 800 };
const phone = { width: 390, height: 780 };
// The header is the same on every page, so only the main screens mark its parts.
const top = ["H01", "H02", "H04", "H05"];
const dialog = '[role="dialog"]';
const confirmation = '[role="alertdialog"]';

const fps = 20;

/**
 * A clip of an interaction, drawn one frame at a time on a clock of its own. A busy machine then
 * neither skips the movement nor shifts it. `steps` are pairs of a time in seconds and an action.
 */
function interaction(seconds, steps) {
  let devtools;
  return {
    seconds,
    async prepare(page) {
      // The caret blinks in real time.
      await page.addStyleTag({ content: "* { caret-color: transparent !important; }" });
    },
    async frame(page, moment, target) {
      const index = Math.round(moment * seconds * fps);
      if (index === 0) {
        await page.clock.pauseAt(new Date(now.getTime() + 60_000));
        await page.clock.setFixedTime(now);
        devtools = await page.context().newCDPSession(page);
        await devtools.send("Animation.enable");
        await devtools.send("Animation.setPlaybackRate", { playbackRate: 0 });
      }
      for (const [at, act] of steps) if (Math.round(at * fps) === index) await act(page, target);
      await page.clock.runFor(1000 / fps);
      await page.evaluate(advance, 1000 / fps);
    },
  };
}

// Runs in the page: moves every animation on by the length of a frame.
async function advance(step) {
  const times = (window.glossaryTimes ??= new WeakMap());
  for (const animation of document.getAnimations()) {
    if (animation.playState === "finished") continue;
    const time = times.has(animation) ? times.get(animation) + step : 0;
    times.set(animation, time);
    const { endTime } = animation.effect.getComputedTiming();
    if (time >= endTime) animation.finish();
    else animation.currentTime = time;
  }
  // Let the page react to animations that ended.
  await new Promise((resolve) => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = resolve;
    port2.postMessage(0);
  });
}

export default {
  url,
  // Started for each refresh, and stopped afterwards.
  serve: ["node", "glossary/demo.mjs"],

  // The project. `serve` runs here and `source` paths start here.
  root: new URL("..", import.meta.url),

  // Media files hold this many pixels for each pixel of `size` in site/entries.js.
  scale: 2,

  // The dashboard's event stream never goes quiet, and the demo answers at once.
  idle: 800,

  // The look of every part: fonts, theme and the component library.
  shared: ["web/src/styles.css", 'web/package.json#"@alexgorbatchev/shadcn"'],

  // Runs once per capture, before its page opens.
  async setup(page) {
    await page.clock.setFixedTime(now);
  },

  // Whole windows for the Screens tab, with the entries that show there.
  screens: {
    "One machine": { path: scene("machine"), parts: [...top, "P01", "P02", "P08", "P07", "M01", "M02"] },
    "Filtered providers": { path: scene("machine"), viewport: phone, parts: ["P07"], prepare: filterBy("istrk") },
    "No matching providers": { path: scene("machine"), viewport: phone, parts: ["P07", "E07"], prepare: filterBy("xyz") },
    "Account details and sign-out": {
      path: scene("machine"),
      parts: ["P03", "P06"],
      async prepare(page) {
        await page.locator("#title-codex").click();
        await page.locator('#card-claude [data-focus="logout"]').click();
      },
    },
    "Sign-in with a one-time code": { path: scene("sign-in-code"), parts: ["S01", "S02", "S05"] },
    "Sign-in with a pasted code": {
      path: scene("sign-in-refused"),
      parts: ["S03", "S04"],
      prepare: (page) => page.locator("#card-claude form input").fill("made-up-code"),
    },
    "Sign-in with an API key": {
      path: scene("sign-in-secret"),
      parts: ["S10"],
      prepare: (page) => page.locator("#card-opencode form input").fill("made-up-api-key"),
    },
    "SSH keys on one machine": { path: scene("ssh"), parts: ["K05"] },
    Fleet: {
      path: scene("hub"),
      parts: [...top, "P07", "F01", "F02", "F03", "F04", "F05", "F06", "F07", "F09"],
      prepare: (page) => page.locator("#cell-workstation--codex").click(),
    },
    "Fleet, one provider": {
      path: scene("hub"),
      parts: ["F10"],
      prepare: (page) => page.locator("#col-codex").click(),
    },
    "Fleet, sign-in queue": { path: scene("hub"), parts: ["F11"], prepare: startQueue },
    "Fleet on a phone": { path: scene("hub-wide"), viewport: phone, parts: [...top, "P07", "F02", "F03", "F04", "F08", "F09"] },
    "Fleet sign-in": { path: scene("hub"), parts: ["D01"], prepare: openFleetSignIn },
    "Share credentials": { path: scene("hub"), parts: ["D03"], prepare: openGitHubSharing },
    "Fleet upgrades": {
      path: scene("hub"),
      parts: ["D05"],
      prepare: (page) => page.locator("#upgrades").click(),
    },
    "SSH keys": {
      path: scene("hub", "#ssh"),
      viewport: { width: 1280, height: 1000 },
      parts: [...top, "K01", "K02", "K03", "K04"],
      prepare: (page) => button(page, "Agent sockets and trust").click(),
    },
    "Unlock an SSH key": { path: scene("hub", "#ssh"), parts: ["K06"], prepare: openUnlock },
    "CLI tokens": {
      path: scene("hub", "#tokens"),
      viewport: { width: 1280, height: 1000 },
      parts: [...top, "T01", "T02", "T03", "T04"],
      prepare: createToken,
    },
    "Access gate": { path: scene("locked"), parts: ["E01", "E02"], prepare: tryLink },
  },

  captures: {
    H01: { source: header('<div className="order-1 mr-auto'), path: scene("signed-out"), target: "header div:has(> h1)", spotlight: true },
    H02: { source: header('<ConnectionStatus'), path: scene("hub"), target: '#conn:has-text("Live")', spotlight: true },
    H03: {
      source: header('<ConnectionStatus'),
      path: scene("disconnected"),
      target: '#conn:has-text("Reconnecting")',
      spotlight: true,
    },
    H04: {
      source: header('<nav'),
      path: scene("hub", "#ssh"),
      target: 'nav[aria-label="Dashboard views"]',
      spotlight: true,
    },
    H05: { source: header('<div className="order-3 flex'), path: scene("signed-out"), target: "#check-all", spotlight: true },
    H06: {
      source: header('<ThemeMenu'),
      path: scene("signed-out"),
      target: '[role="menu"]', spotlight: true,
      prepare: (page) => page.locator("#theme-toggle").click(),
    },
    P01: { source: provider('<div className="grid grid-cols-1 items-center'), path: scene("machine"), target: "#card-claude", viewport: narrow, spotlight: true },
    P02: {
      source: provider('<div className="col-start-3 row-start-1 flex shrink-0 flex-col items-end'),
      path: scene("machine"),
      target: "#card-codex div:has(> .badge)",
      spotlight: true,
    },
    P03: {
      source: provider('<div id={`facts-'),
      path: scene("machine"),
      target: "#facts-codex", spotlight: true,
      viewport: narrow,
      prepare: (page) => page.locator("#title-codex").click(),
    },
    P04: {
      source: [provider('<DropdownMenu>'), 'web/src/constants.ts#const METHOD_LABELS'],
      path: scene("signed-out"),
      target: '[role="menu"]', spotlight: true,
      prepare: (page) => button(page, "Sign in method for Codex").click(),
    },
    P05: { source: provider('{report?.error &&'), path: scene("check-failed"), target: '#card-aws [role="alert"]', spotlight: true, viewport: narrow },
    P06: {
      source: provider('{uiState.isConfirmingLogout ? ('),
      path: scene("machine"),
      target: "#card-claude .confirm", spotlight: true,
      viewport: narrow,
      prepare: (page) => page.locator('#card-claude [data-focus="logout"]').click(),
    },
    P08: {
      source: [provider('{accounts.length > 0 && card.descriptor.supports_accounts'), "web/src/lib/format.ts#export function accountRowsFor"],
      path: scene("account-choices"),
      target: ':is(#card-amp, #card-gh) [data-testid="ProviderCard--accounts"]',
      viewport: narrow,
      spotlight: true,
    },
    P09: {
      source: [provider("const switchFeedback = switchNotice"), dashboard("async function handleSwitchAccount"), "web/src/lib/format.ts#export function switchNoticeAfterCheck"],
      path: scene("switch-unconfirmed"),
      target: '#card-amp [data-testid="ProviderCard--switch-result"]',
      viewport: phone,
      spotlight: true,
      async prepare(page) {
        await button(page, "Switch Amp to dana@example.com (user-work)").press("Enter");
        await page.getByTestId("ProviderCard--switch-result").getByText("Could not confirm the selected account.").waitFor();
        await page.locator('#card-amp [aria-label="dana@example.com (user-work)"] + [data-testid="ProviderCard--switch-result"]').waitFor();
        if (await page.locator("[data-sonner-toast]").count()) throw new Error("Switch feedback overlaps the page");
      },
    },
    P07: {
      source: ["web/src/components/ProviderFilter.tsx", "web/src/lib/filterProviders.ts", dashboard("<ProviderFilter"), 'web/src/lib/providerIcons.ts#"issue-tracker":'],
      path: scene("machine"),
      target: '[data-testid="ProviderFilter"]', spotlight: true,
      viewport: phone,
      prepare: filterBy("istrk"),
    },
    S01: { source: provider('{session.status === "awaiting_input"'), path: scene("sign-in-code"), target: "#card-codex .panel", spotlight: true, viewport: narrow },
    S02: { source: provider('{session.user_code ? ('), path: scene("sign-in-code"), target: '#card-codex div:has(> .code)', spotlight: true },
    S03: { source: provider('<form onSubmit'), path: scene("sign-in-paste"), target: "#card-claude form", viewport: narrow, spotlight: true },
    S04: {
      source: provider('<p className="m-0 text-xs text-destructive">'),
      path: scene("sign-in-refused"),
      target: "#card-claude form + p", spotlight: true,
      viewport: narrow,
      prepare: (page) => page.locator("#card-claude form input").fill("made-up-code"),
    },
    S05: {
      source: provider('{!isInputRequired ? ('),
      path: scene("sign-in-code"),
      target: '#card-codex .panel div:has(> div > [data-slot="icon-text"]:has-text("Waiting for you"))',
      viewport: narrow,
      spotlight: true,
    },
    S06: { source: provider('{session.status === "starting"'), path: scene("sign-in-preparing"), target: '#card-codex .panel', spotlight: true, viewport: narrow },
    S07: { source: provider('{session.status === "exchanging"'), path: scene("sign-in-finishing"), target: '#card-claude .panel', spotlight: true, viewport: narrow },
    S08: { source: provider('{session.status === "authenticated"'), path: scene("sign-in-done"), target: '#card-codex .panel', spotlight: true, viewport: narrow },
    S09: { source: provider('{session.status === "failed" ||'), path: scene("sign-in-expired"), target: '#card-codex .panel', spotlight: true, viewport: narrow },
    S10: {
      source: provider('const isSecret ='),
      path: scene("sign-in-secret"),
      target: "#card-opencode .panel",
      viewport: narrow,
      spotlight: true,
      prepare: (page) => page.locator("#card-opencode form input").fill("made-up-api-key"),
    },
    F01: { source: matrix('<div className="matrix-card'), path: scene("hub"), target: "#fleet-matrix", spotlight: true, viewport: narrow },
    F02: { source: matrix('<div id="matrix-pane"'), path: scene("hub"), target: '#matrix-pane > [aria-hidden="true"]', viewport: narrow, spotlight: true },
    F03: { source: [matrix('<thead>'), 'web/src/components/ProviderMark.tsx'], path: scene("hub"), target: 'th[data-col="claude"]', spotlight: true },
    F04: { source: [matrix('const rowDotKind'), matrix('const statusLine'), matrix('<span className="flex items-center gap-1.5 text-xs leading-4'), matrix('<span className="pl-3.5')], path: scene("hub"), target: "#machine-workstation .host-pick", spotlight: true },
    F05: {
      source: [matrix('isSelected ? "selected '), matrix('isRowSelected ? "row-selected ')],
      path: scene("hub"),
      target: "td:has(> #cell-workstation--codex)", spotlight: true,
      prepare: (page) => page.locator("#cell-workstation--codex").click(),
    },
    F06: { source: matrix('if (!card) {'), path: scene("hub"), target: '#machine-build-server .m-cell.empty[data-col="remarkable"]', spotlight: true },
    F07: { source: [matrix('row-offline '), matrix('function cellButtonStyleClass'), matrix('function hostDotStyleClass')], path: scene("hub"), target: "#machine-travel-laptop", viewport: narrow, spotlight: true },
    F08: { source: [matrix('className="matrix-hint'), matrix('Scroll for more providers')], path: scene("hub-wide"), target: ".matrix-hint", viewport: phone, spotlight: true },
    F09: {
      source: [matrix('function renderMachineMeta'), matrix('<CardTitle>{hostLabelFor(activeMachine)}'), matrix('<div id="inspector-card-slot"')],
      path: scene("hub"),
      target: "#inspector-pane", spotlight: true,
      viewport: narrow,
      prepare: (page) => page.locator("#cell-workstation--codex").click(),
    },
    F10: {
      source: matrix('<Card id={`provider-inspector-'),
      path: scene("hub"),
      target: "#inspector-pane", spotlight: true,
      viewport: narrow,
      prepare: (page) => page.locator("#col-codex").click(),
    },
    F11: {
      source: matrix('{isQueueActiveOnCard && signInQueue ? ('),
      path: scene("hub"),
      target: "#signin-queue-bar", spotlight: true,
      viewport: narrow,
      prepare: startQueue,
    },
    D01: {
      source: fleetSignIn('{!job ? ('),
      path: scene("hub"),
      target: dialog,
      prepare: openFleetSignIn,
    },
    D02: {
      source: [fleetSignIn('{job.user_code ? ('), fleetSignIn('{safeUrl ? ('), fleetSignIn('Waiting for approval…')],
      path: scene("hub"),
      target: `${dialog}:has(.code)`,
      async prepare(page) {
        await openFleetSignIn(page);
        await page.locator("#fleet-start").click();
      },
    },
    D03: { source: [fleetSync('<DialogHeader>'), fleetSync('<span className="font-semibold text-foreground">Source:'), fleetSync('{sourceAccount ? ('), fleetSync('<div className="targets '), fleetSync('{isLease ? (')], path: scene("hub"), target: dialog, prepare: openGitHubSharing },
    D04: {
      source: fleetSync('{Object.entries(result.results)'),
      path: scene("hub"),
      target: `${dialog}:has-text("Delivery unconfirmed")`,
      async prepare(page) {
        await openGitHubSharing(page);
        await page.getByRole("checkbox", { name: "Desktop" }).click();
        await page.getByRole("checkbox", { name: "Home server" }).click();
        await button(page, "Lease to 3 machines").click();
      },
    },
    D05: {
      source: 'web/src/components/UpgradesDialog.tsx#<DialogContent size="wide">',
      path: scene("hub"),
      target: `${dialog}:has-text("workstation")`,
      prepare: (page) => page.locator("#upgrades").click(),
    },
    D06: {
      source: 'web/src/components/UpgradesDialog.tsx#<SelectContent>',
      path: scene("hub"),
      target: '[role="listbox"]', spotlight: true,
      async prepare(page) {
        await page.locator("#upgrades").click();
        await page.getByLabel("Upgrade policy for Dev sandbox (dev-sandbox)").click();
      },
    },
    K01: { source: ssh('<article'), path: scene("hub", "#ssh"), target: '.ssh-card:has-text("Engineering")', spotlight: true, viewport: narrow },
    K02: {
      source: [ssh('<Badge variant={row.loaded'), ssh('{row.loaded ? (')],
      path: scene("hub", "#ssh"),
      target: '.ssh-host:has-text("Dev sandbox") > div:last-child',
      spotlight: true,
    },
    K03: {
      source: [ssh('{notices.map('), 'web/src/ssh/sshTargets.ts#export function sshTargets'],
      path: scene("hub", "#ssh"),
      target: '#ssh-page [role="alert"]:has-text("SSH access is disabled")', spotlight: true,
      viewport: narrow,
    },
    K04: {
      source: ssh('{sockets.length > 0 ? ('),
      path: scene("hub", "#ssh"),
      target: '#ssh-page [data-slot="card"]:has-text("Agent sockets and trust")', spotlight: true,
      viewport: narrow,
      prepare: (page) => button(page, "Agent sockets and trust").click(),
    },
    K05: { source: 'web/src/components/SshSummary.tsx#<section', path: scene("ssh"), target: '#ssh-summary:has-text("Engineering")', spotlight: true, viewport: narrow },
    K06: { source: 'web/src/components/SshUnlockDialog.tsx#<DialogContent size="wide">', path: scene("hub", "#ssh"), target: dialog, prepare: openUnlock },
    K07: {
      source: ssh('<DialogContent>'),
      path: scene("hub", "#ssh"),
      target: dialog,
      prepare: (page) => page.locator(".ssh-card").first().getByRole("button", { name: "Rename" }).click(),
    },
    K08: {
      source: ssh('<AlertDialogContent>'),
      path: scene("hub", "#ssh"),
      target: confirmation,
      prepare: (page) => button(page, "Unload").first().click(),
    },
    T01: {
      source: [tokens('<FieldGroup>'), tokens('{permissionDescription}</p>')],
      path: scene("hub", "#tokens"),
      target: card("Create a token"), spotlight: true,
      viewport: narrow,
      prepare: (page) => page.locator("#token-name").fill("Build runner"),
    },
    T02: {
      source: [tokens('Example command</span>'), tokens('<code id="token-example"'), tokens('const exampleCommand')],
      path: scene("hub", "#tokens"),
      target: "div:has(> #token-example)",
      viewport: narrow,
      spotlight: true,
    },
    T03: {
      source: tokens('{createdSecret ? ('),
      path: scene("hub", "#tokens"),
      target: 'form div:has(> p:text("Save this token now"))', spotlight: true,
      viewport: narrow,
      prepare: createToken,
    },
    T04: {
      source: [tokens('<span>Active tokens'), tokens('{({ tokens }) =>')],
      path: scene("hub", "#tokens"),
      target: '#tokens-page [data-slot="card"]:has(.token)', spotlight: true,
      viewport: narrow,
    },
    T05: {
      source: tokens('<AlertDialogContent>'),
      path: scene("hub", "#tokens"),
      target: confirmation,
      prepare: (page) => button(page, "Delete").first().click(),
    },
    E01: { source: 'web/src/components/AccessGate.tsx#<Card>', path: scene("locked"), target: '[data-testid="AccessGate"] [data-slot="card"]', viewport: narrow },
    E02: {
      source: ['web/src/components/AccessGate.tsx#<ErrorAlert', 'web/src/components/AccessGate.tsx#setErrorMessage("That link'],
      path: scene("locked"),
      target: "#gate-error",
      viewport: narrow,
      spotlight: true,
      prepare: tryLink,
    },
    E03: { source: [dashboard('<CardTitle>No providers enabled'), dashboard('<div className="machine-note ')], path: scene("no-providers"), target: card("No providers enabled"), spotlight: true, viewport: narrow },
    E04: { source: dashboard('<p className="machine-note rounded-lg'), path: scene("not-installed"), target: ".machine-note", spotlight: true, viewport: narrow },
    E05: { source: matrix('No machines enrolled yet.'), path: scene("hub-empty"), target: ".machine-note", spotlight: true, viewport: narrow },
    E06: { source: dashboard('load the dashboard: '), path: scene("load-failed"), target: 'main [role="alert"]', spotlight: true, viewport: narrow },
    E07: {
      source: [dashboard("const noMatches ="), dashboard("const hasNoMatches =")],
      path: scene("machine"), target: ".machine-note", spotlight: true, viewport: phone,
      prepare: filterBy("xyz"),
    },
    M01: {
      source: [provider('{summary.kind === "busy" ? <Spinner'), matrix('return <Spinner />')],
      path: scene("machine"),
      target: "#card-twg .badge",
      seconds: 2,
      // Whole turns, so that the loop has no seam.
      frame: (page, moment) =>
        page.evaluate((share) => {
          for (const animation of document.getAnimations()) {
            const { duration, iterations } = animation.effect.getComputedTiming();
            if (iterations !== Infinity) {
              animation.finish(); // The page is still settling in.
              continue;
            }
            animation.pause();
            animation.currentTime = share * 2 * duration;
          }
        }, moment),
    },
    M02: {
      source: provider('uiState.isExpanded ? "rotate-90"'),
      path: scene("signed-in"),
      target: '#title-claude',
      viewport: narrow,
      poster: 0.5,
      ...interaction(3, [
        [0.7, (page) => page.locator("#title-claude").click()],
        [2, (page) => page.locator("#title-claude").click()],
      ]),
    },
    M03: {
      source: ssh('<DialogContent>'),
      path: scene("hub", "#ssh"),
      target: ".ssh-card >> nth=0",
      viewport: narrow,
      poster: 0.5,
      ...interaction(3, [
        [0.6, (page) => page.locator(".ssh-card").first().getByRole("button", { name: "Rename" }).click()],
        [2, (page) => page.keyboard.press("Escape")],
      ]),
    },
    M04: {
      source: [dashboard('<ToastToaster />'), dashboard('toast.success(isHub')],
      path: scene("signed-out"),
      target: "body",
      // Small enough to show the message's corner of the window.
      viewport: { width: 780, height: 468 },
      poster: 0.4,
      ...interaction(6, [[0.5, (page) => page.locator("#check-all").click()]]),
    },
  },
};

async function openFleetSignIn(page) {
  await page.locator("#col-codex").click();
  await page.locator("#fleet-signin-col").click();
}

async function openGitHubSharing(page) {
  await page.locator("#col-gh").click();
  await page.locator("#fleet-sync-col").click();
}

async function openUnlock(page) {
  await page.locator('.ssh-host:has-text("Build runner")').getByRole("button", { name: "Unlock" }).click();
}

async function startQueue(page) {
  await page.locator("#col-remarkable").click();
  await page.locator("#fleet-queue-col").click();
}

async function createToken(page) {
  await page.locator("#token-name").fill("Build runner");
  await button(page, "Create token").click();
}

async function tryLink(page) {
  await page.locator("#gate-input").fill("made-up-access-link");
  await button(page, "Open").click();
}
