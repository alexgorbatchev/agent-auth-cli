// How to photograph each entry of site/entries.js. `node refresh.mjs --help` lists the commands.
import { now } from "./scenes.mjs";

const url = "http://127.0.0.1:47911";
const web = (...names) => names.map((name) => `web/src/components/${name}.tsx`);
const scene = (name, hash = "") => `/?scene=${name}${hash}`;
const button = (page, name) => page.getByRole("button", { name, exact: true });
const card = (title) => `[data-slot="card"]:has([data-slot="card-title"]:text-is("${title}"))`;

// The narrowest window that still puts a provider's status and buttons on one line.
const narrow = { width: 780, height: 800 };
const phone = { width: 390, height: 780 };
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
  // Started when nothing answers at `url`, and stopped afterwards.
  serve: ["node", "glossary/demo.mjs"],

  // The project. `serve` runs here and `source` paths start here.
  root: new URL("..", import.meta.url),

  // Media files hold this many pixels for each pixel of `size` in site/entries.js.
  scale: 2,

  // Runs once per capture, before its page opens.
  async setup(page) {
    await page.clock.setFixedTime(now);
  },

  captures: {
    H01: { source: web("DashboardHeader"), path: scene("signed-out"), target: "header div:has(> h1)", spotlight: true },
    H02: { source: web("DashboardHeader"), path: scene("hub"), target: '#conn:has-text("Live")', spotlight: true },
    H03: {
      source: web("DashboardHeader"),
      path: scene("disconnected"),
      target: '#conn:has-text("Reconnecting")',
      spotlight: true,
    },
    H04: {
      source: web("DashboardHeader"),
      path: scene("hub", "#ssh"),
      target: 'nav[aria-label="Dashboard views"]',
      spotlight: true,
    },
    H05: { source: web("DashboardHeader"), path: scene("signed-out"), target: "#check-all", spotlight: true },
    H06: {
      source: web("DashboardHeader"),
      path: scene("signed-out"),
      target: '[role="menu"]',
      prepare: (page) => page.locator("#theme-toggle").click(),
    },
    P01: { source: web("ProviderCard"), path: scene("machine"), target: "#card-claude", viewport: narrow, spotlight: true },
    P02: {
      source: web("ProviderCard"),
      path: scene("machine"),
      target: "#card-codex div:has(> .badge)",
      spotlight: true,
    },
    P03: {
      source: web("ProviderCard"),
      path: scene("machine"),
      target: "#card-codex",
      viewport: narrow,
      prepare: (page) => page.locator("#title-codex").click(),
    },
    P04: {
      source: web("ProviderCard"),
      path: scene("signed-out"),
      target: '[role="menu"]',
      prepare: (page) => button(page, "Sign in method for Codex").click(),
    },
    P05: { source: web("ProviderCard"), path: scene("check-failed"), target: "#card-aws", viewport: narrow },
    P06: {
      source: web("ProviderCard"),
      path: scene("machine"),
      target: "#card-claude .confirm",
      viewport: narrow,
      prepare: (page) => page.locator('#card-claude [data-focus="logout"]').click(),
    },
    S01: { source: web("ProviderCard"), path: scene("sign-in-code"), target: "#card-codex .panel", viewport: narrow },
    S02: { source: web("ProviderCard"), path: scene("sign-in-code"), target: "#card-codex .code", spotlight: true },
    S03: { source: web("ProviderCard"), path: scene("sign-in-paste"), target: "#card-claude form", viewport: narrow, spotlight: true },
    S04: {
      source: web("ProviderCard"),
      path: scene("sign-in-refused"),
      target: "#card-claude div:has(> form)",
      viewport: narrow,
      prepare: (page) => page.locator("#card-claude form input").fill("made-up-code"),
    },
    S05: {
      source: web("ProviderCard"),
      path: scene("sign-in-code"),
      target: '#card-codex .panel div:has(> div > span > span:text("Waiting for you"))',
      viewport: narrow,
      spotlight: true,
    },
    S06: { source: web("ProviderCard"), path: scene("sign-in-preparing"), target: "#card-codex", viewport: narrow },
    S07: { source: web("ProviderCard"), path: scene("sign-in-finishing"), target: "#card-claude", viewport: narrow },
    S08: { source: web("ProviderCard"), path: scene("sign-in-done"), target: "#card-codex", viewport: narrow },
    S09: { source: web("ProviderCard"), path: scene("sign-in-expired"), target: "#card-codex", viewport: narrow },
    F01: { source: web("HubMatrix"), path: scene("hub"), target: "#fleet-matrix", viewport: narrow },
    F02: { source: web("HubMatrix"), path: scene("hub"), target: '#matrix-pane > [aria-hidden="true"]', viewport: narrow, spotlight: true },
    F03: { source: web("HubMatrix", "ProviderMark"), path: scene("hub"), target: 'th[data-col="claude"]', spotlight: true },
    F04: { source: web("HubMatrix"), path: scene("hub"), target: "#machine-workstation .host-pick", spotlight: true },
    F05: {
      source: web("HubMatrix"),
      path: scene("hub"),
      target: "td:has(> #cell-workstation--codex)",
      prepare: (page) => page.locator("#cell-workstation--codex").click(),
    },
    F06: { source: web("HubMatrix"), path: scene("hub"), target: ".m-cell.empty", spotlight: true },
    F07: { source: web("HubMatrix"), path: scene("hub"), target: "#machine-travel-laptop", viewport: narrow, spotlight: true },
    F08: { source: web("HubMatrix"), path: scene("hub-wide"), target: ".matrix-hint", viewport: phone, spotlight: true },
    F09: {
      source: web("HubMatrix", "ProviderCard"),
      path: scene("hub"),
      target: "#inspector-pane",
      viewport: narrow,
      prepare: (page) => page.locator("#cell-workstation--codex").click(),
    },
    F10: {
      source: web("HubMatrix"),
      path: scene("hub"),
      target: "#inspector-pane",
      viewport: narrow,
      prepare: (page) => page.locator("#col-codex").click(),
    },
    F11: {
      source: web("HubMatrix"),
      path: scene("hub"),
      target: "#signin-queue-bar",
      viewport: narrow,
      async prepare(page) {
        await page.locator("#col-remarkable").click();
        await page.locator("#fleet-queue-col").click();
      },
    },
    D01: {
      source: web("FleetCodexDialog"),
      path: scene("hub"),
      target: dialog,
      prepare: openFleetSignIn,
    },
    D02: {
      source: web("FleetCodexDialog"),
      path: scene("hub"),
      target: `${dialog}:has(.code)`,
      async prepare(page) {
        await openFleetSignIn(page);
        await page.locator("#fleet-start").click();
      },
    },
    D03: { source: web("FleetSyncDialog"), path: scene("hub"), target: dialog, prepare: openSharing },
    D04: {
      source: web("FleetSyncDialog"),
      path: scene("hub"),
      target: `${dialog}:has-text("failed:")`,
      async prepare(page) {
        await openSharing(page);
        await page.getByRole("checkbox", { name: "Dev sandbox" }).click();
        await button(page, "Lease to 2 machines").click();
      },
    },
    D05: {
      source: web("UpgradesDialog"),
      path: scene("hub"),
      target: `${dialog}:has-text("workstation")`,
      prepare: (page) => page.locator("#upgrades").click(),
    },
    D06: {
      source: web("UpgradesDialog"),
      path: scene("hub"),
      target: '[role="listbox"]',
      async prepare(page) {
        await page.locator("#upgrades").click();
        await page.getByLabel("Upgrade policy for dev-sandbox").click();
      },
    },
    K01: { source: web("SshPage"), path: scene("hub", "#ssh"), target: '.ssh-card:has-text("Engineering")', viewport: narrow },
    K02: {
      source: web("SshPage"),
      path: scene("hub", "#ssh"),
      target: '.ssh-host:has-text("Dev sandbox") > div:last-child',
      spotlight: true,
    },
    K03: {
      source: ["web/src/components/SshPage.tsx", "web/src/ssh/sshTargets.ts"],
      path: scene("hub", "#ssh"),
      target: '#ssh-page [role="alert"]:has-text("SSH access is disabled")',
      viewport: narrow,
    },
    K04: {
      source: web("SshPage"),
      path: scene("hub", "#ssh"),
      target: '#ssh-page [data-slot="card"]:has-text("Agent sockets and trust")',
      viewport: narrow,
      prepare: (page) => button(page, "Agent sockets and trust").click(),
    },
    K05: { source: web("SshSummary"), path: scene("ssh"), target: '#ssh-summary:has-text("Engineering")', viewport: narrow },
    K06: { source: web("SshUnlockDialog"), path: scene("hub", "#ssh"), target: dialog, prepare: openUnlock },
    K07: {
      source: web("SshPage"),
      path: scene("hub", "#ssh"),
      target: dialog,
      prepare: (page) => page.locator(".ssh-card").first().getByRole("button", { name: "Rename" }).click(),
    },
    K08: {
      source: web("SshPage"),
      path: scene("hub", "#ssh"),
      target: confirmation,
      prepare: (page) => button(page, "Unload").first().click(),
    },
    T01: {
      source: web("TokensPage"),
      path: scene("hub", "#tokens"),
      target: card("Create a token"),
      viewport: narrow,
      prepare: (page) => page.locator("#token-name").fill("Build runner"),
    },
    T02: {
      source: web("TokensPage"),
      path: scene("hub", "#tokens"),
      target: "div:has(> #token-example)",
      viewport: narrow,
      spotlight: true,
    },
    T03: {
      source: web("TokensPage"),
      path: scene("hub", "#tokens"),
      target: 'form div:has(> p:text("Save this token now"))',
      viewport: narrow,
      async prepare(page) {
        await page.locator("#token-name").fill("Build runner");
        await button(page, "Create token").click();
      },
    },
    T04: {
      source: web("TokensPage"),
      path: scene("hub", "#tokens"),
      target: '#tokens-page [data-slot="card"]:has(.token)',
      viewport: narrow,
    },
    T05: {
      source: web("TokensPage"),
      path: scene("hub", "#tokens"),
      target: confirmation,
      prepare: (page) => button(page, "Delete").first().click(),
    },
    E01: { source: web("AccessGate"), path: scene("locked"), target: '[data-testid="AccessGate"]', viewport: narrow },
    E02: {
      source: web("AccessGate"),
      path: scene("locked"),
      target: "#gate-error",
      viewport: narrow,
      spotlight: true,
      async prepare(page) {
        await page.locator("#gate-input").fill("made-up-access-link");
        await button(page, "Open").click();
      },
    },
    E03: { source: web("DashboardApp"), path: scene("no-providers"), target: "main", viewport: narrow },
    E04: { source: web("DashboardApp"), path: scene("not-installed"), target: ".machine-note", viewport: narrow },
    E05: { source: web("HubMatrix"), path: scene("hub-empty"), target: ".machine-note", viewport: narrow },
    E06: { source: web("DashboardApp"), path: scene("load-failed"), target: 'main [role="alert"]', viewport: narrow },
    M01: {
      source: web("ProviderCard", "HubMatrix"),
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
      source: web("ProviderCard"),
      path: scene("signed-in"),
      target: "#card-claude",
      viewport: narrow,
      poster: 0.5,
      ...interaction(3, [
        [0.7, (page) => page.locator("#title-claude").click()],
        [2, (page) => page.locator("#title-claude").click()],
      ]),
    },
    M03: {
      source: web("SshPage"),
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
      source: web("DashboardApp"),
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

async function openSharing(page) {
  await page.locator("#col-claude").click();
  await page.locator("#fleet-sync-col").click();
}

async function openUnlock(page) {
  await page.locator('.ssh-host:has-text("Build runner")').getByRole("button", { name: "Unlock" }).click();
}
