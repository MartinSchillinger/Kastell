# Kastell

[![CI](https://github.com/MartinSchillinger/Kastell/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/MartinSchillinger/Kastell/actions/workflows/ci.yml)
[![Security](https://github.com/MartinSchillinger/Kastell/actions/workflows/security.yml/badge.svg?branch=main)](https://github.com/MartinSchillinger/Kastell/actions/workflows/security.yml)
[![CodeQL](https://github.com/MartinSchillinger/Kastell/actions/workflows/codeql.yml/badge.svg?branch=main)](https://github.com/MartinSchillinger/Kastell/actions/workflows/codeql.yml)
[![Latest release](https://img.shields.io/github/v/release/MartinSchillinger/Kastell?include_prereleases&sort=semver&label=release)](https://github.com/MartinSchillinger/Kastell/releases)
[![License: GPL-3.0](https://img.shields.io/github/license/MartinSchillinger/Kastell)](LICENSE)
[![Rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange?logo=rust)](rust-toolchain.toml)
[![Built with AI](https://img.shields.io/badge/built%20with-Claude-D97757)](#built-by-ai)
[![Support on Ko-fi](https://img.shields.io/badge/Ko--fi-support%20Kastell-FF5E5B?logo=ko-fi&logoColor=white)](https://ko-fi.com/martinschillinger)

Kastell is an open source desktop mail client written in Rust. It is built for
[Stalwart](https://stalw.art) and speaks [JMAP](https://jmap.io), so mail,
calendars and contacts sync over one protocol without extra setup.

> Status: early development. Releases are published as pre-releases.

## Built by AI

Transparency first: Kastell is developed entirely by AI. Every line of code,
every test and this README are written by Claude (Anthropic's AI model) in
pull requests. A human, Martin Schillinger, decides what gets built, tests the
app with his own mail server, reviews the pull requests and merges them.
Kastell is an open experiment in how far a carefully guided AI can take a
real desktop application. Please keep that in mind, and report anything that
looks wrong.

## Support

If you like Kastell and want to support its development, you can buy me a
coffee on [Ko-fi](https://ko-fi.com/martinschillinger). Thank you!

## Features so far

- Add accounts by email address: Kastell asks every source at once (the
  provider's configuration file from the IETF draft that Stalwart serves,
  DNS SRV and MX records, autoconfig, Thunderbird's provider database and
  `/.well-known/jmap`), shows each protocol it found (JMAP, IMAP + SMTP)
  with what it brings, and lets you choose. With one protocol it goes
  straight on. It prefers OAuth (authorization code with PKCE, browser
  sign-in) when the server offers it; password and app password sign-in is
  always available. For providers that want something done first (allowing
  IMAP in the web mail, a separate or an app password), it says what, before
  signing in and after a refused sign-in, with a link to the provider's
  own help page. Every server, port, security setting and user name can
  be typed in by hand, when adding the account and later on its
  "Connection" settings, together with push and how often all folders
  are checked.
- Several accounts side by side, mailboxes cached locally in SQLite. Each
  can have a name of its own, which only you see; without one it goes by
  its email address. The settings list the accounts under "Accounts", with
  an icon for how each connects, and fold their sections away. Drag an account
  in the sidebar or in the settings to change the order; meanwhile all are
  folded. The context menu does the same for the keyboard.
- All inboxes in one list: with several accounts, "All inboxes" at the top
  of the sidebar shows the mail of all of them, newest first, with a dot in
  the color of the account on every message. Answers, moving, deleting and
  the search work in the account each message belongs to. An account that
  cannot be reached is named above the list, and the others go on. Folders
  others share stay out of it. Kastell starts with this list if it was
  open last.
- Snooze messages: "Snooze …" (Ctrl+Shift+H) takes messages out of the inbox
  until this evening, tomorrow, the weekend, next week or any date and
  time. Then they are back on top of the inbox, marked, with a notification.
  "Snoozed" in the sidebar lists them with their time, where it can be
  changed or cancelled. The times are kept on this device only and nothing
  changes on the server: other programs still show the messages in the
  inbox. Kastell has to run for them to return, in the tray is enough;
  otherwise they return the next time it starts. A new answer brings the
  conversation back early.
- The cache makes room by itself: of messages older than a year, unless
  opened in the last 30 days, only the text stays on the device. The search
  still finds them, and opening one fetches the rest from the server again.
- Changes arrive by push: over a WebSocket (RFC 8887) when the server offers
  one, otherwise over the JMAP event source.
- Contacts from the server's address books (JMAP for Contacts): search,
  create, edit and delete them, write to them, and get them suggested while
  typing recipients (the arrow keys and Enter choose one). Cards keep everything Kastell does not edit. The
  context menu of a contact writes to it, copies its addresses and numbers,
  edits and deletes it, or acts on all chosen contacts.
- Recipients show as pills that a click on the × or Backspace removes and a
  double click corrects. People from the contacts have another color than
  those who are not in them.
- Choose several mails or contacts like files in Windows Explorer: Shift
  chooses everything in between, Ctrl (Cmd on macOS) adds or takes out one,
  Ctrl+Shift adds a range. While anything is chosen, a click anywhere on a
  row adds it or takes it out; Escape ends the choice.
- The mail list says "Yesterday" or the weekday where a date takes longer to
  read, and headings group it into today, yesterday, this week and so on.
- The standard folders (inbox, sent, trash …) have the same name in every
  account, in the language of Kastell. The server keeps its own names.
- Arrange the folders of an account by dragging them: between two folders to
  change the order, onto a folder to move them into it. A folder that stays
  under the dragged one for a moment opens. The context menu does the same
  for the keyboard. JMAP accounts keep the order on the server; IMAP and
  Microsoft accounts and folders others share have none there, so Kastell
  keeps it on the device.
- Hide folders you hardly need: "Hide folder" in the context menu takes a
  folder and its subfolders out of the sidebar. A line below the other
  folders shows how many are hidden and their unread mail, and opens them;
  search, moving and filters still know them. This is kept on the device
  only, so other mail programs still show the folder.
- Calendars from the server (JMAP for Calendars): a week view, and events
  you can create, edit, repeat and delete. Repeating events are expanded by
  Kastell itself, so every server shows them the same way. Events move
  between calendars, also to a calendar of another account (they are
  created there and deleted where they were; participants stay behind).
- German, English, Spanish, French, Italian, Polish and Brazilian Portuguese:
  Kastell follows the language of the system, and speaks English where that
  one is not translated yet. Settings › Language picks another one at any
  time, without a restart. Dates and sizes are written as in that language.
- Vacation reply and simple filters ("mail from … goes to folder …, mark as
  read, star"), kept on the server (JMAP VacationResponse and Sieve), so they
  work while Kastell is closed. Filters go on during an absence, also those
  of another program.
- System notifications for new mail while Kastell is in the background; a
  click opens the conversation. On Windows and Linux they have up to three
  buttons, chosen in the settings (by default mark as read, archive and
  delete), that act on the new message without opening Kastell. On Linux
  the desktop has to support buttons on notifications.
- An icon in the system tray (notification area, menu bar, or a
  StatusNotifierItem on Linux) with a gold dot and tooltip count for unread
  mail. While it is there, closing the window keeps Kastell running in the
  background; new mail is still announced, and the tray menu opens Kastell,
  writes a new message or quits.
- Kastell can start with the system, when you sign in to the computer.
  Settings › Window and notifications switches it on and chooses whether the
  window opens then or Kastell stays in the tray. The entry of an AppImage
  follows the file: if it was moved or replaced, starting it once is enough.
- Web addresses (`https://…`, `www.…`) typed or pasted into messages, event
  descriptions and signatures become links. "Remove link" in the link bar
  takes one off for good. Event descriptions over CalDAV stay plain text.
- Kastell can be the system's mail program. Settings › Default program sets
  it on Linux and macOS (which asks first), and opens the right page of the
  settings on Windows, where only the user may choose. Mail links open a new
  message, also when Kastell is already running.
- Search everything from one dialog: the magnifier at the top of the icon bar,
  or Ctrl+Shift+F (Cmd+Shift+F on macOS), looks through mail, contacts,
  calendars and files. The results are grouped by kind and can be narrowed to
  one. It starts in the selected account, or with all accounts while "All
  inboxes" is open. What is on the device is found while typing, also offline;
  the mail and file servers add what only they know, and Kastell says when one
  does not answer.
- The navigation bar on the far left opens to show the names of its entries
  next to the icons, and Kastell remembers whether it is open.
- Keyboard shortcuts and a command palette (Ctrl+K or Ctrl+Shift+P, Cmd on
  macOS) that lists every command with its shortcut. F1 shows all shortcuts,
  and Settings › Keyboard shortcuts changes them. Ctrl+W closes what is on
  top and asks before it closes something unsaved, Ctrl+Enter sends or saves,
  Ctrl+S saves the draft, Delete, Ctrl+Shift+V and Ctrl+Shift+J delete, move
  and report mail, Ctrl+Z undoes deleting, snoozing and changing a setting, and
  Ctrl+Q quits.
- Access keys: while Alt (Option on macOS) is held, every button shows a letter
  and every folder, message or other entry a number. Typing it does what a
  click there does. In a text field on macOS, Option types characters as usual.
- Print with Ctrl+P (Cmd+P on macOS): the open conversation or one message of
  it, the calendar as it is shown, a single event, and contacts. Kastell opens
  the pages in the web browser, whose print dialog also saves them as a PDF.
  They go there over a one-time address on your own computer, are not written
  to a file, and load nothing from the internet: images that Kastell blocks
  stay blocked on paper too.
- HTML mail looks as its sender designed it: columns, cards, buttons, colors
  and text sizes, without a web view and without running or loading anything.
  In a dark theme light areas turn dark and text stays readable.
- Works with screen readers and the keyboard alone: every control has an
  accessible name and role, Tab reaches lists and navigation, and Enter or
  Space presses them. A UI test checks every view for this.
- OpenPGP: create or import a key per account, sign and encrypt messages
  (PGP/MIME with protected subject), and read encrypted and signed mail,
  including inline PGP from older clients. Secret keys never leave the
  device; they are locked with a password from the system keychain.
  Tested against GnuPG in both directions. Keys of others are found
  automatically: from Autocrypt headers (Kastell sends its own along), from
  contact cards, and on request from the recipients' Web Key Directory. The
  reader says whether the signer is the sender and whether the key is
  verified or only came along with mail.
- Drafts of encrypted messages are stored on the server encrypted as well,
  for your own key only. Images from the internet are never loaded in
  encrypted messages.
- Files dragged from the file manager onto a new message are attached. For
  images (PNG, JPEG, GIF, WebP) Kastell asks whether to embed them in the text,
  where they were dropped, or to attach them. Images over 10 MB are attached
  without a question. Saved drafts and forwarded messages keep the images in
  their text.
- Attachments open as read-only copies in a private folder that Kastell
  empties when it quits. Save an attachment to change it.
- S/MIME: import your certificate and key from a .p12 file, sign and
  encrypt with it, and read S/MIME mail. Certificates of others are learned
  from mail with a trusted signature of its sender or imported; signatures are checked against the public
  CAs and any CA you import. When an account has both OpenPGP and S/MIME,
  a switch in the editor picks one; replies follow the original. Tested
  against OpenSSL in both directions.
- Encryption at rest on Stalwart: from the encryption settings, the server
  can be told to encrypt every incoming message with the account's own
  OpenPGP key or S/MIME certificate before storing it. Kastell decrypts
  that mail like any other encrypted mail. If the server turns it off on
  its own (Stalwart 1.0.2 did so on upgrade), Kastell says so and offers
  to turn it back on.
- The account settings show how much of the server's storage the account
  uses (JMAP Quotas, or IMAP QUOTA), mail and files together where the
  server counts them together. From 80 % on a bar shows in the sidebar,
  from 90 % on a warning once a day.
- Files on Stalwart (JMAP File Storage): a "Files" section with folders,
  upload (also by drag & drop), download, rename, move, delete and a
  search the server runs over names and contents. Attachments can be
  saved to files, and files attached to new messages, without a
  download.
- Read receipts (RFC 8098): a new message can ask for one. When a message you
  received asks for one, Kastell asks you whether to send it. Per account you
  can choose to always send them (Kastell still asks if the receipt would go to
  someone other than the sender) or never. Exchange sends the receipt by itself
  as soon as such a message is read, so on Microsoft accounts the message stays
  unread until you have answered.
- One-time codes are recognised in messages in every language Kastell speaks
  and marked with a copy icon: a click copies the code, and so does
  Ctrl+Shift+C.
- Meeting invitations show as a card in the message with Accept, Maybe and
  Decline. The answer goes into the calendar and to the organizer (the
  server sends it); cancelled meetings can be removed from the calendar.
- "Report spam" and "Not spam" in the toolbar, the context menu and for
  several conversations at once. They set `$junk`/`$notjunk` and move the
  mail, so Stalwart's spam filter learns from them.
- Links in messages have a menu of their own: open in the browser, copy the
  link with its text or only its address; for email addresses write a
  message, for phone numbers call.
- Quick actions: under the mouse, a row of the message list shows small
  buttons in place of the time (by default star and delete; reply, reply
  all, read/unread, archive and spam can be added under Appearance).
- Deleted messages leave the list at once, so many can be deleted quickly. A
  notice counts them and brings them back with "Undo" for ten seconds. In
  the trash, Kastell asks before it deletes for good.
- Passwords and tokens are kept in the system keychain.
- Light and dark appearance that follows the operating system.
- Text size: small, medium or large (Settings › Appearance), for all of Kastell
  including opened messages
- The general settings are one page, and so are those of each account. The menu
  beside it leads to a section and marks the one on screen; the theme editor
  and the list of keyboard shortcuts open in its place. What an account keeps
  on its server loads when its section comes into view.
- Most settings apply at once. A short notice says that a change is saved, and
  "Undo" takes it back for ten seconds, also for senders, the absence reply
  and filters on the server. What is typed and not saved yet stays until
  Kastell quits, except passwords; the settings menu marks it.
- Themes like in a code editor: Kastell and Stalwart (in the colors of stalw.art) in light and dark, One Dark Pro, Monokai, Dracula, Nord, GitHub, Solarized and One Light built in; import, export and customize themes as JSON files (format of Zed and GPUI).
- AI assistants such as Claude can use your mail, calendars, contacts and files through MCP (see below).
- Installers for Windows, macOS and Linux, and automatic updates (see below).

## Layout

| Path | Contents |
| --- | --- |
| `crates/kastell-core` | UI-independent core: discovery, OAuth, JMAP client, accounts, cache, keychain |
| `crates/kastell-desktop` | The desktop app, built with [GPUI](https://www.gpui.rs) via `gpui-kit` |
| `crates/kastell-mcp` | `kastell-mcp`, the MCP server for AI assistants |
| `scripts/` | Helpers for CI and local testing |

## Building

Kastell needs Rust 1.100 or newer. Install Rust with [rustup](https://rustup.rs);
`rust-toolchain.toml` then selects the right version on the first build.

### Linux

GPUI needs a C compiler, `pkg-config` and the development files of a few
system libraries (fontconfig, freetype, xkbcommon, Wayland, Vulkan, X11/xcb,
zstd, ALSA, OpenSSL, D-Bus). The script installs them with apt, dnf, pacman
or zypper:

```sh
scripts/install-linux-deps.sh           # install (asks for sudo)
scripts/install-linux-deps.sh --check   # only list what is missing
```

A build error such as `The system library 'fontconfig' required by crate
'yeslogic-fontconfig-sys' was not found` means these packages are missing.

### macOS

Install Xcode from the App Store (not only the Command Line Tools), open it
once to accept the licence, then run `sudo xcode-select -s /Applications/Xcode.app`.
GPUI compiles its Metal shaders with the `metal` tool that comes with Xcode.

### Windows

Install the [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/#build-tools-for-visual-studio-2022)
with the workload "Desktop development with C++" (MSVC and the Windows SDK).
rustup offers to install them on first setup.

### Run

```sh
cargo run -p kastell-desktop --release
```

Supported platforms: Windows 10 and 11, macOS 13 or newer, current Linux
distributions; each on x86_64 and ARM64.

## Logs and bug reports

Kastell writes a daily log file to the `logs` folder next to its database
(Linux `~/.local/share/Kastell/logs`, Windows `%LOCALAPPDATA%\Kastell\logs`,
macOS `~/Library/Application Support/Kastell/logs`) and keeps seven days.
Passwords and tokens are filtered out of every line. A crash is also written
as a crash report to `logs/crashes`, and Kastell mentions it on the next
start.

Settings › About Kastell turns on detailed logging, opens the log folder and
exports a bug report: one text file with version, system, the latest crash
reports and the end of the log, to attach to an issue. `KASTELL_LOG`
(e.g. `KASTELL_LOG=debug`) overrides the level.

## Install and update

Each release on GitHub has installers:

| System | File | Updates |
| --- | --- | --- |
| Windows | `Kastell_<version>_<arch>-setup.exe` | automatic |
| macOS | `Kastell_<version>_<arch>.dmg` | automatic |
| Linux | `kastell_<version>_<arch>.AppImage` | automatic |
| Debian, Ubuntu | `kastell_<version>_<arch>.deb` | download the new package |
| Fedora, RHEL 10, openSUSE | `kastell-<version>-1.<arch>.rpm` | download the new package |

Install the packages with the package manager, so that it adds the libraries
Kastell needs:

```sh
sudo apt install ./kastell_*.deb                            # Debian, Ubuntu
sudo dnf install ./kastell-*.rpm                            # Fedora, RHEL
sudo zypper install --allow-unsigned-rpm ./kastell-*.rpm    # openSUSE
```

The RPM package is not signed with a GPG key yet, which zypper would otherwise
ask about. All Linux files need glibc 2.39 or newer, so they do not run on
RHEL 9 or openSUSE Leap 15.

The installers are not code-signed yet, so Windows SmartScreen warns on first
start, and macOS blocks it.

### On a Mac

Take the `.dmg` with `aarch64` in its name for Apple silicon (M1 and newer),
`x64` for Intel. Kastell has no Apple developer certificate and is not
notarized by Apple. That has two effects:

- **The first start is blocked.** Drag Kastell from the disk image to
  *Applications* and open it there. macOS says that it cannot check the app.
  Close the message, open System Settings › Privacy & Security, scroll down to
  Security, click *Open Anyway* and confirm. The button is there for about an
  hour after the attempt. This is needed once, not after updates. On macOS 13
  and 14, right-click, *Open* works too.
- **After every update, macOS asks for the keychain.** For macOS each version
  is a different program, so it asks whether Kastell may read the passwords
  that the previous version stored. Enter your Mac login password and click
  *Always Allow*. This comes once per stored password and version, and once
  for `kastell-mcp`, if you use it.

Kastell updates itself only once it is in *Applications* or another folder.
Started from the disk image, it links to the download page instead.

### Updates

Kastell looks for a new version 10 seconds after start and then every six
hours. It reads `latest.json` from the `updates` release. A bar at the top
offers the new version; Kastell downloads it, checks its signature against
the key built into the program, installs it and restarts. Settings → About
Kastell shows the version and has a "Check for updates" button (also in the
command palette); it offers a version again that was put off with "Later". Set
`KASTELL_NO_UPDATES=1` to turn the checks off; developer builds never check.

When an update changes the database, Kastell first saves a copy of it next to
the database, named `kastell.db.before-update-v…`. Only the newest copy is
kept. It is deleted after 30 days, or as soon as you remove an account. An
older Kastell does not open a database that a newer version has changed.

What you chose in the app (appearance, language, layout and so on) is in
`settings.json` next to the database. Versions before 0.11.8 had a small file
for each of these; Kastell takes them over once and deletes them after 30 days,
or as soon as you remove an account.

### Publishing a release

1. Raise `version` in the workspace `Cargo.toml` and merge that.
2. Tag the merge commit, e.g. `git tag v0.2.1 && git push origin v0.2.1`.
   Without a computer: in GitHub (also the mobile app) open Actions, Release,
   *Run workflow* on `main` and tick *publish*. The workflow then creates the
   tag itself.

The release workflow then builds the installers, signs the update packages and
runs every check of the CI workflow on the same commit. Only if all of that
worked, it publishes a pre-release and points the `updates` release at the new
`latest.json`. Started without *publish*, it does the same but publishes
nothing.

The macOS packages do not hold up the others. They join the release and
`latest.json` once they are built and tested on a Mac. If GitHub has no Mac free
and cancels them, the workflow `Retry macOS` starts them again, up to six
attempts. After that, open the run and choose *Re-run failed jobs*.
Until then Macs are offered no update, and the website needs a new build
afterwards to link the `.dmg` files.

The signing key lives only in the
repository secrets `CARGO_PACKAGER_SIGN_PRIVATE_KEY` and
`CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD`. Its public half is
`crates/kastell-desktop/update-key.pub`. Installed copies accept no update
signed with another key, so keep a backup of the private key.

### Taking back a bad release

Installed copies only ever move to a higher version, so a bad release is
replaced by a newer one, never by deleting it.

1. Stop it from spreading: download `latest.json` from the last good release
   and upload it to the `updates` release in place of the one there, or run

   ```sh
   gh release download v0.2.0 --pattern latest.json
   gh release upload updates latest.json --clobber
   ```

   Whoever has not updated yet stays on the good version.
2. Fix the problem on `main`, or revert the change that caused it. Keep its
   database migrations: databases that went through them cannot go back.
3. Raise the version above the bad one and publish as usual. Everybody gets
   it, also those who have the bad release.

## AI assistants (MCP)

`kastell-mcp` is a [Model Context Protocol](https://modelcontextprotocol.io)
server. Assistants such as Claude Desktop start it and talk to it over stdio.
It uses the same database and keychain as Kastell, so it sees the accounts
you added there.

Tools:

- Mail: `list_accounts`, `list_mailboxes`, `list_messages`, `search`,
  `read_thread` (decrypts OpenPGP and S/MIME mail and checks signatures),
  `read_attachment`, `create_draft`, `forward_message`, `send_draft` (also
  delayed, for JMAP accounts), `cancel_send`, `discard_draft`,
  `delete_thread`, `mark_threads`, `move_threads`, `mark_junk`,
  `create_mailbox`, `rename_mailbox`, `delete_mailbox`
- Calendars: `list_calendars`, `list_events`, `create_event`, `update_event`,
  `move_event` (also to another account),
  `delete_event`, `read_invitation`, `answer_invitation`
- Contacts: `search_contacts`, `create_contact`, `update_contact`,
  `delete_contact`
- Vacation reply and filters: `get_vacation`, `set_vacation`,
  `list_filters`, `set_filters`
- Files, for accounts that keep files on the server: `list_files`,
  `search_files`, `read_file`, `attach_file`, `save_attachment`,
  `create_folder`, `upload_file`, `rename_file`, `move_files`, `delete_files`

Assistants cannot change account security (passwords, app passwords,
two-factor), sharing, encryption keys or the list of accounts.

Each account has its own setting in Kastell (account settings, "AI
assistants"):

| Setting | Assistants may |
| --- | --- |
| Off (default) | not see the account |
| Read only | list mailboxes, read and search messages and attachments, list calendars, events and invitations, find contacts, read the vacation reply and filters, list, search and read files |
| Drafts and changes | also write and forward drafts, mark, move and sort messages, manage folders, contacts and files, and ask for the changes below |

Sending, deleting (messages, folders, drafts, contacts, events, files),
adding, changing or answering events and changing the vacation reply or
filters always need your confirmation: Kastell shows a bar at the top of its
window with *Allow* and *Decline*, for a message to send together with its
text and the names of its attachments. Kastell must be running for
that; a request nobody answers expires after five minutes.

To set up Claude Desktop, copy the entry shown in the account settings into
`claude_desktop_config.json` and restart Claude. It looks like this, with the
path to `kastell-mcp` next to the Kastell program:

```json
{
  "mcpServers": {
    "kastell": { "command": "/path/to/kastell-mcp" }
  }
}
```

Build it with `cargo build -p kastell-mcp --release`; the installers put it
next to `kastell`.

## Tests

```sh
cargo test --workspace
```

Integration tests run against a real Stalwart server in Docker:

```sh
eval "$(scripts/stalwart-test-server.sh | sed 's/^/export /')"
cargo test -p kastell-core --test stalwart
cargo test -p kastell-mcp --test stalwart --test stalwart_changes
cargo test -p kastell-desktop --test ui
scripts/stalwart-test-server.sh stop
```

GitHub Actions runs formatting and Clippy on Linux and all tests on Linux and
Windows for every pull request and every push to `main`. Pushing a tag such as
`v0.6.1` builds Kastell for Linux, Windows and macOS and publishes the packages
as a GitHub pre-release (see above).

macOS is tested only by the release workflow, because GitHub often has no Mac
free for a long time. A fault that shows only on a Mac therefore comes to light
at the release. To look for one earlier, start the workflow `Release` by hand on
any branch without *publish*: it builds and tests on a Mac and publishes
nothing.

### Security checks

The `Security` workflow runs on every push and every morning:

- `cargo deny check` checks advisories, licenses (all must be compatible with
  GPL-3.0) and crate sources. Configuration: `deny.toml`.
- `cargo audit` checks `Cargo.lock` against the RustSec database and fails on
  any advisory not ignored with a reason in `.cargo/audit.toml`.

Install both with `cargo install --locked cargo-deny cargo-audit` to run them
locally. CodeQL scans the Rust code and the workflows, and Dependabot opens
grouped update PRs every Monday.

## License

Kastell is licensed under the [GNU General Public License v3.0](LICENSE).
Contributions require signing a Contributor License Agreement, which will be
set up before the first external contribution is accepted.
