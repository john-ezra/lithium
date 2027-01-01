# Releasing Lithium

How Lithium branches, versions, signs, and publishes Dev and Stable releases. See [Developing Lithium](DEVELOPMENT.md) for local builds and checks, [CONTRIBUTING.md](../CONTRIBUTING.md) for pull request rules, and the [Technical Manual](TECHNICAL.md) for how users install and update releases.

## Branching and release channels

Open ordinary pull requests against `dev`. Promote `dev` into `main` with a merge commit only for a commit that is already in a Dev release, so the Dev channel stays ahead of Stable. Merge `fix/hotfix-*` fixes back into `dev` with a merge commit.

- **Tags.** Releases tag `dev-YYYY-MM-DD.N` or `stable-YYYY-MM-DD.N` using the Pacific date and run number, carrying unchanged archives forward byte for byte.
- **Versioning.** Source builds report `0.0.0`. Advance a package's minor line in `workspace.metadata.release-lines` in [`Cargo.toml`](../Cargo.toml) once for the first feature or breaking change since Stable. `bin/next-version` computes the next patch or `-build.N` version from there.
- **Schedule.** [`.github/workflows/release.yml`](../.github/workflows/release.yml) builds `dev` at 6 AM and 6 PM Pacific or on demand, and publishes Stable on passing `main` pushes while the `AUTOMATIC_RELEASES` repository variable is `true`.
- **Mac desktop app.** `publishMacDesktop` in [`bin/next-version`](../bin/next-version) controls whether releases include `lithium-gui` for `macos-arm64` along with `lithium-desktop-macos-arm64.tar.gz` and `lithium-desktop-macos-arm64.dmg`.
- **Release assembly.** [`bin/release-files`](../bin/release-files) checks platform builds with `check`, writes the signed macOS component record with `record`, assembles dated files and notes with `assemble`, and validates draft GitHub releases with `verify-draft`.

## Setting up automatic releases

Restrict the GitHub `release` environment to the `main` branch, export the Developer ID Application `.p12` certificate, and configure these secrets and the release variable:

| Name | Location | Purpose |
| --- | --- | --- |
| `DEVELOPER_ID_P12` | `release` environment secret | Base64-encoded Developer ID Application `.p12` certificate |
| `DEVELOPER_ID_PASSWORD` | `release` environment secret | Password for `identity.p12` |
| `NOTARY_APPLE_ID` | `release` environment secret | Apple ID used for notarization |
| `NOTARY_PASSWORD` | `release` environment secret | App-specific password for notarization |
| `LITHIUM_FONTS_KEY` | `release` environment secret | Read-only deploy key for the private font repository |
| `AUTOMATIC_RELEASES` | Repository variable | Set to `true` to publish Stable automatically on passing `main` pushes |

Set them with `gh`:

```sh
base64 < identity.p12 | gh secret set DEVELOPER_ID_P12 --env release
gh secret set DEVELOPER_ID_PASSWORD --env release
gh secret set NOTARY_APPLE_ID --env release
gh secret set NOTARY_PASSWORD --env release
gh secret set LITHIUM_FONTS_KEY --env release < font-repository-read-key
gh variable set AUTOMATIC_RELEASES --body true
```

> [!NOTE]
> Only the official Lithium workflow needs `LITHIUM_FONTS_KEY`. Pull requests and forks build with Inter without the key.

Changing [the pinned font commit](../apps/gui/fonts/the-future.rev) rebuilds the desktop package. For a manual official desktop or iPhone build, check out that commit outside the public tree and set `LITHIUM_FONTS_DIR` to the absolute path of its `soehne` subdirectory before building.

## Manual releases

> [!WARNING]
> Set the `AUTOMATIC_RELEASES` repository variable to `false` before merging into `main`, and wait for the Check workflow to pass before starting. Run every step below from a clean checkout of the merge commit.

### 1. Fetch tags and download the latest Stable inventory

```sh
git fetch origin --tags
stable=$(gh release view --json tagName --jq .tagName)
gh release download "$stable" --pattern components --dir "$stable"
```

### 2. Plan the release

Put Rust `1.100+` on `PATH` and compute the release plan. Export the same `PLAN` on each build machine, derive `tag`, and create `files/$tag`:

```sh
export PLAN=$(bin/next-version stable HEAD "$stable")
tag=$(jq -r .tag <<< "$PLAN")
mkdir -p "files/$tag"
```

### 3. Build packages on each platform

Build on `linux-x64`, `linux-arm64`, and `macos-arm64`, using Ubuntu 24.04 for both Linux builds so the binaries target glibc 2.35. For each package in `.packages`, copy the unchanged `.tar.gz` and `.sha256` when `rows` is present. Otherwise build the package and place its outputs in `files/$tag`.

For `lithiumd` or `lithium`:

```sh
bin/package <name> <version>
```

For `lithium-gui`:

```sh
bin/package-gui <version>
```

### 4. Check each platform build and gather outputs

Run the platform check on each build machine:

```sh
bin/release-files check files <platform>
```

Gather all three checked platform directories into a clean `files/` directory (without a preexisting `files/$tag` folder, since `assemble` creates it) as `files/linux-x64`, `files/linux-arm64`, and `files/macos-arm64`.

### 5. Sign macOS packages and rebuild the Mac desktop app

On macOS, sign the inner packages first. If the plan includes the Mac desktop app, rebuild and sign the Mac desktop app and DMG afterward.

#### Sign each newly built inner package

Unpack each newly built inner archive into an empty staging directory, export your signing identity and notarization profile, run `bin/archive`, and verify the signatures. Pass the extracted package folder itself as `<unpacked-dir>` (such as `staging/<name>/<name>`), not a parent staging folder, because `bin/archive` derives the output archive and DMG names from its basename:

```sh
export LITHIUM_MAC_SIGN_IDENTITY="<identity>"
export LITHIUM_MAC_NOTARY_PROFILE="<profile>"
bin/archive <unpacked-dir> files/signed
codesign --verify <signed-item>
```

Copy `files/signed` beside `files/linux-x64`, `files/linux-arm64`, and `files/macos-arm64` so `bin/release-files record` reads the signed inner digests.

#### Update the component record and sign the Mac desktop app and DMG

Unpack `files/macos-arm64/lithium-desktop-macos-arm64.tar.gz`, rewrite its component record, and run `bin/archive` to sign the app and build and sign the DMG:

```sh
bin/release-files record files macos-arm64 > <unpacked-dir>/Lithium.app/Contents/Resources/components
bin/archive <unpacked-dir> files/signed
```

#### Verify Gatekeeper signatures

Check both the signed app bundle and the signed DMG with `spctl`:

```sh
spctl -a -vv <unpacked-dir>/Lithium.app
spctl -a -vv -t open --context context:primary-signature files/signed/lithium-desktop-macos-arm64.dmg
```

Keep `files/signed` beside the three platform folders for step 6.

### 6. Assemble release files and notes

```sh
bin/release-files assemble files > files/notes
```

Inspect `files/notes` and `files/$tag`, and confirm that `$stable` is still the latest published Stable release.

### 7. Create, verify, and publish the draft release

```sh
gh release create "$tag" --draft --target "$(git rev-parse HEAD)" --title "Lithium $tag" --notes-file files/notes "files/$tag/"*
id=$(gh api 'repos/{owner}/{repo}/releases' | jq -er --arg tag "$tag" '.[] | select(.draft and .tag_name == $tag) | .id')
gh api "repos/{owner}/{repo}/releases/$id" | bin/release-files verify-draft files
gh release edit "$tag" --draft=false --latest
```
