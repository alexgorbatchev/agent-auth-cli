// Codes are permanent. Requests, links and media files all refer to them.
export const title = "Agent-Auth Glossary";
export const intro =
  "Use a name or code to ask for changes, like “Make P01 denser.” Each example lists what you could change.";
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
      ["Emphasis", "The name is bold and the rest is small and gray; all of it could share one weight."],
      ["Contents", "It gives the version and what the page covers; the version could move to a menu."],
    ],
    keywords: "logo brand heading version app name top bar",
  },
  {
    code: "H02",
    name: "Live badge",
    description: "The green badge that says updates are arriving as they happen. It reads “Connecting” until the first one can.",
    adjustments: [
      ["Prominence", "A filled badge at all times; it could be a small dot, and grow only when something is wrong."],
    ],
    keywords: "connection status online indicator stream",
  },
  {
    code: "H03",
    name: "Reconnecting badge",
    description: "Replaces the Live badge when updates stop. A “Retry now” button beside it skips the wait for the next attempt.",
    adjustments: [
      ["Retry button", "It stands beside the badge; the badge itself could be the button."],
      ["Reach", "Only the header changes; the statuses below could fade as well, since they may be old."],
    ],
    keywords: "disconnected offline connection lost retry stream",
  },
  {
    code: "H04",
    name: "View buttons",
    description:
      "Open the SSH keys page, the Fleet upgrades window and the CLI tokens page. The button of the open page is filled. Upgrades appears on a hub only.",
    adjustments: [
      ["Selected look", "The open page's button is filled; it could be underlined like a tab."],
      ["Place", "In narrow windows the buttons take a second row; they could fold into a menu."],
    ],
    keywords: "navigation nav tabs menu toolbar ssh upgrades tokens",
  },
  {
    code: "H05",
    name: "Check all button",
    description: "Asks every provider for its current status. It is disabled during a check and when there is nothing to check.",
    adjustments: [
      ["Weight", "It is outlined like the view buttons; it could be filled as the main action."],
    ],
    keywords: "refresh reload update status recheck",
  },
  {
    code: "H06",
    name: "Theme menu",
    description: "Chooses the light, dark or system theme. A tick marks the current choice.",
    adjustments: [
      ["Form", "A menu of three choices; it could be one button that steps through them."],
    ],
    keywords: "dark mode light mode appearance color scheme dropdown",
  },
  {
    code: "P01",
    name: "Provider row",
    description: "One tool with its mark, account, status and buttons. A single dashboard stacks one row for each installed tool.",
    adjustments: [
      ["Density", "Account and time have a line of their own below name and status; everything could fit on one line."],
      ["Order", "Rows start in name order and the closest matches come first when filtering. Providers that need attention could come first."],
    ],
    keywords: "card tool list item codex claude github account",
  },
  {
    code: "P02",
    name: "Status badge",
    description:
      "Says how a provider stands: Signed in, Signed out, Check failed, or a spinner while it is checking, signing in or signing out. The line below tells when it was last checked.",
    adjustments: [
      ["Form", "A filled label with a word; it could be a colored dot with plain text."],
      ["Checked line", "Always there; it could appear only when the check is old."],
    ],
    keywords: "state label pill signed in signed out checking last checked time",
  },
  {
    code: "P03",
    name: "Account details",
    description: "The account, plan, workspace and sign-in type. Opens below a signed-in provider when its name is selected.",
    adjustments: [
      ["Layout", "One fact on each line; they could flow in two columns."],
      ["Contents", "Every known fact is listed; workspace and plan could share a line."],
    ],
    keywords: "expanded facts disclosure plan workspace email collapse",
  },
  {
    code: "P04",
    name: "Sign-in method menu",
    description: "Offers the ways to sign in when a provider has more than one, such as Codex. The usual method comes first.",
    adjustments: [
      ["Contents", "Only the name of each method; a line could explain when to use it."],
    ],
    keywords: "dropdown device code browser oauth login options",
  },
  {
    code: "P05",
    name: "Failed check message",
    description: "Explains below a provider why its status could not be read, and how to fix it.",
    adjustments: [
      ["Length", "The full error and its hint are shown; the hint could stay behind a “Details” button."],
      ["Place", "Below the provider's row; it could replace the account line."],
    ],
    keywords: "error alert red box problem expired hint",
  },
  {
    code: "P06",
    name: "Sign-out confirmation",
    description: "Asks before signing out and says who will be affected. It opens inside the row, and “Keep signed in” closes it.",
    adjustments: [
      ["Place", "It opens inside the row; it could be a window over the page, as for SSH keys."],
      ["Button order", "“Keep signed in” comes first; “Sign out” could."],
    ],
    keywords: "logout log out warning confirm are you sure",
  },
  {
    code: "P07",
    name: "Provider filter",
    description: "The search box above the provider rows or fleet columns. Type letters in order, like “istrk” for Issue Tracker, and the count shows how many providers match.",
    adjustments: [
      ["Matching", "Each word can match a name, command or alias. The filter could require whole words."],
      ["Shortcuts", "Press / to focus the box and Escape to clear it. Escape could also move focus to the list."],
    ],
    keywords: "search find fuzzy fzf narrow results slash clear issue tracker",
  },
  {
    code: "P08",
    name: "Account list",
    description:
      "The accounts a provider has stored, each on its own line below its row and aligned under the provider name. Accounts with the same display name show their native selector. The active saved account has an Active badge. Providers with native switching show a Switch button. For profiles selected through the host environment, the list names the setting to change. If an environment credential overrides the profiles, the list shows that instead of an Active badge.",
    adjustments: [
      ["Placement", "The list sits below the row; it could open with the account details."],
      ["Selection", "Switching is a button on each other account; it could be a menu on the active one."],
    ],
    keywords: "multiple accounts switch active profile stored selector",
  },
  {
    code: "P09",
    name: "Account switch result",
    description: "Confirms the switch or explains why it could not be verified. The message appears below the selected account when it remains in the list, or below the provider controls if the account disappears. The page scrolls to reveal feedback beneath the focused control when needed. A newer check clears the result.",
    adjustments: [
      ["Placement", "The result follows the account you selected; it could appear on the same line."],
      ["Feedback", "An error explains what failed; a native error can also include a recovery hint."],
    ],
    keywords: "switch confirmation failed status account",
  },
  {
    code: "S01",
    name: "Sign-in panel",
    description: "The numbered steps inside a provider's row. For a device sign-in, open the page, enter the one-time code, then approve access.",
    adjustments: [
      ["Steps", "All steps show at once; the second could wait until the page was opened."],
      ["Density", "Each step has its instruction above its buttons; they could share a line."],
    ],
    keywords: "login steps wizard instructions device approval",
  },
  {
    code: "S02",
    name: "One-time code",
    description: "The code to type on the provider's page, in large letters with a copy button.",
    adjustments: [
      ["Size", "Little larger than the text around it; it could fill the width of the panel."],
      ["Copying", "A separate button copies it; selecting the code itself could."],
    ],
    keywords: "device code user code copy otp verification",
  },
  {
    code: "S03",
    name: "Approval code field",
    description: "Takes the code or page address that some providers show after approval. Submit works once something is entered.",
    adjustments: [
      ["Layout", "Field, buttons and time left share a line; the field could have a line of its own."],
      ["Submitting", "It waits for the Submit button; pasting could be enough."],
    ],
    keywords: "paste input callback url authorization submit form",
  },
  {
    code: "S04",
    name: "Refused code message",
    description: "The red line below the field when a pasted code is not accepted. The field's border turns red as well. The sign-in stays open for another try.",
    adjustments: [
      ["Place", "Below the field; it could be a box above the steps."],
      ["Contents", "The provider's own words; a suggestion for what to try could follow."],
    ],
    keywords: "invalid input error wrong code validation",
  },
  {
    code: "S05",
    name: "Waiting line",
    description: "Shows that the dashboard is waiting for approval in the browser, with the time left and a Cancel button.",
    adjustments: [
      ["Countdown", "It always shows; it could appear only in the last minutes."],
      ["Cancel button", "At the far right; it could follow the text."],
    ],
    keywords: "timer expires in countdown pending spinner cancel",
  },
  {
    code: "S06",
    name: "Preparing notice",
    description: "Holds the panel's place for the moment before the sign-in page's address is known.",
    adjustments: [
      ["Height", "A single line that grows into the steps; it could already have their height, so that nothing jumps."],
    ],
    keywords: "starting loading sign-in page spinner",
  },
  {
    code: "S07",
    name: "Finishing notice",
    description: "Appears after a code is submitted, while the provider confirms the sign-in.",
    adjustments: [
      ["Contents", "It replaces the steps; they could stay, ticked off."],
    ],
    keywords: "exchanging completing verifying spinner few seconds",
  },
  {
    code: "S08",
    name: "Signed-in notice",
    description: "Confirms a finished sign-in and names the account. It stays until it is dismissed.",
    adjustments: [
      ["Lifetime", "It stays until dismissed; it could leave by itself after a few seconds."],
    ],
    keywords: "success done complete dismiss account",
  },
  {
    code: "S09",
    name: "Expired sign-in notice",
    description: "Says that a sign-in expired, failed or was cancelled, gives the reason, and stays until it is dismissed.",
    adjustments: [
      ["Next step", "It offers only “Dismiss”; it could have a “Try again” button."],
      ["Prominence", "Gray like any other notice; it could be red like a failed check."],
    ],
    keywords: "failed cancelled timeout error dismiss",
  },
  {
    code: "S10",
    name: "API key field",
    description: "A masked, one-time secret field inside a sign-in panel. It arrives with a link to the provider console where the key is created, hides what is typed, and leaves autocomplete off.",
    adjustments: [
      ["Steps", "The console link and key field share one numbered flow; the console could open without returning to the row."],
      ["Errors", "A refused key keeps the field open for one corrected try; the value is never shown again."],
    ],
    keywords: "secret password masked api key token autocomplete off opencode",
  },
  {
    code: "F01",
    name: "Fleet matrix",
    description: "The hub shows a row for each machine and a colored status under each provider. Filtering hides columns and keeps the machine totals unchanged.",
    adjustments: [
      ["Orientation", "Machines are rows and providers columns; they could be swapped."],
      ["Order", "By name; machines that need attention could come first."],
    ],
    keywords: "grid table hub overview hosts machines",
  },
  {
    code: "F02",
    name: "Status legend",
    description: "The line above the matrix that names its six states. The spinner means a check, sign-in, or sign-out is in progress. A bare dash marks a provider that is unavailable on that machine.",
    adjustments: [
      ["Place", "Above the matrix; it could be below, or open from a help button."],
    ],
    keywords: "key colors icons signed in signed out error in progress offline",
  },
  {
    code: "F03",
    name: "Provider column header",
    description:
      "A provider's mark and short name. Select it to see that provider on every machine. A tag above the mark says how a sign-in can be shared: fleet, sync or lease.",
    adjustments: [
      ["Tag", "A tag stands above the mark; it could show only when the pointer is on the column."],
      ["Name", "The short command name; it could be the full name, as in the provider rows."],
    ],
    keywords: "table heading badge fleet sync lease logo",
  },
  {
    code: "F04",
    name: "Machine label",
    description:
      "The name that starts a row, with a colored dot for the machine's worst status, its version, and how many providers are signed in. Select it to inspect the machine.",
    adjustments: [
      ["Second line", "Version and count; it could show the time of the last contact instead of the version."],
      ["Dot", "It takes the worst status of the row; it could show only whether the machine is connected."],
    ],
    keywords: "host name row heading dot count version",
  },
  {
    code: "F05",
    name: "Selected cell",
    description: "The outlined status whose provider is shown below the matrix. The rest of its row is tinted.",
    adjustments: [
      ["Reach", "The cell is outlined and its row tinted; the column could be tinted too."],
    ],
    keywords: "selection highlight focus active cell current",
  },
  {
    code: "F06",
    name: "Unavailable provider mark",
    description: "A bare dash for a provider that the machine has not enabled or does not have installed. It cannot be selected.",
    adjustments: [
      ["Symbol", "A dash; the cell could be empty, or offer to install the tool."],
    ],
    keywords: "missing unavailable dash empty cell",
  },
  {
    code: "F07",
    name: "Offline machine row",
    description: "A machine that lost its connection to the hub. Its row fades, its dot turns gray and every status shows a dash.",
    adjustments: [
      ["Statuses", "Replaced by dashes; the last known ones could stay, faded."],
      ["Place", "It keeps its place by name; offline machines could move to the end."],
    ],
    keywords: "disconnected unreachable gray host down",
  },
  {
    code: "F08",
    name: "Scroll hint",
    description: "Appears above the matrix when there are more columns than fit, mostly on a phone. Machine names stay in place while the rest scrolls.",
    adjustments: [
      ["Lifetime", "It stays as long as columns are hidden; it could leave after the first scroll."],
      ["Form", "A line of text; a fading edge could say the same."],
    ],
    keywords: "horizontal overflow more providers mobile swipe",
  },
  {
    code: "F09",
    name: "Machine inspector",
    description: "The card below the matrix for the selected cell. It names the machine and holds the provider's status and buttons.",
    adjustments: [
      ["Place", "Below the matrix; it could stand beside it in wide windows."],
      ["Contents", "One provider at a time; it could list every provider of the machine."],
    ],
    keywords: "details panel sidebar selected host",
  },
  {
    code: "F10",
    name: "Provider inspector",
    description: "Lists one provider on every machine that has it. Where a sign-in can be shared, a button above the list signs in or shares across the fleet. It replaces the machine inspector when a column header is selected.",
    adjustments: [
      ["Order", "By machine name; those that are signed out could come first."],
      ["Buttons", "Each machine has “Inspect”; it could have “Sign in” when signed out."],
    ],
    keywords: "column details across fleet list hosts inspect",
  },
  {
    code: "F11",
    name: "Sign-in queue bar",
    description: "Leads through signing in one machine after another. It counts the machines and offers to skip one or stop.",
    adjustments: [
      ["Progress", "A count in the text; it could be a bar, or list the machines that are left."],
      ["Place", "Above the provider in the inspector; it could stay at the top of the page."],
    ],
    keywords: "sequence next remaining skip stop progress",
  },
  {
    code: "D01",
    name: "Fleet sign-in window",
    description: "Chooses the machines that one Codex approval will sign in. Machines that are signed out start selected.",
    adjustments: [
      ["Selection", "Signed-out machines start selected; none could be."],
      ["Left out", "A line counts machines that can't be chosen; they could be listed, but disabled."],
    ],
    keywords: "dialog modal codex targets checkboxes across fleet",
  },
  {
    code: "D02",
    name: "Fleet approval step",
    description: "Follows the fleet sign-in window: one code and one page for all of the chosen machines.",
    adjustments: [
      ["Progress", "One line for the whole fleet; it could show each machine's state."],
    ],
    keywords: "dialog modal codex device code waiting approval",
  },
  {
    code: "D03",
    name: "Share credentials window",
    description:
      "Gives one machine's sign-in to others. If the selected source becomes unavailable, choose an available machine to continue. GitHub leases show the chosen machine's account and host. If that account changes, the window offers to close and check all machines before you confirm the account again. It says Lease for short-lived access that the owner renews, and Sync for a plain copy.",
    adjustments: [
      ["Source", "One menu above the list; it could be marked in the machine list itself."],
      ["Renewal note", "It starts closed; it could be plain text below the title."],
    ],
    keywords: "dialog modal lease sync copy source targets fleet",
  },
  {
    code: "D04",
    name: "Sharing results",
    description: "Replaces the machine list after credentials are shared, with the outcome for each machine. Failures are red and give a reason. When GitHub lease delivery is unconfirmed, the hub checks whether the target installed the credential. If a machine already has a GitHub lease, copy the sign-in command to replace it or choose different targets.",
    adjustments: [
      ["Order", "As the machines were chosen; failures could come first."],
      ["Next step", "The window only reports; a failed machine could have a “Try again” button."],
    ],
    keywords: "outcome leased synced failed report dialog",
  },
  {
    code: "D05",
    name: "Fleet upgrades window",
    description: "Compares each machine's version with the latest release. The hub has its own box above the list of machines, which uses the same names as the matrix. A scroll cue appears when more rows are below.",
    adjustments: [
      ["Layout", "Each machine has its versions below its name; versions could have a column of their own."],
      ["Scope", "Machines that are up to date are listed too; they could be folded away."],
    ],
    keywords: "dialog modal update version release hub",
  },
  {
    code: "D06",
    name: "Upgrade policy menu",
    description: "Sets how one machine is upgraded: automatically with the hub, by hand, or held at its version.",
    adjustments: [
      ["Form", "A menu for each machine; one setting could apply to the whole fleet."],
    ],
    keywords: "automatic manual pin dropdown select",
  },
  {
    code: "K01",
    name: "Key card",
    description: "One SSH key with its name and fingerprint, and every machine that has it. The arrow folds the machine list.",
    adjustments: [
      ["Fingerprint", "Shown in full; it could be cut in the middle."],
      ["Machine list", "It starts open while something can be unlocked; it could always start closed."],
    ],
    keywords: "ssh identity fingerprint group page",
  },
  {
    code: "K02",
    name: "Key state badge",
    description: "Says whether a key is loaded on a machine, not loaded, or has an unlock requested by an agent. The button beside it unloads or unlocks the key.",
    adjustments: [
      ["Form", "The badge names the state and the button the action; one switch could do both."],
    ],
    keywords: "loaded not loaded unlock requested unload status",
  },
  {
    code: "K03",
    name: "Coverage notice",
    description: "A gray box above the keys that names machines the page could not read, such as offline ones or ones without SSH access.",
    adjustments: [
      ["Grouping", "One box for each reason; one box could hold them all."],
      ["Place", "Above the keys; it could follow them."],
    ],
    keywords: "offline disabled alert info warning ssh access",
  },
  {
    code: "K04",
    name: "Agent sockets list",
    description: "Shows which SSH agent each machine uses. It starts closed at the end of the page. A machine with a remembered pin has a “Forget pin” button here.",
    adjustments: [
      ["Place", "At the end of the page; each key card could show its machines' sockets."],
    ],
    keywords: "socket path trust pin collapsed",
  },
  {
    code: "K05",
    name: "SSH summary",
    description: "The compact key list on the main page, for this machine or for the one selected in the matrix.",
    adjustments: [
      ["Detail", "One line for each key; it could be only the count until opened."],
    ],
    keywords: "ssh keys card main page host overview manage",
  },
  {
    code: "K06",
    name: "Unlock window",
    description:
      "Asks for a key's passphrase and the machines to unlock it on. A machine without a remembered pin has a field for it, so that the passphrase goes to the right place.",
    adjustments: [
      ["Order", "Machines, passphrase, then lifetime; the passphrase could come first."],
      ["Pin field", "Below its machine; it could open only when a pin is missing on submit."],
    ],
    keywords: "dialog modal passphrase password pin lifetime ssh",
  },
  {
    code: "K07",
    name: "Rename window",
    description: "Gives a key a readable name. On a hub the name applies to every machine that has the key.",
    adjustments: [
      ["Form", "A window; the name could be edited in place on the key card."],
    ],
    keywords: "dialog modal ssh key label edit name",
  },
  {
    code: "K08",
    name: "Unload confirmation",
    description: "Asks before a key is unloaded from a machine, and says that the key file stays.",
    adjustments: [
      ["Need", "It asks each time; unloading could happen at once, with a way to undo it."],
    ],
    keywords: "dialog modal alert ssh lock remove agent",
  },
  {
    code: "T01",
    name: "Token form",
    description: "Creates a token for a terminal, script or agent. It takes a name, a lifetime and a permission.",
    adjustments: [
      ["Layout", "The permission has a line of its own; all fields could share one."],
      ["Place", "Always open above the list; it could open from a “New token” button."],
    ],
    keywords: "create access key api name expires permission scope",
  },
  {
    code: "T02",
    name: "Example command",
    description: "Shows how the token will be used. It follows the chosen permission, and can be copied.",
    adjustments: [
      ["Timing", "Shown before a token exists; it could appear only with the new token."],
      ["Line breaks", "A long command wraps; it could scroll sideways."],
    ],
    keywords: "code snippet terminal copy cli usage",
  },
  {
    code: "T03",
    name: "New token box",
    description: "Shows a new token once, below the form, with buttons to copy the token and its command.",
    adjustments: [
      ["Place", "Below the form; it could be a window that must be closed on purpose."],
      ["Buttons", "Copying the token and the command weigh the same; one could lead."],
    ],
    keywords: "secret created copy once save reveal",
  },
  {
    code: "T04",
    name: "Active tokens list",
    description: "Every token that still works, with its permission, expiry date and a Delete button. The number beside the heading counts them.",
    adjustments: [
      ["Expiry", "An exact date; it could be the time that is left."],
      ["Order", "Oldest first; those that expire next could come first."],
    ],
    keywords: "existing revoke delete expires count",
  },
  {
    code: "T05",
    name: "Token deletion prompt",
    description: "Asks before a token is deleted, and says that everything using it loses access.",
    adjustments: [
      ["Safety", "One click deletes; it could ask for the token's name first."],
    ],
    keywords: "dialog modal alert revoke confirm remove",
  },
  {
    code: "E01",
    name: "Access gate",
    description: "Replaces the whole page for a browser without access. It takes the access link and says which command prints it.",
    adjustments: [
      ["Help", "One sentence with a command; it could link to a guide."],
      ["Place", "Near the top; it could be centered in the window."],
    ],
    keywords: "login unauthorized locked token link paste",
  },
  {
    code: "E02",
    name: "Rejected link message",
    description: "The red box in the access gate shown when a link does not work.",
    adjustments: [
      ["Place", "Below the field; it could be a line of text inside the card's heading."],
    ],
    keywords: "error invalid access link unauthorized alert",
  },
  {
    code: "E03",
    name: "No providers card",
    description: "Fills the page when no provider is enabled, with the setting that enables some.",
    adjustments: [
      ["Setup", "It explains a file to edit; it could offer the providers it found on the machine."],
    ],
    keywords: "empty state setup config onboarding first run",
  },
  {
    code: "E04",
    name: "Nothing installed note",
    description: "The dashed box shown when providers are enabled but none of their tools are on the machine.",
    adjustments: [
      ["Detail", "It doesn't name the missing tools; it could list them with a link to install each."],
    ],
    keywords: "empty state missing cli tools",
  },
  {
    code: "E05",
    name: "No machines note",
    description: "Takes the matrix's place on a hub that no machine has joined.",
    adjustments: [
      ["Setup", "It only says so; it could show the command that adds a machine."],
    ],
    keywords: "empty state hub enroll fleet first run",
  },
  {
    code: "E06",
    name: "Load failure message",
    description: "The red box that replaces the page when the dashboard's data cannot be loaded.",
    adjustments: [
      ["Recovery", "The page has to be reloaded; it could have a “Try again” button."],
    ],
    keywords: "error alert couldn't load broken server",
  },
  {
    code: "E07",
    name: "No matching providers",
    description: "A dashed box replaces the provider rows or fleet matrix when the filter matches nothing. Clear the filter to bring them back.",
    adjustments: [
      ["Recovery", "The clear button is in the filter. The message could also offer a button to show all providers."],
    ],
    keywords: "empty search zero results no matches filter",
  },
  {
    code: "M01",
    name: "Activity spinner",
    description: "The turning ring that marks work in progress. It appears in badges, buttons, sign-in panels and matrix cells.",
    adjustments: [
      ["Speed", "Steady and quick; it could be slower where work takes long."],
      ["Form", "A turning ring; it could be a pulsing dot."],
    ],
    keywords: "loading busy animation rotate checking progress",
    clip: true,
  },
  {
    code: "M02",
    name: "Details arrow",
    description: "The arrow beside a provider's name turns down while its account details open below.",
    adjustments: [
      ["Reveal", "Only the arrow moves and the details appear at once; they could unfold with it."],
    ],
    keywords: "expand collapse disclosure chevron animation",
    clip: true,
  },
  {
    code: "M03",
    name: "Window entrance",
    description: "How a window appears over the dimmed page, and leaves again.",
    adjustments: [
      ["Style", "It fades and grows a little; it could slide in from below."],
      ["Backdrop", "The page behind it dims; it could blur as well."],
    ],
    keywords: "dialog modal open close fade zoom overlay animation",
    clip: true,
  },
  {
    code: "M04",
    name: "Result message",
    description: "Slides in at the edge of the window to report the outcome of an action, then leaves by itself.",
    adjustments: [
      ["Lifetime", "It leaves after a few seconds; it could stay until dismissed."],
      ["Place", "The lower right corner; it could be the top, below the buttons that cause it."],
    ],
    keywords: "toast notification snackbar popup alert",
    clip: true,
  },
];
