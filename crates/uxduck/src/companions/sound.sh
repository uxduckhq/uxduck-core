# Install sound support on a camera computer (ADR-0067 M4, S462). Runs as
# root in a transient systemd unit, as install.sh does, so a dropped SSH
# link does not stop it half way. It reads only the folder it is given:
# packages, the ones sound lacks, elements, the GStreamer elements sound
# runs, each checked by the ground station before it was sent, and name,
# what people call the computer, only ever said. It
# says what it does as "@step <title>", then that step's output, "@fail
# <why>" when the step failed, and last "@end done", "@end rolled-back" or
# "@end failed". When a step fails it removes only the packages it added,
# and every package that was there before stays as it was.
set -u
d=$1
export DEBIAN_FRONTEND=noninteractive LC_ALL=C
host=$(cat "$d/name" 2>/dev/null)
[ -n "$host" ] || host="The computer"
# How long it waits for another apt or dpkg to finish, such as an automatic
# update, before it says apt is locked. apt-get's own lock timeout.
LOCK_WAIT_S=120

step() { echo "@step $1"; }
fail() { echo "@fail $1"; }
apt() { apt-get -q -o "DPkg::Lock::Timeout=$LOCK_WAIT_S" "$@"; }

# Packages dpkg has on the computer, installed or part way, by name and
# architecture where it has several.
present() {
    dpkg-query -W -f '${binary:Package} ${db:Status-Abbrev}\n' 2>/dev/null |
        awk 'substr($2, 2, 1) !~ /[nc]/ { print $1 }' | sort -u
}
# Packages removed with only their settings left, which a failure keeps.
settings_only() {
    dpkg-query -W -f '${binary:Package} ${db:Status-Abbrev}\n' 2>/dev/null |
        awk 'substr($2, 2, 1) == "c" { print $1 }' | sort -u
}

# What apt-get says when it cannot reach a package server.
unreachable() {
    grep -q -e 'Temporary failure resolving' -e 'Could not resolve' -e 'Network is unreachable' -e 'Failed to fetch' -e 'Could not connect' -e 'Connection timed out' -e 'Unable to connect' "$1"
}

# What went wrong, in plain words, from what apt-get said in $1. apt-get
# update ends well when a list does not download, and then install cannot
# find the packages, so a server it could not reach is said first.
why() {
    if grep -q -e 'Could not get lock' -e 'Unable to acquire the dpkg frontend lock' -e 'is held by process' "$1"; then
        echo "Another program held apt's lock for more than $LOCK_WAIT_S s, often an automatic update. Try again when it finishes."
    elif unreachable "$1" || unreachable "$d/update.log"; then
        echo "$host couldn't reach its package servers. Connect the vehicle to the internet and try again."
    elif grep -q 'No space left on device' "$1"; then
        echo "$host ran out of disk space while installing."
    else
        unknown=$(sed -n -e 's/^E: Unable to locate package \(.*\)$/\1/p' -e "s/^E: Package '\([^']*\)' has no installation candidate$/\1/p" "$1" | sort -u | tr '\n' ' ')
        if [ -n "$unknown" ]; then
            echo "$host's package servers don't have ${unknown% }. Its apt sources may not include the archive with GStreamer."
        else
            said=$(grep '^E: ' "$1" | tail -n 1 | cut -c4-)
            echo "apt-get failed${said:+ with \"$said\"}."
        fi
    fi
}

# Removes the packages this run added, purging those that were never here
# and removing those whose settings were left, so the settings stay.
roll_back() {
    step "Remove only the packages this added"
    present > "$d/after"
    added=$(comm -13 "$d/before" "$d/after")
    if [ -z "$added" ]; then
        echo "It added no package."
        echo "@end failed"
        exit 0
    fi
    purge=""
    keep_settings=""
    for p in $added; do
        if grep -qxF "$p" "$d/settings"; then keep_settings="$keep_settings $p"; else purge="$purge $p"; fi
    done
    ok=yes
    # shellcheck disable=SC2086
    if [ -n "$purge" ]; then dpkg --purge $purge 2>&1 || ok=no; fi
    # shellcheck disable=SC2086
    if [ -n "$keep_settings" ]; then dpkg --remove $keep_settings 2>&1 || ok=no; fi
    if [ "$ok" = yes ]; then
        echo "@end rolled-back"
    else
        fail "Removing what it added failed too. Run sudo dpkg --purge$purge$keep_settings on $host."
        echo "@end failed"
    fi
    exit 0
}

set --
while IFS= read -r p; do
    case "$p" in
        "") ;;
        *[!a-z0-9.+-]*)
            step "Read what to install"
            fail "\"$p\" is not a package name. Nothing was changed."
            echo "@end failed"
            exit 0
            ;;
        *) set -- "$@" "$p" ;;
    esac
done < "$d/packages"
if [ $# -eq 0 ] || ! command -v apt-get >/dev/null 2>&1; then
    step "Read what to install"
    fail "There is nothing to install, or $host has no apt-get. Nothing was changed."
    echo "@end failed"
    exit 0
fi
present > "$d/before"
settings_only > "$d/settings"

step "Refresh the package lists"
apt update > "$d/update.log" 2>&1
code=$?
cat "$d/update.log"
if [ "$code" -ne 0 ]; then
    fail "$(why "$d/update.log") Nothing was installed."
    echo "@end failed"
    exit 0
fi

step "Install $* without the packages they only recommend"
apt install -y --no-install-recommends "$@" > "$d/apt.log" 2>&1
code=$?
cat "$d/apt.log"
if [ "$code" -ne 0 ]; then
    fail "$(why "$d/apt.log")"
    roll_back
fi

step "Check that gst-launch-1.0 runs and has every element sound uses"
if ! gst-launch-1.0 --version 2>&1; then
    fail "gst-launch-1.0 does not run after installing."
    roll_back
fi
lacking=""
while IFS= read -r e; do
    [ -n "$e" ] || continue
    gst-inspect-1.0 "$e" > /dev/null 2>&1 || lacking="$lacking $e"
done < "$d/elements"
if [ -n "$lacking" ]; then
    fail "GStreamer is installed but has no$lacking."
    roll_back
fi
echo "GStreamer has every element sound uses."
echo "@end done"
