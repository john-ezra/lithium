#!/bin/bash
# Only for the disposable macOS runner. Keep the credentials out of Cargo and npm's environment.
set -euo pipefail
[[ ${RUNNER_ENVIRONMENT:-} == github-hosted && ${RUNNER_OS:-} == macOS ]] || exit 1
umask 077
work=$(mktemp -d "$RUNNER_TEMP/signing.XXXXXXXX")
trap 'rm -rf "$work"' EXIT

keychain="$RUNNER_TEMP/release.keychain-db"
password=$(openssl rand -hex 32)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security list-keychains -d user -s "$keychain"
security default-keychain -d user -s "$keychain"

printf '%s' "${DEVELOPER_ID_P12:?}" | base64 -D > "$work/identity.p12"
security import "$work/identity.p12" -k "$keychain" -P "${DEVELOPER_ID_PASSWORD:?}" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
identity=$(security find-identity -v -p codesigning "$keychain" | awk '/"Developer ID Application:/{print $2}')
[[ $identity =~ ^[0-9A-Fa-f]{40}$ ]] || { echo "Expected one Developer ID Application identity" >&2; exit 1; }

printf '%s' "${NOTARY_KEY:?}" > "$work/key.p8"
xcrun notarytool store-credentials lithium --key "$work/key.p8" \
    --key-id "${NOTARY_KEY_ID:?}" --issuer "${NOTARY_ISSUER:?}"
echo "LITHIUM_MAC_SIGN_IDENTITY=$identity" >> "$GITHUB_ENV"
echo "LITHIUM_MAC_NOTARY_PROFILE=lithium" >> "$GITHUB_ENV"
