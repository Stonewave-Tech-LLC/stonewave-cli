#!/bin/sh
# Runs the server installer for real, as "root" in a throwaway user and mount namespace: /usr/local/bin and
# /etc/systemd/system are empty memory file systems there, curl and systemctl are stand-ins. Nothing outside is changed and
# no root is needed.
#
#   scripts/test-server-install.sh <a Linux stonewave binary for this CPU>
set -u

if [ "${1:-}" != --inside ]; then
    bin=${1:?usage: scripts/test-server-install.sh <linux binary>}
    here=$(cd "$(dirname "$0")/.." && pwd)
    exec unshare --user --map-root-user --mount sh "$here/scripts/test-server-install.sh" --inside "$here" "$(realpath "$bin")"
fi
here=$2
bin=$3

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mount -t tmpfs none /usr/local/bin || exit 2
mount -t tmpfs none /etc/systemd/system || exit 2
target=/usr/local/bin/stonewave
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
is() { [ "$(sum "$target")" = "$(sum "$1")" ]; }
clean() { [ ! -e "$target.new" ] && [ ! -e "$target.old" ]; }
said() { grep -q -- "$1" "$work/out"; }

# the version of the program under test, and an install.sh made for it
version=$("$bin" --version | sed -n '1s/^stonewave \([0-9.]*\).*/\1/p')
build() { # build <out> <file whose checksum goes in>
    s=$(sum "$2")
    sed -e "s/@VERSION@/$version/g" -e "s#@BASE@#https://example.com/install/$version#" \
        -e "s/@SHA256_X86_64@/$s/" -e "s/@SHA256_AARCH64@/$s/" "$here/install/install.sh.in" >"$1"
}
build "$work/install.sh" "$bin"
run() { sh "$work/install.sh" "$@" >"$work/out" 2>&1; }
# a program that only says a version: an older or newer install
fake() { # fake <file> <version>
    printf '#!/bin/sh\necho "stonewave %s (test)"\n' "$2" >"$1"
    chmod 0755 "$1"
}

# stand-ins, put over the real programs inside this namespace only
cat >"$work/curl" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >>"$work/curl.args"
out=
while [ \$# -gt 0 ]; do [ "\$1" = -o ] && out=\$2; shift; done
cp "$bin" "\$out"
EOF
cat >"$work/systemctl" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >>"$work/systemctl.args"
case "\$1" in
is-active | is-enabled) [ -e "$work/in_use" ] ;;
try-restart) [ ! -e "$work/restart_fails" ] ;;
*) exit 0 ;;
esac
EOF
chmod 0755 "$work/curl" "$work/systemctl"
for p in curl systemctl; do
    mount --bind "$work/$p" "$(realpath "$(command -v $p)")" || exit 2
done

run --dry-run
check "dry run ends well and installs nothing" test ! -e "$target"

run
check "a fresh install puts the program in place" is "$bin"
check "it runs doctor afterwards" said "stonewave"
check "curl is asked for HTTPS only, without a curlrc" grep -q -- "^-q -fsSL --proto =https --tlsv1.2 " "$work/curl.args"
check "no leftovers" clean

before=$(stat -c '%y %i' "$target")
run
check "a second run says there is nothing to do" said "nothing to do"
check "a second run changes nothing" test "$before" = "$(stat -c '%y %i' "$target")"

fake "$target" 0.0.1
cp "$target" "$work/old"
printf 'not the program\n' >"$work/wrong"
run --from "$work/wrong"
check "a wrong checksum is refused" said "checksum does not match"
check "and leaves the old program" is "$work/old"

head -n "$(($(wc -l <"$work/install.sh") - 2))" "$work/install.sh" >"$work/cut.sh"
sh "$work/cut.sh" >"$work/out" 2>&1
check "a cut off script does nothing" is "$work/old"

mkdir "$work/evil"
printf '#!/bin/sh\necho "%s  x"\n' "$(sum "$bin")" >"$work/evil/sha256sum"
chmod 0755 "$work/evil/sha256sum"
PATH="$work/evil:$PATH" TMPDIR=/nonexistent run --from "$work/wrong"
check "programs from the caller's PATH are not used" said "checksum does not match"

run
check "an older version is updated" is "$bin"

fake "$target" 999.0.0
cp "$target" "$work/newer"
run
check "a newer version is not replaced" said "newer than"
check "and stays" is "$work/newer"

# an interrupted run: the step that writes the new file ends the script
fake "$target" 0.0.1
printf '#!/bin/sh\nkill -TERM "$PPID"\nsleep 1\n' >"$work/killer"
chmod 0755 "$work/killer"
real_install=$(realpath "$(command -v install)")
mount --bind "$work/killer" "$real_install"
run
umount "$real_install"
check "an interrupted run keeps the old program" is "$work/old"
check "an interrupted run leaves no half file" clean

printf 'garbage\n' >"$work/broken"
build "$work/broken.sh" "$work/broken"
sh "$work/broken.sh" --from "$work/broken" >"$work/out" 2>&1
check "a program that does not start is not put in place" said "does not start"
check "and the old one stays" is "$work/old"
check "no leftovers after that" clean

: >/etc/systemd/system/stonewaved.service
: >"$work/systemctl.args"
run
check "an update restarts a running daemon" grep -q "^try-restart stonewaved.service" "$work/systemctl.args"

fake "$target" 0.0.1
: >"$work/restart_fails"
run
check "a daemon that does not restart is reported" said "did not restart"
check "and the old program is back" is "$work/old"
check "no leftovers after that either" clean
rm "$work/restart_fails"

run
: >"$work/in_use"
run --remove
check "remove is refused while the server is connected" said "sudo stonewave revoke"
check "and the program stays" is "$bin"
rm "$work/in_use"
run --remove
check "remove takes the program away" test ! -e "$target"
run --remove
check "a second remove is fine" said "nothing to remove"

[ "$failed" = 0 ] && echo "all passed"
exit "$failed"
