#!/bin/sh
# Runs the server installer for real, as "root" in a throwaway user and mount namespace: /usr/local/bin,
# /usr/local/sbin, /etc/systemd/system and /run are empty memory file systems there; curl, systemctl, sleep and mv are
# stand-ins. Nothing outside is changed and no root is needed. The programs it installs are small scripts.
#
#   scripts/test-server-install.sh                  # the installer template
#   scripts/test-server-install.sh dist/<version>   # also the generated install.sh of a release with its x86_64 program
set -u

PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH

if [ "${1:-}" != --inside ]; then
    here=$(cd "$(dirname "$0")/.." && pwd)
    dist=
    [ -z "${1:-}" ] || dist=$(cd "$1" && pwd) || exit 2
    work=$(mktemp -d)
    sed -e 's/@VERSION@/1.2.0/g' -e 's#@BASE@#https://example.com/install/1.2.0#' "$here/install/install.sh.in" >"$work/install.sh"
    failed=0
    if [ "$(id -u)" -ne 0 ]; then
        for args in "--from $work/install.sh" "--remove"; do
            # shellcheck disable=SC2086
            if sh "$work/install.sh" $args 2>&1 | grep -q "run as root"; then
                echo "ok   without root ${args%% *} is refused"
            else
                echo "FAIL without root ${args%% *} is refused"
                failed=1
            fi
        done
    fi
    rm -rf "$work"
    unshare --user --map-root-user --mount sh "$here/scripts/test-server-install.sh" --inside "$here" "$dist" || failed=1
    [ "$failed" = 0 ] && echo "all passed"
    exit "$failed"
fi
here=$2
dist=$3

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for dir in /usr/local/bin /usr/local/sbin /etc/systemd/system /run; do
    mount -t tmpfs none "$dir" || exit 2
done
target=/usr/local/bin/stonewave
sd=$work/sd
mkdir "$sd"
failed=0

ok() { printf 'ok   %s\n' "$1"; }
no() {
    printf 'FAIL %s\n' "$1"
    sed 's/^/     | /' "$work/out" | tail -n 8
    failed=1
}
check() { # check <name> <command...>
    name=$1
    shift
    if "$@"; then ok "$name"; else no "$name"; fi
}
sum() { sha256sum "$1" | cut -d' ' -f1; }
is() { [ -f "$target" ] && [ "$(sum "$target")" = "$(sum "$1")" ]; }
clean() { [ ! -e "$target.new" ] && [ ! -e "$target.old" ] && [ ! -e "$target.old.tmp" ]; }
said() { grep -q -- "$1" "$work/out"; }

# prog <file> <version> [marker]: a program that only says its version and that doctor ran
prog() {
    cat >"$1" <<EOF
#!/bin/sh
# ${3:-fine}
case "\${1:-}" in
--version) echo "stonewave $2 (test)" ;;
doctor) echo "DOCTOR-RAN with \$PATH" ;;
esac
EOF
    chmod 0755 "$1"
}
# build <version of the installer> <program it carries>: install.sh, and the program as what the download serves
build() {
    s=$(sum "$2")
    sed -e "s/@VERSION@/$1/g" -e "s#@BASE@#https://example.com/install/$1#" \
        -e "s/@SHA256_X86_64@/$s/" -e "s/@SHA256_AARCH64@/$s/" "$here/install/install.sh.in" >"$work/install.sh"
    cp "$2" "$work/served"
}
run() { sh "$work/install.sh" "$@" >"$work/out" 2>&1; }

# ---- stand-ins, first in the installer's own PATH
cat >/usr/local/sbin/curl <<EOF
#!/bin/sh
printf '%s\n' "\$*" >>"$work/curl.args"
out=
while [ \$# -gt 0 ]; do [ "\$1" = -o ] && out=\$2; shift; done
cp "$work/served" "\$out"
EOF
# systemctl as far as the installer needs it: the daemon has a state and a process id, try-restart leaves a stopped unit alone
cat >/usr/local/sbin/systemctl <<EOF
#!/bin/sh
s="$sd"
printf '%s\n' "\$*" >>"\$s/log"
env >"\$s/env"
for unit in "\$@"; do :; done
state=\$(cat "\$s/state" 2>/dev/null || echo inactive)
start() {
    if [ -e "\$s/nothing_starts" ] || grep -q NEVER-STARTS $target; then
        echo failed >"\$s/state"
        return 1
    fi
    echo active >"\$s/state"
    echo \$((\$(cat "\$s/pid" 2>/dev/null || echo 100) + 1)) >"\$s/pid"
}
case "\$1:\$unit" in
is-active:stonewave-sshd.service | is-enabled:stonewave-sshd.service) [ -e "\$s/sshd_in_use" ] ;;
is-active:*) [ "\$state" = active ] ;;
is-enabled:*) [ -e "\$s/enabled" ] ;;
reset-failed:*) [ "\$state" != failed ] || echo inactive >"\$s/state" ;;
restart:*) start ;;
try-restart:*) [ "\$state" != active ] || start ;;
show:*) cat "\$s/pid" 2>/dev/null || echo 0 ;;
esac
EOF
# the wait after a restart: a program that crashes has been started again by then, under a new process id
cat >/usr/local/sbin/sleep <<EOF
#!/bin/sh
! grep -q CRASHES $target || echo \$((\$(cat "$sd/pid") + 1)) >"$sd/pid"
if [ -e "$work/during_wait" ]; then
    sig=\$(cat "$work/during_wait")
    rm "$work/during_wait"
    kill -"\$sig" "\$PPID"
fi
EOF
# the step that puts the new program in place can be followed by a signal
cat >/usr/local/sbin/mv <<EOF
#!/bin/sh
/usr/bin/mv "\$@" || exit 1
for last in "\$@"; do :; done
if [ -e "$work/after_mv" ] && [ "\$last" = $target ]; then
    sig=\$(cat "$work/after_mv")
    rm "$work/after_mv"
    kill -"\$sig" "\$PPID"
fi
EOF
chmod 0755 /usr/local/sbin/*

# a server that is connected: the daemon unit is there, enabled and running
connected() {
    : >/etc/systemd/system/stonewaved.service
    : >"$sd/enabled"
    echo active >"$sd/state"
    echo 100 >"$sd/pid"
    : >"$sd/log"
}
disconnected() { rm -f "$sd/enabled" && echo inactive >"$sd/state"; }
running() { [ "$(cat "$sd/state")" = active ]; }

prog "$work/old" 1.0.0
prog "$work/new" 1.2.0
# start <program>: it is what is installed, nothing is left over
start() {
    rm -rf "$target" "$target.new" "$target.old" "$target.old.tmp"
    cp -p "$1" "$target"
}

# ---- first install
build 1.2.0 "$work/new"
check "a dry run ends well" run --dry-run
check "and installs nothing" test ! -e "$target"
(umask 077 && run)
check "a fresh install ends well" test $? = 0
check "and puts the program in place" is "$work/new"
check "readable and runnable for everyone" test "$(stat -c %a "$target")" = 755
check "it runs doctor afterwards" said DOCTOR-RAN
check "which finds the program on its PATH" said "DOCTOR-RAN with .*:/usr/local/bin"
check "curl is asked for HTTPS only, without a curlrc" grep -q -- "^-q -fsSL --proto =https --tlsv1.2 " "$work/curl.args"
check "no leftovers" clean

before=$(stat -c '%y %i' "$target")
run
check "a second run says there is nothing to do" said "nothing to do"
check "a second run changes nothing" test "$before" = "$(stat -c '%y %i' "$target")"
chmod 0644 "$target"
run
check "the same program without the right to run gets it back" test -x "$target"

# ---- refusals
start "$work/old"
printf 'not the program\n' >"$work/wrong"
run --from "$work/wrong"
check "a wrong checksum is refused" said "checksum does not match"
check "and leaves the old program" is "$work/old"

head -n "$(($(wc -l <"$work/install.sh") - 2))" "$work/install.sh" >"$work/cut.sh"
sh "$work/cut.sh" >"$work/out" 2>&1
check "a cut off script does nothing" is "$work/old"

mkdir "$work/evil"
printf '#!/bin/sh\necho "%s  x"\n' "$(sum "$work/new")" >"$work/evil/sha256sum"
chmod 0755 "$work/evil/sha256sum"
PATH="$work/evil:$PATH" TMPDIR=/nonexistent run --from "$work/wrong"
check "programs from the caller's PATH are not used" said "checksum does not match"

prog "$work/newer" 999.0.0
start "$work/newer"
run
check "a newer version is not replaced" said "newer than"
check "and stays" is "$work/newer"

printf '#!/bin/sh\necho "something else 9.0.0"\n' >"$work/strange"
chmod 0755 "$work/strange"
start "$work/strange"
run
check "a program whose version cannot be read is not replaced" said "cannot read the version"
check "and stays" is "$work/strange"

printf '#!/bin/sh\n: >"%s"\necho "stonewave 1.0.0 (link)"\n' "$work/ran" >"$work/linked"
chmod 0755 "$work/linked"
rm -f "$target"
ln -s "$work/linked" "$target"
run
check "a link is not replaced" said "is a link or a folder"
check "and what it points to is not run" test ! -e "$work/ran"
rm -f "$target"
mkdir "$target"
run
check "a folder in its place is refused" said "is a link or a folder"
rmdir "$target"

printf 'garbage\n' >"$work/broken"
start "$work/old"
build 1.2.0 "$work/broken"
run
check "a program that does not start is not put in place" said "does not start"
check "and the old one stays" is "$work/old"
check "no leftovers after that" clean

# piped into a shell: nothing runs, also not a file named like the shell in the current folder
mkdir "$work/cwd"
printf ': >"%s"\n' "$work/planted" >"$work/cwd/sh"
(cd "$work/cwd" && sh <"$work/install.sh" >"$work/out" 2>&1)
check "a piped script is refused" said "download the script to a file first"
check "and a file named like the shell is not run" test ! -e "$work/planted"

# ---- pre-releases
prog "$work/rc1" 1.2.0-rc.1
prog "$work/rc2" 1.2.0-rc.2
build 1.2.0-rc.1 "$work/rc1"
start "$work/new"
run
check "a release is not replaced by its pre-release" is "$work/new"
start "$work/rc2"
run
check "nor a later pre-release by an earlier one" is "$work/rc2"
build 1.2.0 "$work/new"
start "$work/rc1"
run
check "a pre-release is updated to the release" is "$work/new"

# ---- update on a connected server
connected
start "$work/old"
SYSTEMD_OFFLINE=1 OPENSSL_CONF=/nonexistent LD_LIBRARY_PATH=/nonexistent run
check "an update ends well" test $? = 0
check "and restarts the daemon" grep -q "^restart stonewaved.service" "$sd/log"
check "nothing of the caller's environment reaches other programs" test -z "$(grep -E '^(SYSTEMD_OFFLINE|OPENSSL_CONF|LD_LIBRARY_PATH)=' "$sd/env")"
check "no leftovers after an update" clean

connected
disconnected
start "$work/old"
run
check "a disconnected server is updated" is "$work/new"
check "without starting its daemon" test ! "$(grep '^restart' "$sd/log")"

connected
echo failed >"$sd/state"
start "$work/old"
run
check "a daemon that had failed before is started with the new program" running

for kind in NEVER-STARTS CRASHES; do
    prog "$work/bad" 1.2.0 "$kind"
    build 1.2.0 "$work/bad"
    connected
    start "$work/old"
    run
    check "$kind: reported" said "The one that was there before is back and running"
    check "$kind: the old program is back" is "$work/old"
    check "$kind: and the daemon runs" running
    check "$kind: no leftovers" clean
done

build 1.2.0 "$work/new"
connected
: >"$sd/nothing_starts"
start "$work/old"
run
check "when neither starts it says that the daemon is not running" said "it is NOT running"
check "and the old program is back" is "$work/old"
rm "$sd/nothing_starts"

# ---- cut short
connected
start "$work/old"
echo HUP >"$work/after_mv"
run
check "a hangup after the swap does not stop the run" grep -q "^restart stonewaved.service" "$sd/log"
check "and nothing is left over" clean

prog "$work/bad" 1.2.0 NEVER-STARTS
build 1.2.0 "$work/bad"
connected
start "$work/old"
echo INT >"$work/after_mv"
run
check "an interrupt after the swap does not prevent the way back" is "$work/old"

build 1.2.0 "$work/new"
connected
start "$work/old"
echo KILL >"$work/after_mv"
run
check "a killed run keeps the old program aside" test -f "$target.old"
: >"$sd/log"
run
check "the next run finishes the update" grep -q "^restart stonewaved.service" "$sd/log"
check "and tidies up" clean

prog "$work/bad" 1.2.0 NEVER-STARTS
build 1.2.0 "$work/bad"
connected
start "$work/old"
echo KILL >"$work/after_mv"
run
run
check "the next run goes back when the new program does not stay running" is "$work/old"
check "and the daemon runs again" running

# ---- one run at a time
build 1.2.0 "$work/new"
disconnected
start "$work/old"
exec 8>/run/stonewave-install.lock
flock -n 8
run
check "a second run at the same time is refused" said "another run"
check "and changes nothing" is "$work/old"
exec 8>&-

# ---- remove
connected
start "$work/new"
run --remove
check "remove is refused while the daemon is in use" said "sudo stonewave revoke"
check "and the program stays" is "$work/new"
disconnected
: >/etc/systemd/system/stonewave-sshd.service
: >"$sd/sshd_in_use"
run --remove
check "remove is refused while the agent sshd is in use" said "stonewave-sshd.service is still in use"
rm "$sd/sshd_in_use"
rm -f "$target"
cp "$(readlink -f /bin/sh)" "$target"
"$target" -c '/usr/bin/sleep 20; :' &
runner=$!
run --remove
check "remove is refused while the program runs" said "still running"
rm -f "$target"
run --remove
check "and while a program that an update replaced still runs" said "still running"
kill "$runner"
wait "$runner" 2>/dev/null
start "$work/new"
run --remove --dry-run
check "remove takes no other option" is "$work/new"
: >"$target.old"
run --remove
check "remove takes the program away" test ! -e "$target"
check "and what an update left" clean
run --remove
check "a second remove is fine" said "nothing to remove"

# ---- the release as it will be published
if [ -n "$dist" ]; then
    rm -f /etc/systemd/system/*
    sh "$dist/install.sh" --from "$dist/stonewave-x86_64-linux" >"$work/out" 2>&1
    check "the generated install.sh installs the program of the release" is "$dist/stonewave-x86_64-linux"
    sh "$dist/install.sh" --from "$dist/stonewave-x86_64-linux" >"$work/out" 2>&1
    check "and a second run of it changes nothing" said "nothing to do"
fi

exit "$failed"
