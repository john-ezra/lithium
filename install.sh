#!/bin/sh
# curl -fsSL https://raw.githubusercontent.com/john-ezra/lithium/main/install.sh | sh
# With a terminal, ask which applications to install. For unattended use, choose
# --headless, --tui, --desktop or both interfaces, --stable or --dev, and --service or --no-service.
# --path adds the folder of commands to PATH in the login shell's startup file, which an unattended run otherwise
# leaves alone.
# --mise has mise hold the programs, where the installer's own folders otherwise do, and --no-mise those folders.
# Asked of an installation the other holds, either moves it there.
# Everything runs inside main so a truncated download cannot begin an installation.
set -eu

fail() {
    printf 'lithium install: %s\n' "$1" >&2
    exit 1
}

# Connecting is tried once more where it stalls. A download that stalls once connected is not begun again.
fetch() {
    curl -qfsSL --connect-timeout 15 --retry 1 --retry-max-time 30 --max-time "${3:-30}" -o "$2" "$1" ||
        fail "cannot download $1"
}

toggle() {
    if [ "$1" = yes ]; then printf no; else printf yes; fi
}

# Nothing records who installed Lithium. The installer's own folders hold an installation where their link is, and
# mise holds one where its tools do. With no owner named the holder is the installer's folders before mise. An
# installation that names an owner takes the programs from the other where it holds them, and anything else is done
# to the owner named.
find_installation() {
    existing=$current/bin
    legacy= was= holder= kept=
    # A plan is told what mise holds, whatever this machine does.
    if [ -n "$held" ]; then
        owner=mise holder=mise
        return
    fi
    if [ -n "$owner" ] || [ -z "$previous" ]; then mise_held; fi
    scripted=${previous:+script} mised=${held:+mise}
    case "$action-$owner" in
        install-script) holder=${mised:-$scripted} ;;
        *-script) holder=$scripted held= was= ;;
        install-mise|*-) holder=${scripted:-$mised} ;;
        *-mise) holder=$mised ;;
    esac
    case "$holder" in
        mise)
            existing=$installs/lithiumd/latest/bin
            kept=$(mise_declared) || kept=$was ;;
        script)
            if [ -f "$current/components" ]; then
                kept=$("$current/bin/lithiumd" --update-channel 2>/dev/null) || kept=$(head -n 1 "$current/components" | cut -d' ' -f1)
            else
                legacy=combined
            fi ;;
        *)
            [ "$action" = install ] || [ "$owner" != mise ] || fail "mise holds no Lithium packages here"
            [ ! -e "$current" ] || fail "$current is not an installer link"
            # Recognize the combined package on PATH without running mise or reading its configuration.
            found=$(command -v lithiumd || :)
            case "$action-$found" in
                install-"$combined"/*/bin/lithiumd)
                    legacy=mise
                    existing=${found%/*}
                    owner=${owner:-mise} ;;
            esac ;;
    esac
    owner=${owner:-${holder:-script}}
    if [ -z "$channel" ]; then channel=$kept; fi
    if [ -n "$legacy" ] && [ -z "$channel" ]; then
        version=$(CDPATH='' cd -P "$existing/.." && pwd -P)
        case "${version##*/}" in *-build.*) channel=dev ;; *) channel=stable ;; esac
    fi
}

# Whether the programs are to leave the owner that holds them for the other.
moving() {
    [ -n "$holder" ] && [ "$holder" != "$owner" ]
}

# An owner in words.
named() {
    case "$1" in mise) printf mise ;; *) printf "the installer's folders" ;; esac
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
    if [ "$choice" = yes ]; then
        if [ "$owner" = mise ]; then
            checkbox mise yes "Install with mise"
            if moving; then
                line "      mise takes the programs over from $home."
            else
                line "      mise holds the programs, and its configuration can set them up again."
            fi
        else
            checkbox mise no "Install with mise"
            if moving; then
                line "      The installer takes the programs over from mise, into $home."
            else
                line "      The installer keeps the programs in $home."
            fi
        fi
        line
    fi
    # Last, so that choosing mise takes away no row above the one in focus.
    if path_offered; then
        checkbox path "$path" "Add $shown to your PATH (recommended)"
        if [ "$path" = yes ]; then
            line "      Adds one line to $rc, so that a new terminal finds the commands."
        else
            line "      The installer ends with the command that adds it."
        fi
        line
    fi
    if [ "$count" = 0 ]; then
        line "All available components are already installed."
        close_menu
        printf '%s' "$screen"
        "${owner}_path"
        exit 0
    fi
    if [ -n "$notice" ]; then line "$notice"; fi
    case "$count" in
        0) line "Enter Review   $exit_keys" ;;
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
    if adding_path; then
        line "One line in $rc will add $shown to your PATH."
    elif path_offered; then
        line "$shown stays off your PATH. The installer ends with the command that adds it."
    fi
    if moving; then
        line "The programs move from $(named "$holder") to $(named "$owner")."
        while IFS= read -r ended; do line "$ended"; done < "$stage/ends"
    elif [ "$owner" = mise ]; then
        line "mise holds the programs and installs their updates."
    elif [ "$choice" = yes ]; then
        line "The installer keeps the programs in $home."
    fi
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
        page=channel channel=${channel:-stable} exit_keys="Esc Back   Q Cancel"
        if [ "$channel" = dev ]; then focus=2; fi
    fi
    if [ "$fresh" = yes ]; then startup=yes; fi
    if [ "$reach" = open ]; then path=yes; fi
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
                    path) path=$(toggle "$path") ;;
                    mise) if [ "$owner" = mise ]; then owner=script; else owner=mise; fi ;;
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
                        if moving && [ "$channel" != "$kept" ]; then
                            notice="A move keeps the channel, and this machine follows $kept. Choose $channel in Settings > Updates first."
                        # A run that is only about PATH goes on either way, to add the line or to hand over its command.
                        elif [ -x "$existing/lithiumd" ] && [ "$tui" != yes ] && [ "$desktop" != yes ] && ! moving && ! path_offered; then
                            notice="Select an interface with Space to add it."
                        else
                            if moving; then
                                line
                                line "Asking the installed copy what a move ends…"
                                draw
                                # Its refusal is told on the person's own screen.
                                if ! (removal) 2>"$stage/error"; then
                                    close_menu
                                    cat "$stage/error" >&2
                                    exit 1
                                fi
                            fi
                            page=review package_focus=$focus focus=1
                        fi ;;
                    review) close_menu; return ;;
                esac ;;
        esac
    done
}

# Whether a person can be asked: at the menu's terminal, or at one opened for the question.
terminal() {
    if [ "$asking" = no ] && ( : </dev/tty ) 2>/dev/null; then
        exec 3<>/dev/tty
        asking=yes
    fi
    [ "$asking" = yes ]
}

# Running work may end, so a person agrees first: at the terminal where there is one, and with --migrate where there
# is none. $stage/asks says what is to happen, $1 asks, and $2 says why a run without a terminal stops.
agree() {
    if [ "$migrate" = yes ]; then
        cat "$stage/asks"
        return
    fi
    if ! terminal; then
        cat "$stage/asks" >&2
        fail "$2"
    fi
    cat "$stage/asks" >&3
    printf '%s [y/N] ' "$1" >&3
    IFS= read -r answer <&3 || fail "installation cancelled"
    case "$answer" in y|Y|yes|Yes) ;; *) printf 'No changes made.\n'; exit 0 ;; esac
}

# The one-time move of the older combined package, which cannot be asked what its ending ends.
agree_to_migrate() {
    {
        printf '\nYour %s installation needs a one-time move to separate packages.\n' "$legacy"
        if [ "$owner" = mise ]; then
            printf 'mise will hold each selected program as a tool of its own, and your data is kept.\n'
            printf 'The combined tool leaves the configuration of mise, so that its commands do not compete. Its files stay.\n'
        else
            printf 'The installer will add all selected commands to %s and keep your data.\n' "$bin_dir"
        fi
        case "$owner-$(service_program)" in
            mise-"$combined"/*)
                printf 'Finish active work first. The login service is taken over, which restarts the server where it starts at login.\n' ;;
            *) printf 'Finish active work first. The running server will not restart.\n' ;;
        esac
        if [ "$legacy-$owner" = mise-script ]; then
            printf 'You will need to switch your commands and any login service from mise.\n'
        fi
    } > "$stage/asks"
    agree 'Continue with the one-time migration?' \
        "found a $legacy installation. Finish active work and run with --migrate to move it once"
}

# What the copy that holds Lithium says its removal would take away and end, asked before anything changes. A copy
# from before it could leave its login service to another cannot hand itself over.
removal() {
    "$existing/lithiumd" uninstall --help 2>/dev/null | grep -q -e --keep-service ||
        fail "the copy of Lithium held by $(named "$holder") is from before it could hand itself over. Update Lithium first, then run this again"
    "$existing/lithiumd" uninstall --keep-service --dry-run > "$stage/removal" ||
        fail "the copy of Lithium held by $(named "$holder") did not say what its removal would end, so nothing was changed"
    # The work it would end is what it tells last.
    sed -n '/^Stopping the daemon /,$p' "$stage/removal" > "$stage/ends"
}

agree_to_move() {
    {
        printf '\nLithium moves from %s to %s, on %s.\n' "$(named "$holder")" "$(named "$owner")" "$channel"
        printf 'The programs are installed there first.\n'
        printf 'The copy held by %s then removes itself, and a login service it leaves is taken over with its settings.\n' "$(named "$holder")"
        printf 'That copy says of its removal:\n'
        grep -v '^To install Lithium again' "$stage/removal" | sed 's/^/  /'
    } > "$stage/asks"
    agree "Move Lithium to $(named "$owner")?" \
        "a move stops the daemon, and there is no terminal to ask at. Run this again with --migrate to agree to it"
}

# The copy that held Lithium removes itself, as it said it would: it stops its daemon, which ends the work agreed to,
# and leaves a login service's file for the new copy. Nothing is taken back from here on: the new owner holds every
# program, and running this again finishes what is left.
hand_over() {
    if ! "$existing/lithiumd" uninstall --keep-service --yes > "$stage/removed" 2>&1; then
        grep -v '^To install Lithium again' "$stage/removed" >&2
        fail "the programs are now held by $(named "$owner"), and the copy held by $(named "$holder") is still there, with any daemon it runs. \
Run this again with $(option) to finish the move"
    fi
}

# What tells this installer of an owner.
option() {
    case "$owner" in mise) printf '%s' --mise ;; *) printf '%s' --no-mise ;; esac
}

# The program the login service starts, as lithiumd service install writes it in the service's file.
service_program() {
    [ -f "$service" ] || return 0
    case "$platform" in
        macos-*)
            sed -n '/<key>ProgramArguments<\/key>/,/<\/array>/s/^ *<string>\(.*\)<\/string>$/\1/p' "$service" |
                sed -e 's/&lt;/</g' -e 's/&gt;/>/g' -e 's/&amp;/\&/g' ;;
        *)
            sed -n -e 's/^ExecStart="\([^"]*\)".*/\1/p' -e 's/^ExecStart=\([^" ][^ ]*\).*/\1/p' "$service" |
                sed 's/%%/%/g' ;;
    esac | head -n 1
}

# The installed daemon takes the login service over with the settings its file has, on or off at login as it is. The
# daemon says what became of it.
take_service() {
    "$("${owner}_command" lithiumd)" service install --keep-settings
}

# mise's caller names each package it holds with its version and the release it came from. Those releases give the
# rows that a set's own components file would.
held_packages() {
    : > "$stage/held"
    for package in $held; do
        name=${package%%=*}
        version=${package#*=}
        from=${version##*@}
        version=${version%@*}
        case "$from" in stable-[0-9]*|dev-[0-9]*) ;; *) fail "invalid release tag for $name" ;; esac
        case "$from" in *[!a-z0-9.-]*) fail "invalid release tag for $name" ;; esac
        [ -f "$stage/$from" ] || fetch "$base/$from/components" "$stage/$from"
        [ -s "$stage/held" ] || head -n 1 "$stage/$from" > "$stage/held"
        awk -v name="$name" -v version="$version" -v platform="$platform" '
            $1==name && $2==version && $5==platform { print; found=1 }
            END { exit !found }
        ' "$stage/$from" >> "$stage/held" || fail "$from does not hold the installed $name $version"
    done
    grep -q '^lithiumd ' "$stage/held" || fail "the daemon is missing from the installed packages"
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
# In a move, $had holds what the other owner does, and no program is taken back to an older version than that.
# What mise holds changes only for a release dated after the one it came from: the channels share mise's dates, and
# its link leads to the highest one installed. So a package asked onto the other channel stays until that channel
# has such a release, as one waits for a build that includes its work.
select_packages() {
    dated=
    if [ "$owner" = mise ]; then dated=$held; fi
    awk -v platform="$platform" -v commands="$commands" -v action="$action" -v had="$had" \
        -v dated="$dated" -v release="${release#*-}" '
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
        function later(a,b,    i,x,y) {
            split(a,x,/[.-]/)
            split(b,y,/[.-]/)
            for (i=1; i<=4; i++) if (x[i]+0 != y[i]+0) return x[i]+0 > y[i]+0
            return 0
        }
        BEGIN {
            while ((getline theirs < had) > 0) {
                split(theirs, held)
                if (held[5]==platform) moved[held[1]]=theirs
            }
            n=split(dated,each," ")
            for (i=1; i<=n; i++) {
                split(each[i],part,/[=@]/)
                sub(/^[a-z]+-/,"",part[3])
                from[part[1]]=part[3]
            }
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
                keep=old[2] && (action=="install" || !newer(nextrow[2],old[2]) || nextrow[7]+0 < old[7]+0 ||
                    ((name in from) && !later(release,from[name])))
                if (old[2]==nextrow[2] && old[6]!=nextrow[6]) refuse(name " changed without a new version")
                row[i]=keep ? installed[name] : offered[name]
                split(row[i],pkg)
                if (i==1) { threads=pkg[3]; machines=pkg[4] }
                if (threads!=pkg[3] || machines!=pkg[4])
                    refuse(name " is incompatible with this daemon. Update the installed components together first.")
                if (name in moved) {
                    split(moved[name],held)
                    if (newer(held[2],pkg[2]) || pkg[7]+0 < held[7]+0)
                        refuse("this release holds " name " " pkg[2] ", older than the installed " held[2] ", and a move takes no program back. Run this again when the channel has a later release.")
                    if (held[2]==pkg[2] && held[6]!=pkg[6]) refuse(name " changed without a new version")
                }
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
    # The one folder this leaves in the home while it works, beside the versions the set is to join.
    build=$(mktemp -d "$home/.install.XXXXXXXX")
    mkdir -p "$build/set/bin" "$build/set/lib" "$build/set/licenses"
    while read -r name version threads machines system digest revision; do
        [ "$name" != "$channel" ] || continue
        if grep -Fq "$name $version $threads $machines $system $digest $revision" "$installed"; then
            source=$current
        else
            archive=$name-$version-$platform
            printf 'Downloading %s %s\n' "$name" "$version" >&2
            fetch "$base/$release/$archive.tar.gz" "$build/$archive.tar.gz" 1800
            [ "$(checksum "$build/$archive.tar.gz")" = "$digest" ] || fail "checksum mismatch for $archive"
            tar -xzf "$build/$archive.tar.gz" -C "$build"
            source=$build/$archive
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
                mv "$source/licenses" "$build/set/licenses/$name"
                mv "$source/LICENSE.md" "$build/set/licenses/$name/"
            fi
        fi
        actual=$("$build/set/bin/$name" --package-info) || fail "$name $version does not run on this machine"
        [ "$actual" = "$name $version $threads $machines" ] || fail "wrong package or protocols in $name $version"
    done < "$stage/selected"
    cp "$stage/selected" "$build/set/components"
    # Each program started from this set locks the file while it runs, which keeps the set from being removed.
    : > "$build/set/in-use"
}

take() {
    if [ "$source" != "$current" ]; then
        mv "$source/$1" "$build/set/$1"
    elif [ "$platform" = macos-arm64 ]; then
        cp -RPp "$source/$1" "$build/set/$1"
    else
        cp -al "$source/$1" "$build/set/$1"
    fi
}

activate() {
    # Serialize the compare and rename, including two interfaces updating at once.
    mkdir "$versions/.switching" 2>/dev/null || fail "another installation is switching versions. Try again"
    locked=yes
    [ "$(readlink "$current" || :)" = "$previous" ] || fail "the installation changed. Try again"
    folder=set-${build##*.}
    [ ! -e "$versions/$folder" ] || fail "cannot create $folder"
    mv "$build/set" "$versions/$folder"
    ln -s "$folder" "$build/current"
    if [ "$platform" = macos-arm64 ]; then
        mv -fh "$build/current" "$current"
    else
        mv -Tf "$build/current" "$current"
    fi
    rmdir "$versions/.switching"
    locked=no
}

# The installer's own folders: a verified set of the selection, switched to with one link, and a link to each
# command in the command directory.
script_install() {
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
        mkdir -p "$versions"
        assemble
        activate
    fi
    [ "$action" = install ] || return 0
    for name in $commands; do
        [ -L "$bin_dir/$name" ] || ln -s "$current/bin/$name" "$bin_dir/$name"
    done
}

# The path a command is started by, which leads to the version in use whatever that comes to be.
script_command() {
    printf '%s\n' "$bin_dir/$1"
}

# Whether $1 can be pasted into a shell as it stands, with nothing in it to quote.
plain() {
    case "$1" in ''|*[!A-Za-z0-9_./-]*) return 1 ;; esac
}

# The folder a shell reads its startup file from: $1 where the person set one, else $2. One that would need quoting
# gives none, as the usual folder is not read then.
startup_folder() {
    if [ -z "$1" ]; then printf '%s' "$2"; elif plain "$1"; then printf '%s' "$1"; fi
}

# No program can change the PATH of the shell that started it, so where the folder of commands is missing from PATH
# it is added in the startup file of the shell the person logs in with: by the installer where they agree to it, and
# otherwise by one command they are handed. This finds how things stand, in reach:
#   on     the folder is on PATH
#   open   one line in a startup file would add it: adds is the line, rc the file as a person types it and rc_file
#          the file itself
#   added  that line is in the file, and a new terminal has the folder
#   none   there is no such line: an unknown shell, a folder or file that would need quoting, or bash on macOS, which
#          reads only the first of several startup files
# and once the installer has tried to add the line, new where it did and shut where the file could not be written.
# The line puts the folder last, where it comes ahead of no other command.
find_path() {
    reach=on
    case ":$PATH:" in *":$bin_dir:"*) return 0 ;; esac
    reach=none
    # Under the home, the folder is named by $HOME, and only what follows it has to be plain.
    case "$bin_dir" in
        "$HOME"/*) rest=${bin_dir#"$HOME"}; entry=\$HOME$rest; shown="~$rest" ;;
        *) rest=$bin_dir; entry=$bin_dir; shown=$bin_dir ;;
    esac
    plain "$rest" || return 0
    login=${SHELL:-} rc= first= adds="export PATH=\"\$PATH:$entry\""
    case "${login##*/}-$platform" in
        zsh-*)
            under=$(startup_folder "${ZDOTDIR:-}" '~')
            rc=${under:+$under/.zshrc} ;;
        bash-linux-*) rc='~/.bashrc' ;;
        fish-*)
            under=$(startup_folder "${XDG_CONFIG_HOME:-}" '~/.config')
            rc=${under:+$under/fish/config.fish} first=${under:+"mkdir -p $under/fish && "}
            # Not fish_user_paths, which goes ahead of the system's folders.
            adds="fish_add_path --append --path $entry" ;;
    esac
    [ -n "$rc" ] || return 0
    case "$rc" in '~'/*) rc_file=$HOME${rc#?} ;; *) rc_file=$rc ;; esac
    if grep -Fxq -- "$adds" "$rc_file" 2>/dev/null; then reach=added; else reach=open; fi
}

# Whether adding that line is the person's to choose. mise puts its own commands on PATH.
path_offered() {
    [ "$reach" = open ] && [ "$owner" != mise ]
}

# Whether this run is to write that line.
adding_path() {
    path_offered && [ "$path" = yes ]
}

# The line goes at the end, under one that says where it came from. A line break goes first where the file holds
# anything, which ends a last line left without its newline, so that nothing is joined to it. Nothing else in the
# file is read or changed.
add_to_path() {
    { mkdir -p "${rc_file%/*}" && if [ -s "$rc_file" ]; then echo >> "$rc_file"; fi &&
        printf '# Added by the Lithium installer\n%s\n' "$adds" >> "$rc_file"; } 2>/dev/null
}

script_path() {
    if adding_path; then
        if add_to_path; then reach=new; else reach=shut; fi
    fi
    case "$reach" in
        new) printf '\nAdded %s to your PATH, in %s. Open a new terminal for it to take effect.\n' "$bin_dir" "$rc" ;;
        added) printf '\n%s already adds %s to your PATH. Open a new terminal for it to take effect.\n' "$rc" "$bin_dir" ;;
        open)
            printf '\n%s is not on your PATH yet. Add it with:\n\n' "$bin_dir"
            printf "    %sprintf '\\\\n%%s\\\\n' '%s' >> %s\n\n" "$first" "$adds" "$rc"
            printf 'Then open a new terminal.\n' ;;
        # A file that cannot be written is the person's to change, in whatever way they keep it.
        shut)
            printf '\n%s could not be written, so %s is not on your PATH yet. Add this line to it:\n\n' "$rc" "$bin_dir"
            printf '    %s\n\nThen open a new terminal.\n' "$adds" ;;
        none) printf '\n%s is not on your PATH yet. Add it in the startup file of your shell, then open a new terminal.\n' "$bin_dir" ;;
    esac
}

# Put the set in use together again without one interface, downloading nothing. No set changes in
# place, so the daemon and an open interface keep the files they run from.
script_remove() {
    installed=$current/components
    if [ "$tui" = yes ]; then name=lithium; else name=lithium-gui; fi
    channel=$(head -n 1 "$installed" | cut -d' ' -f1)
    awk -v name="$name" '$1 != name' "$installed" > "$stage/selected"
    ! cmp -s "$installed" "$stage/selected" || fail "$name is not installed"
    assemble
    activate
}

# mise is run from the home directory, where it reads the person's own configuration and no project's. Only a
# fetch reaches anything: every other run is offline. No run has mise ask its own project for a newer mise, which
# it otherwise does of itself.
mise_offline() {
    (CDPATH='' cd "$HOME" && MISE_DISABLE_UPDATE_WARNING=1 MISE_OFFLINE=1 mise "$@")
}

# mise's version service would be sent this repository's name, where GitHub answers the same questions, so the
# fetch does not ask it. A release published a moment ago is not in the list mise remembers.
mise_fetch() {
    (CDPATH='' cd "$HOME" && MISE_DISABLE_UPDATE_WARNING=1 \
        MISE_USE_VERSIONS_HOST=false MISE_FETCH_REMOTE_VERSIONS_CACHE=0s mise install "$1")
}

# What mise holds, in the words a plan is told it by. A tool counts where the program its link leads to says it is
# that package, so another's tool of the same name is left alone.
mise_held() {
    held=
    for name in lithiumd lithium lithium-gui; do
        tool=$(CDPATH='' cd -P "$installs/$name" 2>/dev/null && pwd -P) || continue
        folder=$(CDPATH='' cd -P "$tool/latest" 2>/dev/null && pwd -P) || continue
        [ "${folder%/*}" = "$tool" ] || continue
        set -- $("$folder/bin/$name" --package-info 2>/dev/null || :)
        [ "$#" = 4 ] && [ "$1" = "$name" ] || continue
        # Only a Dev build's version says which build it is.
        case "$2" in *-build.*) from=dev ;; *) from=stable ;; esac
        held="$held $name=$2@$from-${folder##*/}"
        if [ "$name" = lithiumd ]; then was=$from; fi
    done
    if [ -z "$was" ]; then held=; fi
}

# The one place that says how mise holds a package: a tool named for its program, which follows its channel's
# newest release and takes its own archive from it. The alias leads the name to this repository, and the
# repository's line keeps it from mise's version service when the person runs mise themselves. Each is written by
# mise, into the person's own configuration, and writing one again changes nothing.
mise_declare() {
    case "$1" in
        lithiumd) archive='^lithiumd-' ;;
        lithium) archive='^lithium-\d' ;;
        lithium-gui) archive='^lithium-gui-' ;;
    esac
    # The alias is first, as it makes the configuration file where there is none and the others do not.
    mise_offline tool-alias set "$1" "github:$repository" &&
        mise_offline config set --global --append settings.versions_host_exclude "$repository" &&
        mise_offline config set --global "tools.$1.version" latest &&
        mise_declare_channel "$1" &&
        mise_offline config set --global "tools.$1.minimum_release_age" 0s &&
        mise_offline config set --global "tools.$1.matching_regex" "$archive" ||
        fail "mise did not take the configuration for $1"
    # No other system has an archive of the desktop app, and the configuration may be shared with one.
    [ "$1" != lithium-gui ] || mise_offline config set --global --append "tools.$1.os" linux ||
        fail "mise did not take the configuration for $1"
}

# The two lines that say which channel a tool follows: its releases' tags begin with the channel, and only Dev's
# are prereleases.
mise_declare_channel() {
    case "$channel" in dev) prerelease=true ;; *) prerelease=false ;; esac
    mise_offline config set --global "tools.$1.version_prefix" "$channel-" &&
        mise_offline config set --global --type bool "tools.$1.prerelease" "$prerelease"
}

# Takes back all that mise_declare wrote for a tool, and every version of it that mise holds.
mise_undeclare() {
    mise_offline --quiet unuse --global --no-prune "$1" &&
        mise_offline --quiet uninstall --yes --all "$1" &&
        mise_offline tool-alias unset "$1" ||
        fail "mise did not remove $1"
}

# The repository's line goes with the last of the tools.
mise_forget() {
    mise_offline config set --global --remove settings.versions_host_exclude "$repository" ||
        fail "mise did not remove $repository from versions_host_exclude"
}

# Whether the person's own mise configuration leads a tool's name to this repository, installed here or not: the
# desktop app has no archive for a Mac, and the configuration may be shared with one.
mise_declares() {
    [ "$(mise_offline config get --global "tool_alias.$1" 2>/dev/null || :)" = "github:$repository" ]
}

# The channel the daemon's tool is declared on, which is the one a machine follows where mise holds the packages:
# mise takes each tool's next release from it, whoever asks. The builds installed can still be the other channel's,
# until this one has a release that comes after them.
mise_declared() {
    case "$(mise_offline config get --global tools.lithiumd.version_prefix 2>/dev/null || :)" in
        stable-) printf 'stable\n' ;;
        dev-) printf 'dev\n' ;;
        *) return 1 ;;
    esac
}

# Declares each of Lithium's tools on the channel, and installs nothing. Only those two lines change, so a version
# the person pinned stays theirs. The daemon's is last, so that a change that stops part-way still reads as the
# channel it was.
mise_follow() {
    for name in lithium-gui lithium lithiumd; do
        if mise_declares "$name"; then
            mise_declare_channel "$name" || fail "mise did not take the channel for $name"
        fi
    done
}

# Whether what mise holds is asked onto another channel than the one it is declared on.
changing_channel() {
    [ "$holder" = mise ] && [ -n "$kept" ] && [ "$channel" != "$kept" ]
}

# mise unpacks each changed package beside the versions it holds, and its link then leads to the new one. The
# tools are declared first, so that mise installs each by its own configuration, as it will every later update.
mise_install() {
    [ "$action" = install ] || fail "mise installs the updates of what it holds"
    undo=yes
    if changing_channel; then mise_follow; fi
    for name in $commands; do
        case " $held " in *" $name="*) ;; *) added="$added $name" ;; esac
        mise_declare "$name"
    done
    # A package has a call of its own, as mise takes two tools of one repository at one version for a single
    # install. The daemon is last, so that where another fails, the one whose change needs a restart has not moved.
    date=${release#*-}
    for name in $(awk '
        FILENAME==ARGV[1] { had[$0]; next }
        FNR>1 && !($0 in had) { changed = $1 " " changed }
        END { print changed }
    ' "$installed" "$stage/selected"); do
        [ -e "$installs/$name/$date" ] || fetched="$fetched $name@$date"
        printf 'Installing %s with mise\n' "$name" >&2
        mise_fetch "$name@$date" || fail "mise did not install $name"
    done
    while read -r name version threads machines rest; do
        # The first line names a release: the one asked for, or where nothing changes the one installed from.
        case "$name" in stable|dev) continue ;; esac
        actual=$("$(mise_command "$name")" --package-info) || fail "$name $version does not run on this machine"
        [ "$actual" = "$name $version $threads $machines" ] ||
            fail "mise selected another $name. Check its configuration"
    done < "$stage/selected"
    undo=no
}

mise_command() {
    printf '%s\n' "$installs/$1/latest/bin/$1"
}

mise_path() {
    case ":$PATH:" in *":${installs%/installs}/shims:"*) return ;; esac
    [ -n "${MISE_SHELL:-}" ] || printf 'Activate mise in your shell to have the commands on your PATH.\n'
}

# One interface, or with none named everything of Lithium's that mise holds. The daemon goes last, as this script
# is in its folder.
mise_remove() {
    case "$tui$desktop" in
        '') names="lithium-gui lithium lithiumd" ;;
        *) if [ "$tui" = yes ]; then names=lithium; else names=lithium-gui; fi ;;
    esac
    for name in $names; do
        case " $held " in
            *" $name="*) mise_undeclare "$name" ;;
            *)
                [ -z "$tui$desktop" ] || fail "$name is not installed"
                if mise_declares "$name"; then mise_undeclare "$name"; fi ;;
        esac
    done
    [ -n "$tui$desktop" ] || mise_forget
}

# A run that fails leaves mise as it found it: without the versions it fetched and the tools it declared, and with
# the packages it holds on the channel they were on.
mise_take_back() {
    [ "$undo" = yes ] || return 0
    undo=no
    printf 'Taking back what was installed with mise\n' >&2
    for version in $fetched; do mise_offline --quiet uninstall --yes "$version" || :; done
    for name in $added; do (mise_undeclare "$name") || :; done
    if [ -z "$held" ]; then
        (mise_forget) || :
    elif changing_channel; then
        (channel=$kept && mise_follow) || :
    fi
}

# The older combined tool leaves mise's configuration, so that no command of its competes with the tools that replace
# it. Its files stay: that copy cannot be asked to stop, and a daemon may still run from them.
mise_supersede() {
    mise_offline --quiet unuse --global --no-prune "github:$repository" || :
    if [ -n "$(mise_offline current "github:$repository" 2>/dev/null)" ]; then
        printf 'mise still selects the combined tool github:%s, from outside its global configuration.\n' "$repository"
        printf 'Take that line out, so that its commands do not compete with the new ones.\n'
    fi
}

# Whether mise still holds versions of the older combined tool, which it counts and sizes.
mise_left() {
    count=0
    for version in "$combined"/*; do
        if [ -d "$version" ] && [ ! -L "$version" ]; then count=$((count + 1)); fi
    done
    [ "$count" -gt 0 ] || return 1
    left="$count versions"
    if [ "$count" = 1 ]; then left="1 version"; fi
    left="$left of the older combined package, $(du -sh "$combined" | awk '{ print $1 }') in $combined"
    unload="mise uninstall --all github:$repository"
}

# Those versions are offered for removal where nothing leads into them: mise's configuration selects none, and
# neither lithiumd on PATH nor the login service starts from one.
mise_offer_left() {
    mise_left || return 0
    [ -z "$(mise_offline current "github:$repository" 2>/dev/null)" ] || return 0
    case "$(command -v lithiumd || :)" in "$combined"/*) return 0 ;; esac
    case "$(service_program)" in "$combined"/*) return 0 ;; esac
    if ! terminal; then
        printf 'mise still holds %s, which nothing uses. To remove that folder: %s\n' "$left" "$unload"
        return
    fi
    printf 'mise still holds %s, which nothing uses.\nRemove that folder? [y/N] ' "$left" >&3
    IFS= read -r answer <&3 || answer=
    case "$answer" in
        y|Y|yes|Yes)
            mise_offline --quiet uninstall --yes --all "github:$repository" || fail "mise did not remove it. Try: $unload"
            printf 'Removed it.\n' ;;
        *) printf 'It stays. To remove it: %s\n' "$unload" ;;
    esac
}

cleanup() {
    close_menu
    if [ "$locked" = yes ]; then rmdir "$versions/.switching"; fi
    mise_take_back
    rm -rf "$stage"
    if [ -n "$build" ]; then rm -rf "$build"; fi
    # A first installation that failed leaves no folder of versions behind.
    rmdir "$versions" 2>/dev/null || :
}

main() {
    action=install channel= startup= path= tui= desktop= headless=no migrate=no interactive=no asking=no held= owner=
    if [ "$#" = 0 ] && terminal; then
        interactive=yes
    else
        # A newly fetched menu must be able to replace an old one. Unattended
        # calls still use the installer packaged with the installed daemon.
        # A plan that names its packages is about what mise holds, not that installer's. A call that names
        # an owner stays here too, as an installed copy can be from before the owners were told apart, and so
        # does one that says what to do about PATH, which an older copy cannot be asked.
        current=${LITHIUM_HOME:-$HOME/.lithium}/versions/current
        case " $* " in
            *' lithiumd='*|*' --mise '*|*' --no-mise '*|*' --path '*|*' --no-path '*) ;;
            *)
                if [ -f "$current/components" ] && [ "$0" != "$current/install.sh" ]; then
                    exec sh "$current/install.sh" "$@"
                fi ;;
        esac
    fi
    for arg do
        case "$arg" in
            plan|upgrade|remove|channel) action=$arg ;;
            lithiumd=*@*|lithium=*@*|lithium-gui=*@*) held="$held $arg" ;;
            install|--tui) tui=yes ;;
            headless|--headless) headless=yes ;;
            app|--desktop) desktop=yes ;;
            --migrate) migrate=yes ;;
            --mise|--no-mise)
                [ -z "$owner" ] || fail "choose one of --mise and --no-mise"
                if [ "$arg" = --mise ]; then owner=mise; else owner=script; fi ;;
            --stable|--dev) [ -z "$channel" ] || fail "choose one channel"; channel=${arg#--} ;;
            --service|--no-service)
                [ -z "$startup" ] || fail "choose one startup option"
                if [ "$arg" = --service ]; then startup=yes; else startup=no; fi ;;
            --path|--no-path)
                [ -z "$path" ] || fail "choose one of --path and --no-path"
                if [ "$arg" = --path ]; then path=yes; else path=no; fi ;;
            --help|-h)
                printf '%s\n' 'Usage: install.sh [--stable|--dev] [--headless | --tui | --desktop | --tui --desktop] [--service|--no-service] [--path|--no-path] [--mise|--no-mise] [--migrate]'
                return ;;
            *) fail "unknown option $arg. See --help" ;;
        esac
    done
    [ "$headless" = no ] || [ -z "$tui$desktop" ] || fail "choose --headless or an interface"
    case "$action" in
        remove)
            # mise is also asked to remove all that it holds, which the installer's own folders need no script for.
            { [ "$tui$desktop" = yes ] || [ "$owner$tui$desktop" = mise ]; } && [ -z "$startup$path$channel" ] &&
                [ "$headless$migrate" = nono ] || fail "remove takes --tui or --desktop" ;;
        plan|upgrade)
            [ -z "$tui$desktop$startup$path" ] && [ "$headless$migrate" = nono ] || fail "updates keep the installed selection" ;;
        channel)
            [ "$owner$tui$desktop$startup$path" = mise ] && [ "$headless$migrate" = nono ] ||
                fail "channel takes --mise, and --stable or --dev to change it" ;;
    esac
    [ -z "$held" ] || [ "$action" = plan ] || fail "name installed packages only to plan their update"
    repository=john-ezra/lithium
    # Asked by the daemon, for Settings: the channel mise's configuration declares, or with one named, to declare
    # it. The installer's own folders follow the channel Settings keeps, and ask nothing here.
    if [ "$action" = channel ]; then
        command -v mise >/dev/null 2>&1 || fail "mise is not on PATH"
        if [ -n "$channel" ]; then mise_follow >/dev/null; fi
        mise_declared || fail "mise's own configuration declares no channel for lithiumd. Run the install command with --mise to declare it"
        return
    fi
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
    installs=${MISE_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/mise}/installs
    # Where mise keeps the older combined package, which was one tool named for this repository.
    combined=$installs/github-john-ezra-lithium
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) platform=linux-x64 ;;
        Linux-aarch64) platform=linux-arm64 ;;
        Darwin-arm64) platform=macos-arm64 ;;
        *) fail "no release is built for $(uname -s) $(uname -m)" ;;
    esac
    service_name=${LITHIUM_SERVICE:-lithiumd}
    case "$platform" in
        macos-*) service=$HOME/Library/LaunchAgents/$service_name.plist ;;
        linux-*)
            case "${XDG_CONFIG_HOME:-}" in /*) config=$XDG_CONFIG_HOME ;; *) config=$HOME/.config ;; esac
            service=$config/systemd/user/$service_name.service ;;
    esac

    undo=no added= fetched= build=
    find_installation
    if [ "$action" != install ] && [ -z "$holder" ]; then fail "no component installation to update"; fi
    if [ "$action" != install ] && [ -n "$legacy" ]; then fail "no component installation to update"; fi
    if [ "$legacy-$owner" = combined-mise ]; then
        fail "Lithium in $versions is one combined package, which cannot hand itself over. Run this without --mise first, which moves it to separate packages, then run it again with --mise"
    fi
    if moving && [ "$channel" != "$kept" ]; then
        # A machine follows the channel chosen in Settings, whichever builds are installed, so a move on that channel
        # may have no release to install from. Choosing the channel first always has one.
        fail "this machine follows $kept, and this asks for $channel. A move keeps the channel: choose $channel in Settings > Updates first, then run this again"
    fi
    if [ "$owner" = mise ] && [ "$action" != plan ]; then
        command -v mise >/dev/null 2>&1 || fail "mise is not on PATH. Install mise first, or leave out --mise"
    fi
    choice=no
    if [ "$interactive" = yes ] && [ "$legacy" != combined ] && command -v mise >/dev/null 2>&1; then choice=yes; fi

    fresh=yes
    if [ -n "$holder$legacy" ] || [ -e "$service" ] || [ -L "$service" ]; then fresh=no; fi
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
    # Nothing is left in the home but the set that the installer's own folders are given, while it is put together.
    stage=$(mktemp -d "${TMPDIR:-/tmp}/lithium.XXXXXXXX")
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    trap 'exit 129' HUP
    if [ "$action" = remove ]; then
        "${owner}_remove"
        return
    fi
    # What is installed stays, whichever owner it goes on with.
    if [ -z "$tui$desktop$holder$legacy" ] && [ "$headless" = no ]; then tui=yes; fi
    if [ "$holder" = mise ]; then
        for package in $held; do
            case "${package%%=*}" in
                lithium) tui=keep ;;
                lithium-gui) desktop=keep ;;
            esac
        done
    else
        if [ -x "$existing/lithium" ]; then tui=keep; fi
        if [ -x "$existing/lithium-gui" ]; then desktop=keep; fi
    fi
    # Only an installation looks at PATH, and one that mise is to hold without being asked has no use for the file.
    reach=on
    if [ "$action" = install ] && { [ "$interactive" = yes ] || [ "$owner" != mise ]; }; then find_path; fi
    if [ "$interactive" = yes ]; then
        interactive_install
    else
        release=$(index)
        desktop_availability
    fi
    commands=lithiumd
    if [ "$tui" = yes ] || [ "$tui" = keep ]; then commands="$commands lithium"; fi
    if [ "$desktop" = yes ] || [ "$desktop" = keep ]; then
        [ "$available" = yes ] || fail "the experimental desktop app needs a Linux archive and glibc 2.35 or newer"
        commands="$commands lithium-gui"
    fi
    # Each owner's packages, in the rows of a set's components file. The selection is made for the owner that is to
    # hold them, and in a move the other's say what must not be taken back.
    if moving && [ "$owner" = mise ]; then mise_held; fi
    script_rows=/dev/null mise_rows=/dev/null
    if [ -f "$current/components" ]; then script_rows=$current/components; fi
    if [ -n "$held" ]; then
        held_packages
        mise_rows=$stage/held
    fi
    case "$owner" in
        mise) installed=$mise_rows had=$script_rows ;;
        *) installed=$script_rows had=$mise_rows ;;
    esac
    if ! moving; then had=/dev/null; fi
    select_packages
    if [ "$action" = plan ]; then cat "$stage/selected"; return; fi
    if [ -n "$legacy" ]; then
        agree_to_migrate
    elif moving; then
        if [ ! -f "$stage/removal" ]; then removal; fi
        agree_to_move
    fi
    "${owner}_install"
    [ "$action" = install ] || return 0
    if moving; then hand_over; fi
    if [ "$legacy-$owner" = mise-mise ]; then mise_supersede; fi
    if grep -q '^lithium-gui ' "$stage/selected"; then
        "$("${owner}_command" lithium-gui)" launcher install >/dev/null || fail "retry with lithium-gui launcher install"
    fi
    # A login service whose program is gone starts nothing: the copy that held it was removed, by a move or by
    # lithiumd uninstall --keep-service. One that the older combined tool wrote leads to files that stay.
    daemon=$("${owner}_command" lithiumd)
    started=$(service_program)
    case "$legacy-$owner-$started" in mise-mise-"$combined"/*) superseded=yes ;; *) superseded=no ;; esac
    if [ -n "$started" ] && [ ! -e "$started" ]; then
        take_service || fail "the programs are held by $(named "$owner"), and the login service still starts $started, which is gone. \
Check the error above, then run this again or $daemon service install --keep-settings"
    elif [ "$superseded" = yes ]; then
        take_service || printf 'The login service still starts the older copy. To have it start this one: %s service install\n' "$daemon"
    elif [ "$fresh" = no ]; then
        printf 'Background server startup at login is unchanged.\n'
    elif [ "${startup:-yes}" = yes ]; then
        "$daemon" service install ||
            fail "the commands are installed. Check the error above, then retry with lithiumd service install"
    fi
    if changing_channel; then
        printf 'This machine follows %s now. What is installed stays for the moment:\n' "$channel"
    else
        printf 'Installed on %s\n' "$channel"
    fi
    awk 'NR>1 { print "  " $1 " " $2 }' "$stage/selected"
    if changing_channel; then
        printf 'Settings > Updates and lithium update install each package from a %s release that comes after it.\n' "$channel"
    fi
    if moving; then
        printf 'Lithium is held by %s now, and no longer by %s.\n' "$(named "$owner")" "$(named "$holder")"
        printf 'Where no login service starts the background server, opening an interface does.\n'
    fi
    if [ -n "$legacy" ]; then
        if [ "$legacy-$owner" = mise-script ]; then
            printf 'Your mise installation is still in place. Verify the commands in %s.\n' "$bin_dir"
        fi
        if [ "$owner" = mise ]; then
            if mise_left; then
                printf 'mise still holds %s, which a running server may still use.\n' "$left"
                printf 'Once none does, remove that folder with: %s\n' "$unload"
            fi
        else
            printf 'Before opening Lithium, finish switching your commands and background server.\n'
        fi
        printf 'https://github.com/%s/blob/%s/docs/TECHNICAL.md#from-the-older-combined-package\n' "$repository" "$release"
        "${owner}_path"
        return 0
    fi
    if grep -q '^lithium-gui ' "$stage/selected"; then printf 'Open Lithium (experimental) in your app launcher.\n'; fi
    if [ "$owner" = mise ]; then mise_offer_left; fi
    # What the person does next is said last, where it is still on the screen when they do it.
    "${owner}_path"
    if grep -q '^lithium ' "$stage/selected"; then printf 'Run lithium to get started.\n'; fi
}

main "$@"
