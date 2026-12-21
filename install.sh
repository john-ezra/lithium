#!/bin/sh
# Installs Lithium from a release's archive. Needs sh, curl, tar, and sha256sum or shasum.
#
#   curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
#
# On a first install, pass --service or --no-service to answer the login question without a terminal.
# Given `upgrade`, as lithium update gives it, it moves an install it made to the newest release and leaves the
# commands where they are.
# Given `app`, on Linux, it adds the desktop app to the Lithium it installed, installing Lithium first where it has not,
# links lithium-gui beside the commands and lists the app in the desktop's launcher.
#
#   LITHIUM_VERSION           the version to install, in place of the newest release
#   LITHIUM_HOME              Lithium's home, in place of ~/.lithium
#   LITHIUM_INSTALL_BIN_DIR   where the commands go, in place of ~/.local/bin
#   LITHIUM_RELEASE_BASE_URL  where a release's files are downloaded from, in place of GitHub
#
# Each version unpacks into a folder of its own in the home's versions, where `current` is a link to the one in use.
# The commands are links through `current`, so an upgrade moves that one link, and the path a service was installed by
# goes on leading to the newest. The desktop app's archive is laid over a version's folder, and every version this
# makes carries the app where the version in use has it, so an upgrade moves the app with the rest.
set -eu

fail() {
    printf 'lithium install: %s\n' "$1" >&2
    exit 1
}

# A 404 is told apart so that a release still waiting for this system's archive says so, or what is given instead.
fetch() {
    code=$(curl -sSL -o "$2" -w '%{http_code}' "$1") || fail "cannot download $1"
    case "$code" in
        404) fail "${3:-release $version has no archive for $platform, or not yet: $1 is not there}" ;;
        [45]??) fail "$1 answered HTTP $code" ;;
    esac
}

# A folder of its own in the versions, removed however the script ends.
stage() {
    mkdir -p "$versions"
    staging=$(mktemp -d "$versions/.staging-XXXXXX")
    trap 'rm -rf "$staging"' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
}

# Lays the desktop app of $version over the Lithium in the folder given. Its library goes in first and its program last,
# each by a rename, so a folder that holds the program holds the whole app, and a library left without it by a run cut
# short is replaced.
lay_app() {
    archive=$app-$version-$platform.tar.gz
    printf 'Downloading the desktop app %s\n' "$version" >&2
    fetch "$base/v$version/$archive.sha256" "$staging/$app.sha256" \
        "Lithium $version was released without the desktop app for $platform, so nothing was changed"
    fetch "$base/v$version/$archive" "$staging/$archive"
    expected=$(cut -d' ' -f1 < "$staging/$app.sha256")
    [ -n "$expected" ] && [ "$(checksum "$staging/$archive")" = "$expected" ] ||
        fail "$archive is not the file its release's checksum is of"
    mkdir "$staging/$app"
    tar -xzf "$staging/$archive" -C "$staging/$app"
    "$staging/$app/bin/$app" --version >/dev/null 2>&1 || fail "the desktop app in $archive does not run here"
    mkdir -p "$1/lib"
    rm -rf "$1/lib/$app"
    mv "$staging/$app/lib/$app" "$1/lib/$app"
    mv "$staging/$app/bin/$app" "$1/bin/$app"
}

# Nothing runs until the whole script has arrived, so one cut short in the pipe from curl does nothing.
main() {
    mode=${1:-install}
    [ "$#" -le 1 ] || fail "choose either --service or --no-service"
    case "$mode" in
        install | upgrade | app | --service | --no-service) ;;
        *) fail "expected --service, --no-service, upgrade or app, got $mode" ;;
    esac

    repository=john-ezra/lithium
    base=${LITHIUM_RELEASE_BASE_URL:-https://github.com/$repository/releases/download}
    home=${LITHIUM_HOME:-$HOME/.lithium}
    bin_dir=${LITHIUM_INSTALL_BIN_DIR:-$HOME/.local/bin}
    case "$home" in /*) ;; *) home=$PWD/$home ;; esac
    case "$bin_dir" in /*) ;; *) bin_dir=$PWD/$bin_dir ;; esac
    home=${home%/}
    bin_dir=${bin_dir%/}
    versions=$home/versions

    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) platform=linux-x64 ;;
        Linux-aarch64) platform=linux-arm64 ;;
        Darwin-arm64) platform=macos-arm64 ;;
        *) fail "no release is built for $(uname -s) $(uname -m)" ;;
    esac
    app=lithium-gui
    case "$mode-$platform" in
        app-linux-*) ;;
        app-*) fail "the desktop app is built for Linux only, as yet" ;;
    esac
    with_app=no
    if [ "$mode" = app ] || [ -e "$versions/current/bin/$app" ]; then
        with_app=yes
    fi
    command -v curl >/dev/null 2>&1 || fail "curl is required"
    command -v tar >/dev/null 2>&1 || fail "tar is required"
    if command -v sha256sum >/dev/null 2>&1; then
        checksum() { sha256sum < "$1" | cut -d' ' -f1; }
    elif command -v shasum >/dev/null 2>&1; then
        checksum() { shasum -a 256 < "$1" | cut -d' ' -f1; }
    else
        fail "sha256sum or shasum is required"
    fi

    # Before anything is downloaded, so that a refusal leaves nothing behind.
    if [ "$mode" = upgrade ]; then
        [ -L "$versions/current" ] || fail "$home holds no install this script made"
    else
        commands="lithium lithiumd"
        [ "$with_app" = no ] || commands="$commands $app"
        for command in $commands; do
            link=$bin_dir/$command
            if [ -L "$link" ]; then
                [ "$(readlink "$link")" = "$versions/current/bin/$command" ] ||
                    fail "$link is a link to something else: remove it and run this again, or set LITHIUM_INSTALL_BIN_DIR"
            elif [ -e "$link" ]; then
                fail "another $command is already at $link: remove it and run this again, or set LITHIUM_INSTALL_BIN_DIR"
            fi
        done
    fi

    version=${LITHIUM_VERSION:-}
    # The app is added to the version in use, which is left where it is.
    if [ -z "$version" ] && [ "$mode" = app ] && [ -L "$versions/current" ]; then
        version=$(readlink "$versions/current")
        version=${version##*/}
    fi
    if [ -z "$version" ]; then
        # A page of github.com, which is not held to the hourly limit of GitHub's API.
        newest=$(curl -fsSL -H 'Accept: application/json' "https://github.com/$repository/releases/latest") ||
            fail "cannot ask GitHub for the newest release"
        version=$(printf '%s\n' "$newest" | sed -n 's/.*"tag_name": *"v\([^"]*\)".*/\1/p')
    fi
    # It names a folder beside `current`.
    case "$version" in
        [0-9]*) ;;
        *) fail "cannot tell which version to install: set LITHIUM_VERSION, as 1.2.3" ;;
    esac
    case "$version" in
        *[!0-9A-Za-z.-]*) fail "$version is not a version: set LITHIUM_VERSION, as 1.2.3" ;;
    esac

    name=lithium-$version-$platform
    staging=
    if [ ! -d "$versions/$version" ]; then
        stage
        printf 'Downloading Lithium %s\n' "$version" >&2
        fetch "$base/v$version/$name.tar.gz.sha256" "$staging/sha256"
        fetch "$base/v$version/$name.tar.gz" "$staging/$name.tar.gz"
        expected=$(cut -d' ' -f1 < "$staging/sha256")
        [ -n "$expected" ] && [ "$(checksum "$staging/$name.tar.gz")" = "$expected" ] ||
            fail "$name.tar.gz is not the file its release's checksum is of"
        tar -xzf "$staging/$name.tar.gz" -C "$staging"
        "$staging/$name/bin/lithium" --help >/dev/null 2>&1 || fail "the lithium in $name.tar.gz does not run here"
        [ "$with_app" = no ] || lay_app "$staging/$name"
        # Only now does the version's folder exist, so one that exists is whole.
        mv "$staging/$name" "$versions/$version"
    elif [ "$with_app" = yes ] && [ ! -e "$versions/$version/bin/$app" ]; then
        stage
        lay_app "$versions/$version"
    fi
    if [ -n "$staging" ]; then
        rm -rf "$staging"
        trap - EXIT
    fi
    fresh=yes
    [ ! -L "$versions/current" ] || fresh=no
    ln -sfn "$version" "$versions/current"

    [ "$mode" != upgrade ] || return 0
    mkdir -p "$bin_dir"
    commands="lithium lithiumd"
    [ ! -e "$versions/current/bin/$app" ] || commands="$commands $app"
    for command in $commands; do
        [ -L "$bin_dir/$command" ] || ln -s "$versions/current/bin/$command" "$bin_dir/$command"
    done
    printf 'Lithium %s is installed.\n' "$version"
    if [ "$mode" = app ]; then
        # Run through its link, which the launcher then starts it by, so that an upgrade moves what it starts.
        "$bin_dir/$app" launcher install >/dev/null ||
            fail "the app is installed as $bin_dir/$app. Check the error above, then retry with $app launcher install"
        printf 'The desktop app is installed: open Lithium from your app launcher, or run %s.\n' "$app"
    fi
    case ":$PATH:" in
        *":$bin_dir:"*) ;;
        *) printf '%s is not on your PATH: add it, then open a new terminal.\n' "$bin_dir" ;;
    esac
    # A previous install (including through mise) can own the service. Reinstalling
    # it would discard its settings and stop running work.
    name=${LITHIUM_SERVICE:-lithiumd}
    case "$platform" in
        macos-*) service=$HOME/Library/LaunchAgents/$name.plist ;;
        linux-*)
            case "${XDG_CONFIG_HOME:-}" in
                /*) config=$XDG_CONFIG_HOME ;;
                *) config=$HOME/.config ;;
            esac
            service=$config/systemd/user/$name.service ;;
    esac
    if [ "$fresh" = no ] || [ -e "$service" ] || [ -L "$service" ]; then
        printf 'Startup at login is unchanged.\n'
    elif [ "$mode" = --service ]; then
        "$bin_dir/lithiumd" service install ||
            fail "the commands are installed. Check the error above, then retry with lithiumd service install"
        printf 'Run lithium to open the interface.\n'
    elif [ "$mode" = --no-service ]; then
        (umask 077 && mkdir -p "$home/userdata")
        printf 'Start lithiumd manually, then run lithium in another terminal.\n'
        printf 'To start automatically at login instead, run lithiumd service install.\n'
    else
        printf 'Run lithium to choose how it starts and set up your providers.\n'
    fi
}

main "$@"
