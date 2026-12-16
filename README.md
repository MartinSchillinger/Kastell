# Kastell

Kastell is an open source desktop mail client written in Rust. It is built for
[Stalwart](https://stalw.art) and speaks [JMAP](https://jmap.io), so mail,
calendars and contacts sync over one protocol without extra setup.

> Status: early development. Adding accounts and listing mailboxes works.
> See the project plan for what comes next.

## Features so far

- Add accounts by email address: Kastell finds the server via DNS SRV,
  autoconfig and `/.well-known/jmap`, and prefers OAuth (authorization code
  with PKCE, browser sign-in) when the server offers it. Password and app
  password sign-in is always available, and the server address can be
  entered by hand.
- Several accounts side by side, mailboxes cached locally in SQLite.
- Passwords and tokens are kept in the system keychain.
- Light and dark appearance that follows the operating system.
- German and English user interface.

## Layout

| Path | Contents |
| --- | --- |
| `crates/kastell-core` | UI-independent core: discovery, OAuth, JMAP client, accounts, cache, keychain |
| `crates/kastell-desktop` | The desktop app, built with [GPUI](https://www.gpui.rs) via `gpui-kit` |
| `scripts/` | Helpers for CI and local testing |

## Building

Kastell needs Rust 1.100 or newer (`rust-toolchain.toml` selects it).

```sh
# Linux only: system libraries for GPUI
scripts/install-linux-deps.sh

cargo run -p kastell-desktop --release
```

Supported platforms: Windows 10 and 11, macOS 13 or newer, current Linux
distributions; each on x86_64 and ARM64.

## Tests

```sh
cargo test --workspace
```

Integration tests run against a real Stalwart server in Docker:

```sh
eval "$(scripts/stalwart-test-server.sh | sed 's/^/export /')"
cargo test -p kastell-core --test stalwart
cargo test -p kastell-desktop --test ui
scripts/stalwart-test-server.sh stop
```

GitHub Actions runs formatting, Clippy and all tests on Linux, macOS and
Windows for every push. Pushing a tag such as `v0.1.0` builds Kastell for all
six platform targets and publishes them as a GitHub release.

## License

Kastell is licensed under the [GNU General Public License v3.0](LICENSE).
Contributions require signing a Contributor License Agreement, which will be
set up before the first external contribution is accepted.
