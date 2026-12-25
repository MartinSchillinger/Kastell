# Rules for working on Kastell

Kastell is a desktop mail client in Rust. People keep their real mail,
calendars and contacts in it, so losing or silently changing their data is the
worst thing it can do. README.md covers features, building and releases; this
file holds the rules that are easy to miss.

These rules win over the example of existing code. Where older code breaks
one, don't copy it: fix it if it is part of your task, otherwise report it.

## Data and errors

- **Never only log an error that affects the user's data or sending.** The user
  has to see it, in every language, and what they wrote has to survive it. In
  the desktop app use `core_try` or the helpers in `toast.rs`.
- **Don't turn an error into "nothing there".** `unwrap_or_default()`, `.ok()`
  and `let _ =` on a database or server result need a reason why the user
  misses nothing. An empty list must mean that the list is empty.
- **Store before you promise.** Work the user considers done ("sent", "saved")
  must not exist in memory only. It has to survive quitting and a crash.
- **Never overwrite or delete unseen changes.** Send the version you last read
  with every change (`If-Match` or the protocol's equivalent), and check that
  an id still means the same object. Report a conflict instead of forcing the
  change through.

## Network

- **Every wait has a time limit**: connecting, TLS, signing in and each
  command, not only the first step. Limit the time without progress, so that a
  large transfer that is still running is not cut off. After a timeout, drop
  the connection.
- **Build HTTP clients with `kastell_core::http::client`**, or set limits
  yourself where that does not fit.
- **Passwords and tokens go only over encrypted connections**, and never into
  the database, logs or error texts. They belong in the keychain
  (`secrets.rs`). The only exception to encryption is the same machine.
- Treat everything from a server or a message as untrusted input.

## Structure

- `kastell-core` knows nothing about the user interface. Logic belongs there,
  so that the app and `kastell-mcp` share it.
- Mail goes through the `MailBackend` trait. A new mail feature has to work, or
  be hidden through `Capabilities`, for JMAP, IMAP and Microsoft Graph.
- The app and `kastell-mcp` open the same database at the same time, possibly
  in different versions. Add migrations at the end of `MIGRATIONS` in
  `store.rs` and never change a released one.
- User-visible text goes into every language in `locales/`; a test fails if one
  lacks it. How a language writes dates and sizes is in `format.rs`.
- Every control has an accessible name and works with the keyboard. Clickable
  elements Kastell draws itself need `.pressable(cx)`.
- Code must keep building on Windows, macOS and Linux. CI tests Windows and
  Linux only; macOS is built and tested at a release. For code that is special
  to macOS, start the `Release` workflow on your branch without *publish*, or
  say in the pull request that it was not tested there.

## Tests

- A bug fix starts with a test that fails without the fix.
- A new feature also gets tests for what goes wrong: offline, a server that
  stops answering, a refused change, and quitting halfway, as far as they
  apply. `wiremock` plays the HTTP server.
- Before pushing, run what CI runs:

  ```sh
  cargo fmt --all --check
  RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --locked
  cargo test --workspace --locked
  ```

- Tests that need Stalwart **skip themselves and still pass** when no server is
  configured, unless `KASTELL_TEST_REQUIRE_SERVER` is set, as in CI. For
  changes to protocols or the user interface, start one as described in
  README.md under "Tests", or say in the pull request that they did not run.
- Say in the pull request what was not tested, for example on real Windows.

## Issues, pull requests, releases

- Issues, pull requests, commits and code comments are in English.
- Every piece of work has an issue with the milestone and the label of its
  target version (such as `0.11.3`). The pull request gets the same milestone
  and label and says `Closes #n`. Create a missing label.
- One topic per pull request, always against `main`. Martin merges.
- The version in `Cargo.toml` changes only in a pull request of its own, once
  everything planned for that version is merged.
- This repository is public. Report security problems to Martin privately, and
  keep the details out of issues, pull requests, commits and this file until a
  release with the fix is out.
- Update README.md when a feature it describes changes.
