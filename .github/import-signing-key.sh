#!/bin/bash
# Only for the disposable macOS runner. Keep the credentials out of Cargo and npm's environment.
set -euo pipefail
[[ ${RUNNER_ENVIRONMENT:-} == github-hosted && ${RUNNER_OS:-} == macOS ]] || exit 1
: "${DEVELOPER_ID_P12:?}" "${DEVELOPER_ID_PASSWORD:?}" "${NOTARY_APPLE_ID:?}" "${NOTARY_PASSWORD:?}"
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

printf '%s' "$DEVELOPER_ID_P12" | base64 -D > "$work/identity.p12"
security import "$work/identity.p12" -k "$keychain" -P "$DEVELOPER_ID_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
# The common name of a Developer ID Application certificate ends in the team ID in parentheses.
signer=$(security find-identity -v -p codesigning "$keychain" |
    awk '/"Developer ID Application:/ { gsub(/[()"]/, "", $NF); print $2, $NF }')
if [[ ! $signer =~ ^([[:xdigit:]]{40})[[:space:]]([A-Z0-9]{10})$ ]]; then
    echo "Expected one Developer ID Application identity and its team ID" >&2
    exit 1
fi
identity=${BASH_REMATCH[1]}
team=${BASH_REMATCH[2]}

xcrun notarytool store-credentials lithium --apple-id "$NOTARY_APPLE_ID" \
    --team-id "$team" --password "$NOTARY_PASSWORD"
echo "LITHIUM_MAC_SIGN_IDENTITY=$identity" >> "$GITHUB_ENV"
echo "LITHIUM_MAC_NOTARY_PROFILE=lithium" >> "$GITHUB_ENV"
