// Codes are permanent. Requests, links and media files all refer to them.
export const title = "Agent-Auth Glossary";
export const intro =
  "Use a name or code to ask for changes, like “Make P01 denser.” Each example lists what you can adjust.";
export const app = { name: "agent-auth", href: "https://github.com/alexgorbatchev/agent-auth-cli" };

// The part of the interface each example shows, in CSS pixels.
export const size = { width: 480, height: 288 };

// The first letter of each code selects its group.
export const groups = {
  H: "Header",
  P: "Providers",
  S: "Sign-in",
  F: "Fleet",
  D: "Fleet dialogs",
  K: "SSH keys",
  T: "CLI tokens",
  E: "Empty and blocked",
  M: "Motion",
};

// Codes of removed entries. Never give one to something else.
export const retired = [];

export const entries = [
  {
    code: "H01",
    name: "Title line",
    description:
      "The name, version and scope at the left of the header. It says “this machine” on a single dashboard and counts the machines on a hub.",
    adjustments: [
      ["Wording", "What the line says about the version and the scope."],
      ["Emphasis", "How strongly the name stands out from the rest."],
    ],
    keywords: "logo brand heading version app name top bar",
  },
  {
    code: "H02",
    name: "Live badge",
    description: "The green badge that says updates are arriving as they happen. It reads “Connecting” until the first one can.",
    adjustments: [
      ["Color", "How calm or prominent a working connection looks."],
      ["Wording", "The labels for connecting and live."],
    ],
    keywords: "connection status online indicator stream",
  },
  {
    code: "H03",
    name: "Reconnecting badge",
    description: "Replaces the Live badge when updates stop. A “Retry now” button beside it skips the wait for the next attempt.",
    adjustments: [
      ["Color", "How urgent a lost connection looks."],
      ["Retry button", "Its wording, weight and place."],
    ],
    keywords: "disconnected offline connection lost retry stream",
  },
  {
    code: "H04",
    name: "View buttons",
    description:
      "Open the SSH keys page, the Fleet upgrades window and the CLI tokens page. The button of the open page is filled. Upgrades appears on a hub only.",
    adjustments: [
      ["Order", "Which view comes first."],
      ["Selected look", "How the open page is marked."],
    ],
    keywords: "navigation nav tabs menu toolbar ssh upgrades tokens",
  },
  {
    code: "H05",
    name: "Check all button",
    description: "Asks every provider for its current status. It is disabled when there is nothing to check, and shows only its icon on a phone.",
    adjustments: [
      ["Wording", "The label beside the icon."],
      ["Weight", "How much it stands out from the view buttons."],
    ],
    keywords: "refresh reload update status recheck",
  },
  {
    code: "H06",
    name: "Theme menu",
    description: "Chooses the system, light or dark theme. A tick marks the current choice.",
    adjustments: [
      ["Width", "The room around the three choices."],
      ["Choices", "Which themes are offered, and their icons."],
    ],
    keywords: "dark mode light mode appearance color scheme dropdown",
  },
  {
    code: "P01",
    name: "Provider row",
    description: "One tool with its mark, account, status and buttons. A single dashboard stacks one row for each installed tool.",
    adjustments: [
      ["Density", "The height of a row and the space between its parts."],
      ["Order", "How rows are sorted. Now by name."],
    ],
    keywords: "card tool list item codex claude github account",
  },
  {
    code: "P02",
    name: "Status badge",
    description:
      "Says how a provider stands: Signed in, Signed out, Check failed, or a spinner while it is checking, signing in or signing out. The line below tells when it was last checked.",
    adjustments: [
      ["Colors", "The color of each state."],
      ["Checked line", "Its wording, size and place."],
    ],
    keywords: "state label pill signed in signed out checking last checked time",
  },
  {
    code: "P03",
    name: "Account details",
    description: "The account, plan, workspace and sign-in type. Opens below a signed-in provider when its name is selected.",
    adjustments: [
      ["Contents", "Which facts are listed, and in what order."],
      ["Label column", "Its width and tone."],
    ],
    keywords: "expanded facts disclosure plan workspace email collapse",
  },
  {
    code: "P04",
    name: "Sign-in method menu",
    description: "Offers the ways to sign in when a provider has more than one, such as Codex. The usual method comes first.",
    adjustments: [
      ["Wording", "The name of each method."],
      ["Order", "Which method comes first."],
    ],
    keywords: "dropdown device code browser oauth login options",
  },
  {
    code: "P05",
    name: "Failed check message",
    description: "Explains below a provider why its status could not be read, and how to fix it.",
    adjustments: [
      ["Length", "How much of the original error is shown."],
      ["Color", "How alarming it looks."],
    ],
    keywords: "error alert red box problem expired hint",
  },
  {
    code: "P06",
    name: "Sign-out confirmation",
    description: "Asks before signing out and says who will be affected. It opens inside the row, and “Keep signed in” closes it.",
    adjustments: [
      ["Wording", "How the consequence is explained."],
      ["Button order", "Which choice comes first."],
    ],
    keywords: "logout log out warning confirm are you sure",
  },
  {
    code: "S01",
    name: "Sign-in panel",
    description: "The numbered steps that open inside a provider's row while it waits for approval: open the page, then enter the code.",
    adjustments: [
      ["Step wording", "The instruction beside each number."],
      ["Density", "The space between steps."],
    ],
    keywords: "login steps wizard instructions device approval",
  },
  {
    code: "S02",
    name: "One-time code",
    description: "The code to type on the provider's page, in large letters with a copy button.",
    adjustments: [
      ["Size", "How large the code is."],
      ["Spacing", "The gap between its characters."],
    ],
    keywords: "device code user code copy otp verification",
  },
  {
    code: "S03",
    name: "Approval code field",
    description: "Takes the code or page address that some providers show after approval. Submit works once something is entered.",
    adjustments: [
      ["Instruction", "The sentence above the field."],
      ["Field width", "How much of a pasted address is visible."],
    ],
    keywords: "paste input callback url authorization submit form",
  },
  {
    code: "S04",
    name: "Refused code message",
    description: "The red line and red field border shown when a pasted code is not accepted. The sign-in stays open for another try.",
    adjustments: [
      ["Wording", "What it says went wrong."],
      ["Place", "Below the field, or beside it."],
    ],
    keywords: "invalid input error wrong code validation",
  },
  {
    code: "S05",
    name: "Waiting line",
    description: "Shows that the dashboard is waiting for approval in the browser, with the time left and a Cancel button.",
    adjustments: [
      ["Countdown", "Its format and how much it stands out."],
      ["Cancel button", "Its weight and place."],
    ],
    keywords: "timer expires in countdown pending spinner cancel",
  },
  {
    code: "S06",
    name: "Preparing notice",
    description: "Holds the panel's place for the moment before the sign-in page's address is known.",
    adjustments: [
      ["Wording", "The sentence beside the spinner."],
      ["Countdown", "Whether the time left shows this early."],
    ],
    keywords: "starting loading sign-in page spinner",
  },
  {
    code: "S07",
    name: "Finishing notice",
    description: "Appears after a code is submitted, while the provider confirms the sign-in.",
    adjustments: [
      ["Wording", "The two lines of text."],
      ["Height", "The space it takes compared with the steps before it."],
    ],
    keywords: "exchanging completing verifying spinner few seconds",
  },
  {
    code: "S08",
    name: "Signed-in notice",
    description: "Confirms a finished sign-in and names the account. It stays until it is dismissed.",
    adjustments: [
      ["Wording", "How the account is named."],
      ["Lifetime", "Whether it leaves by itself."],
    ],
    keywords: "success done complete dismiss account",
  },
  {
    code: "S09",
    name: "Expired sign-in notice",
    description: "Says that a sign-in expired, failed or was cancelled, gives the reason, and stays until it is dismissed.",
    adjustments: [
      ["Reason", "How much of the explanation is shown."],
      ["Tone", "How strongly it differs from a success."],
    ],
    keywords: "failed cancelled timeout error dismiss",
  },
  {
    code: "F01",
    name: "Fleet matrix",
    description: "The hub's main view: a row for each machine, a column for each provider, and a colored status where they meet.",
    adjustments: [
      ["Cell size", "How many machines and providers fit."],
      ["Order", "How rows and columns are sorted. Now by name."],
    ],
    keywords: "grid table hub overview hosts machines",
  },
  {
    code: "F02",
    name: "Status legend",
    description: "The line above the matrix that names its five colors and icons.",
    adjustments: [
      ["Place", "Above or below the matrix."],
      ["Wording", "The name of each status."],
    ],
    keywords: "key colors icons signed in signed out error active offline",
  },
  {
    code: "F03",
    name: "Provider column header",
    description:
      "A provider's mark and short name. Select it to see that provider on every machine. A tag above the mark says how a sign-in can be shared: fleet, sync or lease.",
    adjustments: [
      ["Width", "The least room for a column."],
      ["Tags", "Their color, wording and place."],
    ],
    keywords: "table heading badge fleet sync lease logo",
  },
  {
    code: "F04",
    name: "Machine label",
    description:
      "The name that starts a row, with a colored dot for the machine's worst status, its version, and how many providers are signed in. Select it to inspect the machine.",
    adjustments: [
      ["Second line", "What it says below the name."],
      ["Width", "How long a name may be before it is cut."],
    ],
    keywords: "host name row heading dot count version",
  },
  {
    code: "F05",
    name: "Selected cell",
    description: "The outlined status whose provider is shown below the matrix. The rest of its row is tinted.",
    adjustments: [
      ["Outline", "Its color and thickness."],
      ["Row tint", "How strongly the row is marked."],
    ],
    keywords: "selection highlight focus active cell current",
  },
  {
    code: "F06",
    name: "Not installed mark",
    description: "The faint dash where a machine does not have the provider's tool. It cannot be selected.",
    adjustments: [
      ["Symbol", "The dash, or nothing at all."],
      ["Contrast", "How visible it is beside real statuses."],
    ],
    keywords: "missing unavailable dash empty cell",
  },
  {
    code: "F07",
    name: "Offline machine row",
    description: "A machine that lost its connection to the hub. Its row fades, its dot turns gray and every status shows a dash.",
    adjustments: [
      ["Fade", "How far the row recedes."],
      ["Status", "Whether its last known statuses stay visible."],
    ],
    keywords: "disconnected unreachable gray host down",
  },
  {
    code: "F08",
    name: "Scroll hint",
    description: "Appears above the matrix when there are more columns than fit, mostly on a phone. Machine names stay in place while the rest scrolls.",
    adjustments: [
      ["Wording", "The sentence and its arrow."],
      ["Lifetime", "Whether it leaves after the first scroll."],
    ],
    keywords: "horizontal overflow more providers mobile swipe",
  },
  {
    code: "F09",
    name: "Machine inspector",
    description: "The card below the matrix for the selected cell. It names the machine and holds the provider's status and buttons.",
    adjustments: [
      ["Place", "Below the matrix, or beside it."],
      ["Contents", "What it says about the machine."],
    ],
    keywords: "details panel sidebar selected host",
  },
  {
    code: "F10",
    name: "Provider inspector",
    description: "Lists one provider on every machine that has it. It replaces the machine inspector when a column header is selected.",
    adjustments: [
      ["Row density", "How many machines fit without scrolling."],
      ["Main button", "Its wording and place."],
    ],
    keywords: "column details across fleet list hosts inspect",
  },
  {
    code: "F11",
    name: "Sign-in queue bar",
    description: "Leads through signing in one machine after another. It counts the machines and offers to skip one or stop.",
    adjustments: [
      ["Wording", "How progress is counted."],
      ["Color", "How much it stands out from the row below it."],
    ],
    keywords: "sequence next remaining skip stop progress",
  },
  {
    code: "D01",
    name: "Fleet sign-in window",
    description: "Chooses the machines that one Codex approval will sign in. Machines that are signed out start selected.",
    adjustments: [
      ["Machine list", "Its density and what it says about each one."],
      ["Summary", "Which machines it counts as left out."],
    ],
    keywords: "dialog modal codex targets checkboxes across fleet",
  },
  {
    code: "D02",
    name: "Fleet approval step",
    description: "Follows the fleet sign-in window: one code and one page for all of the chosen machines.",
    adjustments: [
      ["Code size", "How large the code is."],
      ["Button weight", "How strongly “Open approval page” leads."],
    ],
    keywords: "dialog modal codex device code waiting approval",
  },
  {
    code: "D03",
    name: "Share credentials window",
    description:
      "Gives one machine's sign-in to others. It says Lease for short-lived access that the owner renews, and Sync for a plain copy.",
    adjustments: [
      ["Source", "How the machine that owns the sign-in is chosen."],
      ["Renewal note", "Whether it starts open."],
    ],
    keywords: "dialog modal lease sync copy source targets fleet",
  },
  {
    code: "D04",
    name: "Sharing results",
    description: "Replaces the machine list after credentials are shared, with the outcome for each machine. Failures are red and give a reason.",
    adjustments: [
      ["Order", "Whether failures come first."],
      ["Marks", "Icons or color beside each outcome."],
    ],
    keywords: "outcome leased synced failed report dialog",
  },
  {
    code: "D05",
    name: "Fleet upgrades window",
    description: "Compares each machine's version with the latest release. The hub has its own box with the button that upgrades the fleet.",
    adjustments: [
      ["Row density", "How many machines fit without scrolling."],
      ["Version change", "How the installed and next versions are written."],
    ],
    keywords: "dialog modal update version release hub",
  },
  {
    code: "D06",
    name: "Upgrade policy menu",
    description: "Sets how one machine is upgraded: automatically with the hub, by hand, or held at its version.",
    adjustments: [
      ["Wording", "The name of each policy."],
      ["Width", "The room for the longest choice."],
    ],
    keywords: "automatic manual pin dropdown select",
  },
  {
    code: "K01",
    name: "Key card",
    description: "One SSH key with its name and fingerprint, and every machine that has it. The arrow folds the machine list.",
    adjustments: [
      ["Fingerprint", "Its length and tone."],
      ["Machine list", "Whether it starts open."],
    ],
    keywords: "ssh identity fingerprint group page",
  },
  {
    code: "K02",
    name: "Key state badge",
    description: "Says whether a key is loaded on a machine, not loaded, or has an unlock requested by an agent. The button beside it unloads or unlocks the key.",
    adjustments: [
      ["Colors", "The color of each state."],
      ["Button weight", "How strongly Unlock leads."],
    ],
    keywords: "loaded not loaded unlock requested unload status",
  },
  {
    code: "K03",
    name: "Coverage notice",
    description: "A gray box above the keys that names machines the page could not read, such as offline ones or ones without SSH access.",
    adjustments: [
      ["Grouping", "One box for each reason, or one for all."],
      ["Weight", "How much it stands out."],
    ],
    keywords: "offline disabled alert info warning ssh access",
  },
  {
    code: "K04",
    name: "Agent sockets list",
    description: "Shows which SSH agent each machine uses. It starts closed at the end of the page. A machine with a remembered pin has a “Forget pin” button here.",
    adjustments: [
      ["Contents", "What is listed for each machine."],
      ["Place", "The end of the page, or beside the keys."],
    ],
    keywords: "socket path trust pin collapsed",
  },
  {
    code: "K05",
    name: "SSH summary",
    description: "The compact key list on the main page, for this machine or for the one selected in the matrix.",
    adjustments: [
      ["Density", "The height of each key's line."],
      ["Second line", "What it says below the key's name."],
    ],
    keywords: "ssh keys card main page host overview manage",
  },
  {
    code: "K06",
    name: "Unlock window",
    description:
      "Asks for a key's passphrase and the machines to unlock it on. A machine without a remembered pin has a field for it, so that the passphrase goes to the right place.",
    adjustments: [
      ["Field order", "Machines, passphrase, then lifetime."],
      ["Explanation", "How encryption and pins are described."],
    ],
    keywords: "dialog modal passphrase password pin lifetime ssh",
  },
  {
    code: "K07",
    name: "Rename window",
    description: "Gives a key a readable name. On a hub the name applies to every machine that has the key.",
    adjustments: [
      ["Width", "How much of the fingerprint fits on one line."],
      ["Wording", "How the reach of the name is explained."],
    ],
    keywords: "dialog modal ssh key label edit name",
  },
  {
    code: "K08",
    name: "Unload confirmation",
    description: "Asks before a key is unloaded from a machine, and says that the key file stays.",
    adjustments: [
      ["Wording", "How the consequence is explained."],
      ["Button color", "How dangerous the action looks."],
    ],
    keywords: "dialog modal alert ssh lock remove agent",
  },
  {
    code: "T01",
    name: "Token form",
    description: "Creates a token for a terminal, script or agent. It takes a name, a lifetime and a permission.",
    adjustments: [
      ["Layout", "Which fields share a line."],
      ["Defaults", "The lifetime and permission chosen at first."],
    ],
    keywords: "create access key api name expires permission scope",
  },
  {
    code: "T02",
    name: "Example command",
    description: "Shows how the token will be used. It follows the chosen permission, and can be copied.",
    adjustments: [
      ["Line breaks", "Where a long command wraps."],
      ["Contrast", "How far the box stands out from the form."],
    ],
    keywords: "code snippet terminal copy cli usage",
  },
  {
    code: "T03",
    name: "New token box",
    description: "Shows a new token once, below the form, with buttons to copy the token and its command.",
    adjustments: [
      ["Warning", "How strongly it says that the token won't be shown again."],
      ["Buttons", "Which copy action leads."],
    ],
    keywords: "secret created copy once save reveal",
  },
  {
    code: "T04",
    name: "Active tokens list",
    description: "Every token that still works, with its permission, expiry date and a Delete button. The number beside the heading counts them.",
    adjustments: [
      ["Order", "How tokens are sorted."],
      ["Date", "An exact date, or the time left."],
    ],
    keywords: "existing revoke delete expires count",
  },
  {
    code: "T05",
    name: "Token deletion prompt",
    description: "Asks before a token is deleted, and says that everything using it loses access.",
    adjustments: [
      ["Wording", "How the consequence is explained."],
      ["Button color", "How dangerous the action looks."],
    ],
    keywords: "dialog modal alert revoke confirm remove",
  },
  {
    code: "E01",
    name: "Access gate",
    description: "Replaces the whole page for a browser without access. It takes the access link and says which command prints it.",
    adjustments: [
      ["Explanation", "How a new visitor learns where the link comes from."],
      ["Place", "How far down the page the card sits."],
    ],
    keywords: "login unauthorized locked token link paste",
  },
  {
    code: "E02",
    name: "Rejected link message",
    description: "The red box in the access gate shown when a link does not work.",
    adjustments: [
      ["Wording", "What it says about the likely cause."],
      ["Place", "Below the field, or above it."],
    ],
    keywords: "error invalid access link unauthorized alert",
  },
  {
    code: "E03",
    name: "No providers card",
    description: "Fills the page when no provider is enabled, with the setting that enables some.",
    adjustments: [
      ["Explanation", "How much setup help is given."],
      ["Example", "The providers in the sample setting."],
    ],
    keywords: "empty state setup config onboarding first run",
  },
  {
    code: "E04",
    name: "Nothing installed note",
    description: "The dashed box shown when providers are enabled but none of their tools are on the machine.",
    adjustments: [
      ["Wording", "Whether it names the missing tools."],
      ["Outline", "The dashed border and its tone."],
    ],
    keywords: "empty state missing cli tools",
  },
  {
    code: "E05",
    name: "No machines note",
    description: "Takes the matrix's place on a hub that no machine has joined.",
    adjustments: [
      ["Wording", "Whether it explains how to add a machine."],
      ["Height", "How much of the page the empty box fills."],
    ],
    keywords: "empty state hub enroll fleet first run",
  },
  {
    code: "E06",
    name: "Load failure message",
    description: "The red box that replaces the page when the dashboard's data cannot be loaded.",
    adjustments: [
      ["Wording", "How the original error is introduced."],
      ["Recovery", "Whether it offers to try again."],
    ],
    keywords: "error alert couldn't load broken server",
  },
  {
    code: "M01",
    name: "Activity spinner",
    description: "The turning ring that marks work in progress. It appears in badges, buttons, sign-in panels and matrix cells.",
    adjustments: [
      ["Speed", "How long one turn takes."],
      ["Size", "Its diameter beside the text."],
    ],
    keywords: "loading busy animation rotate checking progress",
    clip: true,
  },
  {
    code: "M02",
    name: "Details arrow",
    description: "The arrow beside a provider's name turns down while its account details open below.",
    adjustments: [
      ["Duration", "How long the turn takes."],
      ["Reveal", "Whether the details appear at once or unfold."],
    ],
    keywords: "expand collapse disclosure chevron animation",
    clip: true,
  },
  {
    code: "M03",
    name: "Window entrance",
    description: "How a window appears over the dimmed page, and leaves again.",
    adjustments: [
      ["Duration", "How long it takes to arrive and leave."],
      ["Backdrop", "How dark the page behind it becomes."],
    ],
    keywords: "dialog modal open close fade zoom overlay animation",
    clip: true,
  },
  {
    code: "M04",
    name: "Result message",
    description: "Slides in at the edge of the window to report the outcome of an action, then leaves by itself.",
    adjustments: [
      ["Lifetime", "How long it stays."],
      ["Place", "Which edge or corner it uses."],
    ],
    keywords: "toast notification snackbar popup alert",
    clip: true,
  },
];

export function matches(entry, query, group = "") {
  if (!entry.code.startsWith(group)) return false;
  const { code, name, description, adjustments, keywords = "" } = entry;
  const text = normalize([code, groups[code[0]], name, description, ...adjustments.flat(), keywords].join(" "));
  return normalize(query)
    .split(/\s+/)
    .every((word) => text.includes(word));
}

function normalize(text) {
  return text.toLowerCase().replaceAll(/[#-]/g, " ").trim();
}
