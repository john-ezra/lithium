# Developing Lithium

Build, test, and package Lithium from source. Read [CONTRIBUTING.md](../CONTRIBUTING.md) before opening a pull request, the [Technical Manual](TECHNICAL.md) for everyday usage and configuration, and [Releasing Lithium](RELEASING.md) for release channels and signing.

<a id="layout"></a>
## Workspace layout

Nine crates share the root Cargo workspace. `apps/gui` and `apps/ios` live in separate Cargo workspaces to isolate Rust `1.100+` and UniFFI.

| Path | Package | Role |
| --- | --- | --- |
| `crates/daemon` | `lithiumd` | Daemon binary: `claude`, `codex`, `antigravity`, MCP tools, storage, terminals, browser sessions, Git, Linear, pairing, and services |
| `crates/protocol` | `lithium-protocol` | Line-delimited JSON protocol types with no I/O |
| `crates/local` | `lithium-local` | Local socket resolution, connection setup, and OS peer credentials |
| `crates/remote` | `lithium-remote` | Encrypted peer and phone transport, handshakes, and streams |
| `crates/client` | `lithium-client` | Shared client logic: state, commands, key routing, layout, search, settings, and Panel tones |
| `crates/update` | `lithium-update` | Ownership detection across script, mise, and Mac app, plus update planning and cleanup |
| `crates/reach` | `lithium-reach` | Linux runtime filesystem and network sandbox checker in `crates/reach/src/allowed.rs` |
| `crates/testing` | `lithium-testing` | Test helpers, excluded from shipping binaries |
| `apps/tui` | `lithium` | Terminal interface on OpenTUI |
| `apps/gui` | `lithium-gui` | Desktop app on GPUI, separate workspace |
| `apps/ios` | `lithium-bridge` | iPhone app in SwiftUI and UniFFI bridge, separate workspace |

<a id="building"></a>
## Building and running from source

Running any `bin/*` script requires Node.js on `PATH`. CI runs Node 26, and you don't need npm.

Before your first build or run, fetch OpenTUI's prebuilt native library into `.native/opentui/`. The script verifies the archive against a pinned SHA-256 and skips re-downloading when the matching version is already in place.

```sh
bin/fetch-opentui
```

### Running the daemon and terminal app

Start `lithiumd` in one terminal:

```sh
cargo run --bin lithiumd
```

Start the terminal interface in a second terminal:

```sh
cargo run --bin lithium
```

Pass `-- --agent test` to try the interface against the built-in `test` agent without signing in to a provider.

### Building packages

Release targets are `linux-x64`, `linux-arm64`, `macos-arm64`, and a combined `windows-x64` archive. Both interfaces dynamically link OpenTUI's shared library instead of its static archive so users can replace its LGPL FFmpeg component.

| Command | Output |
| --- | --- |
| `bin/package` | Local dev build of `lithiumd` and `lithium`, or a combined archive on Windows |
| `bin/package lithiumd 0.31.0` | Single daemon archive and `.sha256` in `target/dist/` |
| `bin/package lithium 0.30.0` | Single terminal archive and `.sha256` in `target/dist/` |
| `bin/package-gui 0.30.0` | Desktop archive and `.sha256` in `target/dist/`; requires Rust `1.100+`, see [The desktop app](#the-desktop-app) |
| `bin/mac-app <gui-dir> <daemon-dir> <tui-dir> [<components>]` | Combined macOS `Lithium.app` archive and `.dmg` in `target/dist/` |

`bin/crate-notices` reads Cargo JSON build output on stdin and collects third-party notices offline, including MPL source links. When a crate ships without a top-level license file, add `licenses/<crate>-<version>` with the upstream URL on line 1.

On macOS, `bin/package` wraps `lithiumd` inside `lib/Lithium.app` so macOS grants folder permissions and Login Items against the app identifier across upgrades. `bin/archive` signs libraries, binaries, and nested apps. Set `LITHIUM_MAC_SIGN_IDENTITY` for Developer ID signing and `LITHIUM_MAC_NOTARY_PROFILE` for notarization, stapling, and DMG signing.

### Building from source on Windows

Windows x86-64 support is experimental and tested on Windows 11. Until releases publish a Windows archive, build locally in Git Bash, which provides the `sh` shell that `bin/fetch-opentui` and `bin/package` expect:

```sh
bin/fetch-opentui
bin/package
```

`bin/package` builds a combined `windows-x64` archive in `target/dist/` containing `lithiumd.exe`, `lithium.exe`, the `lithiumdw.exe` service supervisor, and `opentui.dll`. CI runs Windows checks in [`.github/workflows/windows.yml`](../.github/workflows/windows.yml) as an advisory job.

<a id="checking"></a>
## Checking your changes

Run the workspace check suite before opening a pull request:

```sh
bin/check
```

`bin/check` fetches OpenTUI if missing, checks formatting with `cargo fmt`, runs Clippy with warnings denied, and runs workspace tests, doctests, `bin/crate-notices`, `bin/workflow-reference --check`, and an advisory `bin/codex-schema --check`.

> [!NOTE]
> File and network reach checks run on Linux only. On Linux, `bin/check` runs `lithium-reach` with the allowlist in [`crates/reach/src/allowed.rs`](../crates/reach/src/allowed.rs) against the `test` agent and a fake `claude` binary. On macOS, `bin/check` runs every other check and prints that file and network reach was not observed.

With Chromium or Google Chrome available on Linux or macOS, run `cargo test --locked -p lithiumd --test daemon the_agent_can_inspect_the_live_tab -- --ignored` to verify that an agent can inspect a tab only while the user shares it. This opt-in check uses a temporary profile and a blank tab.

GitHub runs `bin/check` in [`.github/workflows/check.yml`](../.github/workflows/check.yml) on every pull request and push to `dev` and `main`. Root `bin/check` does not build `apps/gui` or `apps/ios`; run `bin/check-gui` and `bin/check-ios` when touching those apps or the crates they depend on.

### Built-in test agent triggers

The built-in `test` agent lets you test UI flows without a provider login. Messages starting with these prefixes trigger scripted responses, and nothing runs on your machine:

| Message prefix | Behavior |
| --- | --- |
| `Pretend to work` | Emits sample steps and Markdown |
| `Pretend to keep working` | Holds a running command until you steer or stop it |
| `Pretend to ask leave` | Asks for permission to run a command |
| `Pretend to ask a question` | Asks one question |
| `Pretend to ask questions` | Asks two questions |

## The desktop app

`apps/gui` is a separate Cargo workspace that requires Rust `1.100+`, pinned via `rust-version` in [`apps/gui/Cargo.toml`](../apps/gui/Cargo.toml). Put that toolchain's `cargo` first on `PATH` before running any command below.

On Linux, install development headers for `xkbcommon`, `xcb`, Wayland, `fontconfig`, and FreeType.

On macOS, install Xcode and download its Metal Toolchain:

```sh
xcodebuild -downloadComponent MetalToolchain
```

| Command | Purpose |
| --- | --- |
| `cd apps/gui && cargo run -- --agent test` | Run the desktop app locally against the built-in `test` agent |
| `bin/check-gui` | Format, Clippy with warnings denied, build, tests, crate notices, and Linux Wayland reach check |
| `bin/package-gui 0.30.0` | Build `lithium-gui-<version>-<platform>.tar.gz` and `.sha256` in `target/dist/` |
| `bin/mac-app <gui-dir> <daemon-dir> <tui-dir> [<components>]` | Assemble macOS `Lithium.app` archive and `.dmg` |
| `bin/mac-icon && bin/ios-icon` | Rebuild macOS and iPhone app icons after editing `apps/gui/macos/Lithium.svg` |
| `bin/mac-disk-image` | Rebuild the macOS DMG layout after editing `apps/gui/macos/DiskImage.svg` |

### UI structure and bundled assets

Shell, view, and pane contracts live in [`apps/gui/src/feature.rs`](../apps/gui/src/feature.rs) and [`apps/gui/src/panes.rs`](../apps/gui/src/panes.rs). Shared styling and widgets live in [`crates/client/src/panel.rs`](../crates/client/src/panel.rs), [`apps/gui/src/look.rs`](../apps/gui/src/look.rs), [`apps/gui/src/parts.rs`](../apps/gui/src/parts.rs), and [`apps/gui/src/dialog.rs`](../apps/gui/src/dialog.rs).

Public desktop and iPhone builds use the five bundled [Inter](../apps/gui/fonts/inter/SOURCES.md) font files and need no private access. Monospace text uses the system font, and selected Lucide icons come from `gpui-kit-assets` through [`apps/gui/src/parts/icons.rs`](../apps/gui/src/parts/icons.rs).

Official builds use the five Söhne font files listed in [`soehne.txt`](../apps/gui/fonts/soehne.txt), named for their PostScript names. Set `LITHIUM_FONTS_DIR` to the absolute path of the private directory holding those files. A missing directory or a missing or empty file stops the build. When `LITHIUM_FONTS_DIR` is unset, both apps also pick up files placed in the Git-ignored directory `apps/gui/fonts/soehne/`.

### Platform notes

On Linux, `lithium-gui launcher install` writes `applications/lithium-gui.desktop` and icons under `$XDG_DATA_HOME`, defaulting to `~/.local/share`. Run `lithium-gui launcher uninstall` to remove them.

To replace OpenTUI on macOS, swap `Lithium.app/Contents/Frameworks/libopentui.dylib` and re-sign the bundle:

```sh
codesign --force --sign - --entitlements bin/package.entitlements Lithium.app
```

## The iPhone app

`apps/ios` is a separate Cargo workspace that requires macOS, Xcode, and the rustup iOS targets:

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
```

| Path | Role |
| --- | --- |
| `apps/ios/Lithium.xcodeproj` | Xcode project for `null.lithium.ios`, iPhone only, iOS 26.0+ |
| `apps/ios/Lithium/` | SwiftUI app, `Look.swift`, and Keychain pairing under `null.lithium.ios` |
| `apps/ios/Checks/` and `apps/ios/fixture/` | End-to-end UI check `LithiumChecks` and `lithium-ios-fixture` daemon seeder |
| `apps/ios/bridge/` and `apps/ios/bindgen/` | `lithium-bridge` crate and UniFFI Swift generator |
| `apps/ios/target/bridge/` | Generated `LithiumBridge.xcframework`, Swift bindings, icons, fonts, `Info.plist`, and `Notices/` |

| Command | Purpose |
| --- | --- |
| `bin/ios-bridge` | Build the Rust bridge, generate Swift bindings, and collect icons, fonts, and notices |
| `bin/ios-install` | Build, sign for development, and install on an iPhone paired with this Mac |
| `bin/check-ios` | Format, lint, build, test, and run the end-to-end check on a simulator |
| `bin/ios-simulator` | Print the UDID of the simulator reserved for `bin/check-ios` |

Run `bin/ios-bridge` before building in Xcode and whenever you change Rust crates, the font set, or [`apps/ios/Info.plist`](../apps/ios/Info.plist).

### Installing on a physical iPhone

```sh
LITHIUM_IOS_TEAM=<team identifier> bin/ios-install [<iPhone>]
```

Before running `bin/ios-install`, check these requirements:

- Sign in to an Apple Account for `LITHIUM_IOS_TEAM` in Xcode under **Settings > Accounts**.
- Enable Developer Mode on the iPhone.
- Connect the iPhone with a USB cable for the first install so Xcode pairs the two devices. Later installs work over either the shared local network or a cable.
- Signing acts on that Apple Account. Xcode registers the phone with Apple and creates a development certificate and provisioning profile when none exist.
- Match the daemon protocol. The app works only through a machine whose `lithiumd` speaks the same thread protocol, which is the first number after the version in `lithiumd --package-info`.

### Running on a simulator by hand

`bin/check-ios` runs one instance at a time on a Mac. A second run prints that it is waiting and starts after the first finishes.

> [!WARNING]
> The simulator named `"Lithium iPhone"` belongs to `bin/check-ios` alone. Never boot, modify, or install onto it by hand, and never pass `booted` to `xcrun simctl`. Always pass an explicit device ID.

To test the app by hand, create a headless temporary simulator of your own and delete it when you finish:

```sh
device=$(xcrun simctl create "Lithium by hand" "iPhone 17")
xcrun simctl boot "$device"
xcrun simctl install "$device" apps/ios/target/xcode/Build/Products/Debug-iphonesimulator/Lithium.app
xcrun simctl ui "$device" appearance dark
xcrun simctl launch "$device" null.lithium.ios
xcrun simctl io "$device" screenshot lithium.png
xcrun simctl shutdown "$device"
xcrun simctl delete "$device"
```

`xcrun simctl create` picks the newest installed iOS runtime, and `appearance` accepts `dark` or `light`.

## Measuring, generated files, and prices

| Command | Purpose |
| --- | --- |
| `bin/measure` | Benchmark daemon write amplification, disk overhead, and 5,000-line diff rendering using temporary files under `target/`. |
| `bin/codex-schema` | Regenerate `crates/daemon/src/codex/schema/schema.json` from `codex` on `PATH`; pass `--check` to detect drift. Update `SCHEMA_OF` in `crates/daemon/src/codex/protocol.rs` and record scrubbed fixtures with `cargo run -p lithiumd --example codex-record`. |
| `bin/workflow-reference` | Rewrite the script reference in `docs/TECHNICAL.md` from `crates/daemon/src/tools/workflow.md`, the guide an agent reads before it writes a workflow. Run it after editing that guide; `--check` fails when the manual is behind. |
| `bin/prices` | Refresh `crates/daemon/src/usage/prices.json` from LiteLLM's price list using `curl` and `jq`. Inspect the diff before committing. |
