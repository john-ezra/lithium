#!/bin/sh
# Installs Lithium from a release's archive. Needs sh, curl, tar, and sha256sum or shasum.
#
#   curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
#
# With no arguments, install the terminal interface and daemon. With headless, install only the daemon.
# On a first install, --service also starts it now and at login. --no-service keeps login startup off.
# Given `upgrade`, as lithium update gives it, it moves an install it made to the newest release and leaves the
# commands where they are.
# Given `app`, on Linux, it installs the desktop app and daemon,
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

# A 404 is told apart so that a release still waiting for this system's archive says so.
fetch() {
    code=$(curl -sSL -o "$2" -w '%{http_code}' "$1") || fail "cannot download $1"
    case "$code" in
        404) fail "release $version has no archive for $platform, or not yet: $1 is not there" ;;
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

# Verify the complete download before extracting or running anything from it.
unpack() {
    archive=$1-$version-$platform.tar.gz
    printf 'Downloading %s %s\n' "$1" "$version" >&2
    fetch "$base/v$version/$archive.sha256" "$staging/sha256"
    fetch "$base/v$version/$archive" "$staging/$archive"
    expected=$(cut -d' ' -f1 < "$staging/sha256")
    [ -n "$expected" ] && [ "$(checksum "$staging/$archive")" = "$expected" ] ||
        fail "$archive is not the file its release's checksum is of"
    tar -xzf "$staging/$archive" -C "$2"
}

# On a same-version addition, install the library first and expose the command last.
# A retry replaces only an incomplete library. The running daemon stays in place.
add_interface() {
    [ ! -e "$1/bin/$2" ] || return 0
    if [ "$2" = "$app" ]; then
        source=$staging/$app
        mkdir "$source"
        unpack "$app" "$source"
        library=$app
        "$source/bin/$app" --version >/dev/null 2>&1 || fail "the desktop app in $archive does not run here"
    else
        unpack lithium "$staging"
        source=$staging/lithium-$version-$platform
        library=opentui
        "$source/bin/lithium" --help >/dev/null 2>&1 || fail "the terminal in $archive does not run here"
    fi
    mkdir -p "$1/lib"
    rm -rf "$1/lib/$library"
    mv "$source/lib/$library" "$1/lib/$library"
    mv "$source/bin/$2" "$1/bin/$2"
}

# Nothing runs until the whole script has arrived, so one cut short in the pipe from curl does nothing.
main() {
    mode=
    login=
    for option do
        case "$option" in
            install | upgrade | app | headless)
                [ -z "$mode" ] || fail "choose just one installation mode"
                mode=$option ;;
            --service | --no-service)
                [ -z "$login" ] || fail "choose either --service or --no-service"
                login=$option ;;
            *) fail "expected install, headless, app, upgrade, --service or --no-service, got $option" ;;
        esac
    done

    mode=${mode:-install}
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
    commands=lithiumd
    package=lithiumd
    if [ "$mode" = install ] || [ -e "$versions/current/bin/lithium" ]; then
        commands="$commands lithium"
        package=lithium
    fi
    if [ "$mode" = app ] || [ -e "$versions/current/bin/$app" ]; then
        commands="$commands $app"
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
    # Add an interface at the installed version, including on Dev.
    if [ -z "$version" ] && [ -L "$versions/current" ] && [ "$mode" != upgrade ] &&
        { [ "$mode" = app ] || [ ! -e "$versions/current/bin/lithium" ]; }; then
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

    destination=$versions/$version
    stage
    root=$destination
    if [ ! -d "$destination" ]; then
        unpack "$package" "$staging"
        root=$staging/$package-$version-$platform
        "$root/bin/lithiumd" --version >/dev/null 2>&1 || fail "the daemon in $archive does not run here"
        if [ "$package" = lithium ]; then
            "$root/bin/lithium" --help >/dev/null 2>&1 || fail "the terminal in $archive does not run here"
        fi
    fi
    for command in $commands; do
        [ "$command" = lithiumd ] || add_interface "$root" "$command"
    done
    # Publish a version only after every selected program is ready.
    [ "$root" = "$destination" ] || mv "$root" "$destination"
    rm -rf "$staging"
    trap - EXIT
    fresh=yes
    [ ! -L "$versions/current" ] || fresh=no
    if [ "$fresh" = yes ] || [ "$(readlink "$versions/current")" != "$version" ]; then
        ln -sfn "$version" "$versions/current"
    fi

    [ "$mode" != upgrade ] || return 0
    mkdir -p "$bin_dir"
    for command in $commands; do
        [ -L "$bin_dir/$command" ] || ln -s "$versions/current/bin/$command" "$bin_dir/$command"
    done
    printf 'Lithium %s is installed.\n' "$version"
    if [ "$mode" = app ]; then
        # Run through its link, which the launcher then starts it by, so that an upgrade moves what it starts.
        "$bin_dir/$app" launcher install >/dev/null ||
            fail "the app is installed as $bin_dir/$app. Check the error above, then retry with $app launcher install"
        printf 'Open Lithium from your app launcher or run %s.\n' "$bin_dir/$app"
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
    elif [ "$login" = --service ]; then
        "$bin_dir/lithiumd" service install ||
            fail "the commands are installed. Check the error above, then retry with lithiumd service install"
    fi
    case "$mode" in
        install) printf 'Run %s to open Lithium.\n' "$bin_dir/lithium" ;;
        headless)
            if [ "$fresh" = yes ] && [ "$login" != --service ] && [ ! -e "$service" ]; then
                printf 'Run %s in the foreground, or run %s service install to start now and at login.\n' \
                    "$bin_dir/lithiumd" "$bin_dir/lithiumd"
            fi ;;
    esac
}

# A machine that has moved to a dated release must not be switched back to the combined package.
run() {
    current=${LITHIUM_HOME:-$HOME/.lithium}/versions/current
    if [ -f "$current/components" ] && [ "$0" != "$current/install.sh" ]; then
        exec sh "$current/install.sh" "$@"
    fi
    main "$@"
}

run "$@"
