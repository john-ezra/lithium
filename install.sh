#!/bin/sh
# curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
# With a terminal, ask which applications to install. For unattended use, choose
# --headless, --tui, --desktop or both interfaces, --stable or --dev, and --service or --no-service.
# Everything runs inside main so a truncated download cannot begin an installation.
set -eu

fail() {
    printf 'lithium install: %s\n' "$1" >&2
    exit 1
}

fetch() {
    curl -qfsSL --connect-timeout 15 --max-time "${3:-30}" -o "$2" "$1" || fail "cannot download $1"
}

toggle() {
    if [ "$1" = yes ]; then printf no; else printf yes; fi
}

find_installation() {
    installed=/dev/null
    existing=$current/bin
    legacy=
    if [ -n "$held" ]; then
        # Whatever this home holds is left out. held_packages reads the rows once the release is known.
        installed=$held
    elif [ -n "$previous" ]; then
        if [ -f "$current/components" ]; then
            installed=$current/components
            if [ -z "$channel" ]; then
                channel=$("$current/bin/lithiumd" --update-channel 2>/dev/null) || channel=$(head -1 "$installed" | cut -d' ' -f1)
            fi
        else
            legacy=combined
        fi
    elif [ -e "$current" ]; then
        fail "$current is not an installer link"
    elif [ "$action" = install ]; then
        # Recognize the package on PATH without running mise or reading its configuration.
        mise=${MISE_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/mise}
        found=$(command -v lithiumd || :)
        case "$found" in
            "$mise"/installs/github-john-ezra-lithium/*/bin/lithiumd)
                legacy=mise
                existing=${found%/*} ;;
        esac
    fi
    if [ -n "$legacy" ]; then
        if [ "$interactive" = no ] && [ "$migrate" = no ]; then
            fail "found a $legacy installation. Finish active work and run with --migrate to move it once"
        fi
        if [ -z "$channel" ]; then
            version=$(CDPATH='' cd -P "$existing/.." && pwd -P)
            case "${version##*/}" in *-build.*) channel=dev ;; *) channel=stable ;; esac
        fi
    fi
}

# The script itself can be arriving on stdin. Read keys only from the controlling
# terminal, and give its exact settings and original screen back on every exit.
open_menu() {
    for tool in stty dd; do command -v "$tool" >/dev/null || fail "$tool is required for the menu"; done
    esc=$(printf '\033')
    enter=$(printf '\r')
    eof=$(printf '\004')
    bold=$esc'[1m' reset=$esc'[0m'
    saved_tty=$(stty -g <&3) || fail "cannot read terminal settings"
    stty -echo -icanon -icrnl inlcr min 0 time 10 <&3
    printf '\033[?1049h\033[?25l\033[?2004h' >&3
}

close_menu() {
    if [ -n "${saved_tty:-}" ]; then
        stty "$saved_tty" <&3 || :
        printf '\033[?2004l\033[?25h\033[?1049l' >&3 || :
        saved_tty=
    fi
}

cancel() {
    close_menu
    printf 'No changes made.\n'
    exit 0
}

# POSIX read has no single-key mode. Bound the read so the shell can handle
# signals. Escape gets a shorter wait to distinguish it from a cursor key.
read_key() {
    key=
    while :; do
        byte=$(dd bs=1 count=1 <&3 2>/dev/null)
        case "$byte" in
            '') continue ;;
            "$esc")
                stty time 1 <&3
                prefix=$(dd bs=1 count=1 <&3 2>/dev/null)
                seq=
                case "$prefix" in
                    '['|O)
                        while :; do
                            byte=$(dd bs=1 count=1 <&3 2>/dev/null)
                            seq=$seq$byte
                            case "$byte" in [0-9]|';'|'?') ;; *) break ;; esac
                        done ;;
                esac
                stty time 10 <&3
                case "$prefix$seq" in
                    '') key=back ;;
                    '[A'|'[D'|OA|OD) key=prev ;;
                    '[B'|'[C'|OB|OC) key=next ;;
                    '[200~') pasting=yes ;;
                    '[201~') pasting=no ;;
                esac ;;
            "$enter") key=enter ;;
            ' ') key=space ;;
            q|Q|"$eof") key=cancel ;;
        esac
        if [ "$pasting" = yes ]; then key=; continue; fi
        case "$key" in cancel) cancel ;; '') ;; *) return ;; esac
    done
}

line() {
    screen="$screen  ${1-}
"
}

draw() {
    printf '\033[H\033[J%s' "$screen" >&3
}

# Count only editable rows, so focus follows the options on this machine.
checkbox() {
    if [ "$2" = yes ]; then mark='[x]'; else mark='[ ]'; fi
    count=$((count + 1))
    if [ "$focus" = "$count" ]; then
        field=$1
        line "${bold}› $mark $3$reset"
    else
        line "  $mark $3"
    fi
}

channel_option() {
    if [ "$channel" = "$1" ]; then
        checkbox "$1" yes "$2"
    else
        checkbox "$1" no "$2"
    fi
}

app() {
    if [ "$page" = review ]; then
        case "$2" in
            keep) line "  $3 (already installed)" ;;
            yes) line "  $3" ;;
        esac
    elif [ "$2" = keep ]; then
        line "      $3 (already installed)"
    else
        checkbox "$@"
    fi
}

apps() {
    app tui "$tui" "Terminal interface"
    if [ "$available" = yes ] || [ "$desktop" = keep ]; then
        app desktop "$desktop" "Desktop app (experimental)"
    fi
}

package_menu() {
    line "${bold}Applications$reset"
    apps
    line
    if [ ! -x "$existing/lithiumd" ] && [ "${tui:-no}" = no ] && [ "${desktop:-no}" = no ]; then
        line "Only the background server will be installed."
        line
    fi
    if [ "$fresh" = yes ]; then
        checkbox startup "$startup" "Start the Lithium background server at login (recommended)"
        if [ "$startup" = yes ]; then
            line "      Starts now and at login. No app or terminal window opens."
        elif [ "$tui" = yes ] || [ "$desktop" = yes ]; then
            line "      The server starts when you open an interface."
        else
            line "      Run lithiumd to start the daemon."
        fi
    else
        line "Startup at login stays unchanged."
    fi
    line
    if [ "$count" = 0 ]; then
        line "All available components are already installed."
        close_menu
        printf '%s' "$screen"
        exit 0
    fi
    if [ -n "$notice" ]; then line "$notice"; fi
    case "$count" in
        1) line "Space Toggle   Enter Review   $exit_keys" ;;
        *) line "↑ ↓ Move   Space Toggle   Enter Review   $exit_keys" ;;
    esac
}

review() {
    line "${bold}Review installation$reset"
    line
    if [ -x "$existing/lithiumd" ]; then
        line "  Background server (daemon, already installed)"
    else
        line "  Background server (daemon)"
    fi
    apps
    line
    case "$startup" in
        yes) line "The background server will start now and at login." ;;
        no) line "Automatic startup will be off." ;;
        *) line "Startup at login stays unchanged." ;;
    esac
    line
    line "Enter Install   Esc Back   Q Cancel"
}

interactive_install() {
    open_menu
    pasting=no notice= focus=1 release=
    fixed_channel=$channel
    if [ -n "$fixed_channel" ]; then
        page=load exit_keys="Esc Cancel"
    else
        page=channel channel=stable exit_keys="Esc Back   Q Cancel"
    fi
    if [ "$fresh" = yes ]; then startup=yes; fi
    while :; do
        screen= count=0 field=
        line
        line "${bold}Lithium$reset   $platform   ${release:-}"
        line
        case "$page" in
            channel)
                line "${bold}Release channel$reset"
                line
                channel_option stable Stable
                channel_option dev Dev
                line
                line "Stable is recommended. Dev gets changes earlier."
                line
                if [ -n "$notice" ]; then line "$notice"; fi
                line "↑ ↓ Move   Space Select   Enter Continue   Esc Cancel" ;;
            load)
                line "Checking $channel packages…"
                draw
                if ! release=$(index 2>"$stage/error"); then
                    if [ -n "$fixed_channel" ]; then
                        close_menu
                        cat "$stage/error" >&2
                        exit 1
                    fi
                    notice="Could not load $channel packages. Retry or choose the other channel."
                    page=channel focus=$channel_focus
                    continue
                fi
                desktop_availability
                if [ "$available" = no ] && [ "$desktop" != keep ]; then desktop=; fi
                page=packages
                continue ;;
            packages) package_menu ;;
            review) review ;;
        esac
        draw
        read_key
        notice=
        case "$key" in
            prev)
                if [ "$focus" -le 1 ]; then focus=$count; else focus=$((focus - 1)); fi ;;
            next)
                if [ "$focus" -ge "$count" ]; then focus=1; else focus=$((focus + 1)); fi ;;
            space)
                case "$field" in
                    tui) tui=$(toggle "$tui") ;;
                    desktop) desktop=$(toggle "$desktop") ;;
                    startup) startup=$(toggle "$startup") ;;
                    stable|dev) channel=$field ;;
                esac ;;
            back)
                case "$page" in
                    review) page=packages focus=$package_focus ;;
                    packages)
                        if [ -n "$fixed_channel" ]; then cancel; fi
                        page=channel release= focus=$channel_focus ;;
                    channel) cancel ;;
                esac ;;
            enter)
                case "$page" in
                    channel) channel_focus=$focus page=load focus=1 ;;
                    packages)
                        if [ -x "$existing/lithiumd" ] && [ "$tui" != yes ] && [ "$desktop" != yes ]; then
                            notice="Select an interface with Space to add it."
                        else
                            page=review package_focus=$focus focus=1
                        fi ;;
                    review) close_menu; return ;;
                esac ;;
        esac
    done
}

confirm_migration() {
    printf '\nYour %s installation needs a one-time move to separate packages.\n' "$legacy" >&3
    printf 'The installer will add all selected commands to %s and keep your data.\n' "$bin_dir" >&3
    printf 'Finish active work first. The running server will not restart.\n' >&3
    if [ "$legacy" = mise ]; then
        printf 'You will need to switch your commands and any login service from mise.\n' >&3
    fi
    printf 'Continue with the one-time migration? [y/N] ' >&3
    IFS= read -r answer <&3 || fail "installation cancelled"
    case "$answer" in y|Y|yes|Yes) migrate=yes ;; *) printf 'No changes made.\n'; exit 0 ;; esac
}

# Another package manager holds the packages, and its caller names each with its version and the release it came
# from. Those releases give the rows that a set's own components file would.
held_packages() {
    installed=$stage/held
    for package in $held; do
        name=${package%%=*}
        version=${package#*=}
        from=${version##*@}
        version=${version%@*}
        case "$from" in stable-[0-9]*|dev-[0-9]*) ;; *) fail "invalid release tag for $name" ;; esac
        case "$from" in *[!a-z0-9.-]*) fail "invalid release tag for $name" ;; esac
        [ -f "$stage/$from" ] || fetch "$base/$from/components" "$stage/$from"
        [ -s "$installed" ] || head -n 1 "$stage/$from" > "$installed"
        awk -v name="$name" -v version="$version" -v platform="$platform" '
            $1==name && $2==version && $5==platform { print; found=1 }
            END { exit !found }
        ' "$stage/$from" >> "$installed" || fail "$from does not hold the installed $name $version"
        case "$name" in
            lithium) tui=keep ;;
            lithium-gui) desktop=keep ;;
        esac
    done
    grep -q '^lithiumd ' "$installed" || fail "the daemon is missing from the installed packages"
}

# A Stable release is GitHub's latest. Dev prereleases have their own dated tags.
# Pin the downloads to the tag in the index, even if another release appears meanwhile.
index() {
    tag=$LITHIUM_RELEASE_TAG
    if [ -z "$tag" ] && [ "$channel" = dev ]; then
        fetch "https://api.github.com/repos/$repository/releases?per_page=100" "$stage/releases"
        tag=$(tr ',' '\n' < "$stage/releases" | sed -n 's/^[[:space:]]*"tag_name":[[:space:]]*"\(dev-[0-9.-]*\)".*/\1/p' | head -n 1)
        [ -n "$tag" ] || fail "no dated Dev release is available yet"
    fi
    if [ -z "$tag" ]; then
        fetch "https://github.com/$repository/releases/latest/download/components" "$stage/index"
    else
        case "$tag" in "$channel"-[0-9]*) ;; *) fail "expected a $channel release tag" ;; esac
        case "$tag" in *[!a-z0-9.-]*) fail "invalid release tag" ;; esac
        fetch "$base/$tag/components" "$stage/index"
    fi
    read -r found release extra < "$stage/index" || fail "missing release information"
    [ "$found" = "$channel" ] && [ -z "$extra" ] && [ "$release" = "${tag:-$release}" ] &&
        printf '%s\n' "$release" | grep -Eq "^$channel-[0-9]{4}-[0-9]{2}-[0-9]{2}[.][0-9]+$" ||
        fail "unexpected release information"
    printf '%s\n' "$release"
}

desktop_availability() {
    available=no
    if [ "$platform" != macos-arm64 ] && grep -q "^lithium-gui .* $platform " "$stage/index" &&
        getconf GNU_LIBC_VERSION 2>/dev/null | awk -F '[ .]' '$2>2 || ($2==2 && $3>=35) { ok=1 } END { exit !ok }'; then
        available=yes
    fi
}

# The first four columns come from the actual binaries. The last is how much of dev
# the build includes. A Stable hotfix need not include a user's latest Dev work.
select_packages() {
    awk -v platform="$platform" -v commands="$commands" -v action="$action" '
        function refuse(why) {
            print "lithium install: " why > "/dev/stderr"
            failed=1
            exit 1
        }
        function newer(a,b,    i,x,y) {
            split(a,x,/[.-]/)
            split(b,y,/[.-]/)
            for (i=1; i<=3; i++) if (x[i]+0 != y[i]+0) return x[i]+0 > y[i]+0
            if (x[4] != y[4]) return !x[4]
            return x[5]+0 > y[5]+0
        }
        FNR==1 {
            if (FILENAME==ARGV[1]) before=$0
            else header=$0
            next
        }
        $5==platform {
            if (NF!=7 || $2 !~ /^[0-9]+\.[0-9]+\.[0-9]+(-build\.[0-9]+)?$/ ||
                $3 !~ /^[0-9]+$/ || $4 !~ /^[0-9]+$/ || length($6)!=64 ||
                $6 !~ /^[a-f0-9]+$/ || $7 !~ /^[0-9]+$/) refuse("invalid component information for " $1)
            if (FILENAME==ARGV[1]) installed[$1]=$0
            else {
                if ($1 in offered) refuse("duplicate download for " $1)
                offered[$1]=$0
            }
        }
        END {
            if (failed) exit 1
            n=split(commands,want," ")
            for (i=1; i<=n; i++) {
                name=want[i]
                if (!(name in offered)) refuse("no download for " name " on " platform)
                split(offered[name],nextrow)
                split(installed[name],old)
                keep=old[2] && (action=="install" || !newer(nextrow[2],old[2]) || nextrow[7]+0 < old[7]+0)
                if (old[2]==nextrow[2] && old[6]!=nextrow[6]) refuse(name " changed without a new version")
                row[i]=keep ? installed[name] : offered[name]
                split(row[i],pkg)
                if (i==1) { threads=pkg[3]; machines=pkg[4] }
                if (threads!=pkg[3] || machines!=pkg[4])
                    refuse(name " is incompatible with this daemon. Update the installed components together first.")
                if (!keep) changed=1
            }
            print changed ? header : before
            for (i=1; i<=n; i++) print row[i]
        }
    ' "$installed" "$stage/index" > "$stage/selected"
}

# Every package owns its files. Keep unchanged files on the same filesystem, including
# the running daemon. Never unpack over them or change the installation being used.
assemble() {
    mkdir -p "$stage/set/bin" "$stage/set/lib" "$stage/set/licenses"
    while read -r name version threads machines system digest revision; do
        [ "$name" != "$channel" ] || continue
        if grep -Fq "$name $version $threads $machines $system $digest $revision" "$installed"; then
            source=$current
        else
            archive=$name-$version-$platform
            printf 'Downloading %s %s\n' "$name" "$version" >&2
            fetch "$base/$release/$archive.tar.gz" "$stage/$archive.tar.gz" 1800
            [ "$(checksum "$stage/$archive.tar.gz")" = "$digest" ] || fail "checksum mismatch for $archive"
            tar -xzf "$stage/$archive.tar.gz" -C "$stage"
            source=$stage/$archive
        fi
        case "$name" in
            lithiumd)
                take bin/lithiumd
                if [ "$platform" = macos-arm64 ]; then take lib/Lithium.app; fi
                take install.sh
                ;;
            lithium)
                take bin/lithium
                take lib/opentui
                ;;
            lithium-gui)
                take bin/lithium-gui
                take lib/lithium-gui
                ;;
        esac
        if [ "$name" != lithium-gui ]; then
            if [ "$source" = "$current" ]; then
                take "licenses/$name"
            else
                mv "$source/licenses" "$stage/set/licenses/$name"
                mv "$source/LICENSE.md" "$stage/set/licenses/$name/"
            fi
        fi
        actual=$("$stage/set/bin/$name" --package-info) || fail "$name $version does not run on this machine"
        [ "$actual" = "$name $version $threads $machines" ] || fail "wrong package or protocols in $name $version"
    done < "$stage/selected"
    cp "$stage/selected" "$stage/set/components"
    # Each program started from this set locks the file while it runs, which keeps the set from being removed.
    : > "$stage/set/in-use"
}

take() {
    if [ "$source" != "$current" ]; then
        mv "$source/$1" "$stage/set/$1"
    elif [ "$platform" = macos-arm64 ]; then
        cp -RPp "$source/$1" "$stage/set/$1"
    else
        cp -al "$source/$1" "$stage/set/$1"
    fi
}

activate() {
    # Serialize the compare and rename, including two interfaces updating at once.
    mkdir "$versions/.switching" 2>/dev/null || fail "another installation is switching versions. Try again"
    locked=yes
    [ "$(readlink "$current" || :)" = "$previous" ] || fail "the installation changed. Try again"
    folder=set-${stage##*.}
    [ ! -e "$versions/$folder" ] || fail "cannot create $folder"
    mv "$stage/set" "$versions/$folder"
    ln -s "$folder" "$stage/current"
    if [ "$platform" = macos-arm64 ]; then
        mv -fh "$stage/current" "$current"
    else
        mv -Tf "$stage/current" "$current"
    fi
    rmdir "$versions/.switching"
    locked=no
}

# Put the set in use together again without one interface, downloading nothing. No set changes in
# place, so the daemon and an open interface keep the files they run from.
remove_interface() {
    if [ "$tui" = yes ]; then name=lithium; else name=lithium-gui; fi
    channel=$(head -n 1 "$installed" | cut -d' ' -f1)
    awk -v name="$name" '$1 != name' "$installed" > "$stage/selected"
    ! cmp -s "$installed" "$stage/selected" || fail "$name is not installed"
    assemble
    activate
}

cleanup() {
    close_menu
    if [ "$locked" = yes ]; then rmdir "$versions/.switching"; fi
    rm -rf "$stage"
}

main() {
    action=install channel= startup= tui= desktop= headless=no migrate=no interactive=no held=
    if [ "$#" = 0 ] && ( : </dev/tty ) 2>/dev/null; then
        exec 3<>/dev/tty
        interactive=yes
    else
        # A newly fetched menu must be able to replace an old one. Unattended
        # calls still use the installer packaged with the installed daemon.
        # A plan that names its packages is about another manager's, not that installer's.
        current=${LITHIUM_HOME:-$HOME/.lithium}/versions/current
        case " $* " in
            *' lithiumd='*) ;;
            *)
                if [ -f "$current/components" ] && [ "$0" != "$current/install.sh" ]; then
                    exec sh "$current/install.sh" "$@"
                fi ;;
        esac
    fi
    for arg do
        case "$arg" in
            plan|upgrade|remove) action=$arg ;;
            lithiumd=*@*|lithium=*@*|lithium-gui=*@*) held="$held $arg" ;;
            install|--tui) tui=yes ;;
            headless|--headless) headless=yes ;;
            app|--desktop) desktop=yes ;;
            --migrate) migrate=yes ;;
            --stable|--dev) [ -z "$channel" ] || fail "choose one channel"; channel=${arg#--} ;;
            --service|--no-service)
                [ -z "$startup" ] || fail "choose one startup option"
                if [ "$arg" = --service ]; then startup=yes; else startup=no; fi ;;
            --help|-h)
                printf '%s\n' 'Usage: install.sh [--stable|--dev] [--headless | --tui | --desktop | --tui --desktop] [--service|--no-service] [--migrate]'
                return ;;
            *) fail "unknown option $arg. See --help" ;;
        esac
    done
    [ "$headless" = no ] || [ -z "$tui$desktop" ] || fail "choose --headless or an interface"
    case "$action" in
        remove)
            [ "$tui$desktop" = yes ] && [ -z "$startup$channel" ] && [ "$headless$migrate" = nono ] ||
                fail "remove takes --tui or --desktop" ;;
        plan|upgrade)
            [ -z "$tui$desktop$startup" ] && [ "$headless$migrate" = nono ] || fail "updates keep the installed selection" ;;
    esac
    [ -z "$held" ] || [ "$action" = plan ] || fail "name installed packages only to plan their update"
    repository=john-ezra/lithium
    base=${LITHIUM_RELEASE_BASE_URL:-https://github.com/$repository/releases/download}
    LITHIUM_RELEASE_TAG=${LITHIUM_RELEASE_TAG:-}
    if [ -n "$LITHIUM_RELEASE_TAG" ] && [ -z "$channel" ]; then channel=${LITHIUM_RELEASE_TAG%%-*}; fi
    if [ -n "${LITHIUM_RELEASE_BASE_URL:-}" ] && [ -z "$LITHIUM_RELEASE_TAG" ]; then
        fail "set LITHIUM_RELEASE_TAG to select a release on the custom download server"
    fi
    if [ -n "${LITHIUM_VERSION:-}" ]; then
        fail "each package has its own version. Unset LITHIUM_VERSION and select a channel or LITHIUM_RELEASE_TAG"
    fi
    home=${LITHIUM_HOME:-$HOME/.lithium}
    bin_dir=${LITHIUM_INSTALL_BIN_DIR:-$HOME/.local/bin}
    case "$home" in /*) ;; *) home=$PWD/$home ;; esac
    case "$bin_dir" in /*) ;; *) bin_dir=$PWD/$bin_dir ;; esac
    versions=${home%/}/versions
    current=$versions/current
    previous=$(readlink "$current" || :)
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) platform=linux-x64 ;;
        Linux-aarch64) platform=linux-arm64 ;;
        Darwin-arm64) platform=macos-arm64 ;;
        *) fail "no release is built for $(uname -s) $(uname -m)" ;;
    esac

    find_installation
    if [ "$action" != install ] && [ "$installed" = /dev/null ]; then fail "no component installation to update"; fi

    service_name=${LITHIUM_SERVICE:-lithiumd}
    case "$platform" in
        macos-*) service=$HOME/Library/LaunchAgents/$service_name.plist ;;
        linux-*)
            case "${XDG_CONFIG_HOME:-}" in /*) config=$XDG_CONFIG_HOME ;; *) config=$HOME/.config ;; esac
            service=$config/systemd/user/$service_name.service ;;
    esac
    fresh=yes
    if [ -n "$previous$legacy" ] || [ "$migrate" = yes ] || [ -e "$service" ] || [ -L "$service" ]; then fresh=no; fi
    if [ "$interactive" = no ]; then channel=${channel:-stable}; fi
    case "$channel" in ''|stable|dev) ;; *) fail "unknown update channel" ;; esac
    for tool in curl tar awk; do command -v "$tool" >/dev/null || fail "$tool is required"; done
    if command -v sha256sum >/dev/null 2>&1; then
        checksum() { sha256sum < "$1" | cut -d' ' -f1; }
    elif command -v shasum >/dev/null 2>&1; then
        checksum() { shasum -a 256 < "$1" | cut -d' ' -f1; }
    else
        fail "sha256sum or shasum is required"
    fi

    locked=no saved_tty=
    if [ "$action" = plan ]; then
        stage=$(mktemp -d "${TMPDIR:-/tmp}/lithium.XXXXXXXX")
    else
        mkdir -p "$versions"
        stage=$(mktemp -d "$home/.install.XXXXXXXX")
    fi
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    trap 'exit 129' HUP
    if [ "$action" = remove ]; then
        remove_interface
        return
    fi
    if [ -z "$held" ]; then
        if [ -z "$tui$desktop$previous$legacy" ] && [ "$headless" = no ]; then tui=yes; fi
        if [ -x "$existing/lithium" ]; then tui=keep; fi
        if [ -x "$existing/lithium-gui" ]; then desktop=keep; fi
    fi
    if [ "$interactive" = yes ]; then
        interactive_install
        if [ -n "$legacy" ]; then confirm_migration; fi
    else
        release=$(index)
        desktop_availability
        if [ -n "$held" ]; then held_packages; fi
    fi
    commands=lithiumd
    if [ "$tui" = yes ] || [ "$tui" = keep ]; then commands="$commands lithium"; fi
    if [ "$desktop" = yes ] || [ "$desktop" = keep ]; then
        [ "$available" = yes ] || fail "the experimental desktop app needs a Linux archive and glibc 2.35 or newer"
        commands="$commands lithium-gui"
    fi
    select_packages
    if [ "$action" = plan ]; then cat "$stage/selected"; return; fi
    if [ "$action" = upgrade ]; then
        [ "$(cat "$stage/selected")" = "${LITHIUM_EXPECTED_COMPONENTS:-}" ] ||
            fail "the update changed. Check again in Settings or use lithium update"
    else
        for name in $commands; do
            link=$bin_dir/$name
            if [ -L "$link" ]; then
                [ "$(readlink "$link")" = "$current/bin/$name" ] || fail "$link points elsewhere. Set LITHIUM_INSTALL_BIN_DIR"
            elif [ -e "$link" ]; then
                fail "$link already exists. Set LITHIUM_INSTALL_BIN_DIR"
            fi
        done
        mkdir -p "$bin_dir"
    fi
    if ! cmp -s "$installed" "$stage/selected"; then
        assemble
        activate
    fi
    [ "$action" = install ] || return 0
    for name in $commands; do
        [ -L "$bin_dir/$name" ] || ln -s "$current/bin/$name" "$bin_dir/$name"
    done
    if [ -x "$current/bin/lithium-gui" ]; then
        "$bin_dir/lithium-gui" launcher install >/dev/null || fail "retry with lithium-gui launcher install"
    fi
    if [ "$fresh" = no ]; then
        printf 'Background server startup at login is unchanged.\n'
    elif [ "${startup:-yes}" = yes ]; then
        "$bin_dir/lithiumd" service install ||
            fail "the commands are installed. Check the error above, then retry with lithiumd service install"
    fi
    case ":$PATH:" in
        *":$bin_dir:"*) ;;
        *) printf 'Add %s to your PATH and open a new terminal.\n' "$bin_dir" ;;
    esac
    printf 'Installed on %s\n' "$channel"
    awk 'NR>1 { print "  " $1 " " $2 }' "$current/components"
    if [ "$migrate" = yes ]; then
        if [ "$legacy" = mise ]; then
            printf 'Your mise installation is still in place. Verify the commands in %s.\n' "$bin_dir"
        fi
        printf 'Before opening Lithium, finish switching your commands and background server.\n'
        printf 'https://github.com/%s/blob/%s/docs/TECHNICAL.md#moving-from-the-combined-package-or-mise\n' "$repository" "$release"
        return 0
    fi
    if [ -x "$current/bin/lithium" ]; then printf 'Run lithium to get started.\n'; fi
    if [ -x "$current/bin/lithium-gui" ]; then printf 'Open Lithium (experimental) in your app launcher.\n'; fi
}

main "$@"
