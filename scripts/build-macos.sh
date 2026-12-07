#!/bin/sh
# Builds the two macOS programs of a release, signs them with the company's Developer ID and has Apple notarize them.
#
#   scripts/build-macos.sh [OUT_DIR]          (default: out)
#
# Output:
#   OUT_DIR/stonewave-aarch64-macos, OUT_DIR/stonewave-x86_64-macos   signed (hardened runtime, timestamp) and notarized
#   OUT_DIR/stonewave-macos.sha256                                     SHA-256 of both, in the format of `shasum -a 256`
# Hand them to scripts/release-bundle.sh with --aarch64-macos and --x86_64-macos (see docs/release.md).
#
# Run it on a clean commit (the programs name it in --version; a tree with changes says -dirty and the installers refuse it).
# A bare command-line program cannot carry a stapled ticket: Gatekeeper looks the notarization up online the first time it runs it.
#
# Environment:
#   STONEWAVE_MAC_IDENTITY     the signing identity (default: "Developer ID Application: Stonewave Tech LLC (TV5R62BGRZ)")
#   STONEWAVE_NOTARY_PROFILE   a notarytool keychain profile, made once with `xcrun notarytool store-credentials`
#   or, instead of a profile, an App Store Connect API key (the file is only passed on, never read here):
#   STONEWAVE_NOTARY_KEY       path to the .p8 file
#   STONEWAVE_NOTARY_KEY_ID    its key id
#   STONEWAVE_NOTARY_ISSUER    its issuer id
#   STONEWAVE_SKIP_NOTARY=1    build and sign only (for trying the script; such programs are not for a release)
#   STONEWAVE_MAC_SIGN_ID      the code signing identifier (default: tech.stonewave.cli, the same for both targets;
#                              keep it stable: macOS ties keychain access and privacy approvals to it)
# No secret lives in this repository: the profile name, the key path and the ids come from the environment.
set -eu

cd "$(dirname "$0")/.."
out=${1:-out}
identity=${STONEWAVE_MAC_IDENTITY:-"Developer ID Application: Stonewave Tech LLC (TV5R62BGRZ)"}
sign_id=${STONEWAVE_MAC_SIGN_ID:-tech.stonewave.cli}
team=$(printf '%s\n' "$identity" | sed -n 's/.*(\([A-Z0-9]\{10\}\))$/\1/p')

[ "$(uname -s)" = Darwin ] || { echo "build-macos: runs on macOS only" >&2; exit 1; }
security find-identity -v -p codesigning | grep -qF "\"$identity\"" ||
    { echo "build-macos: signing identity not in the keychain: $identity" >&2; exit 1; }

if [ "${STONEWAVE_SKIP_NOTARY:-}" = 1 ]; then
    notary=
elif [ -n "${STONEWAVE_NOTARY_PROFILE:-}" ]; then
    notary=profile
elif [ -n "${STONEWAVE_NOTARY_KEY:-}" ] && [ -n "${STONEWAVE_NOTARY_KEY_ID:-}" ] && [ -n "${STONEWAVE_NOTARY_ISSUER:-}" ]; then
    [ -f "$STONEWAVE_NOTARY_KEY" ] || { echo "build-macos: no such key file: $STONEWAVE_NOTARY_KEY" >&2; exit 1; }
    notary=key
else
    echo "build-macos: set STONEWAVE_NOTARY_PROFILE, or STONEWAVE_NOTARY_KEY, _KEY_ID and _ISSUER (or STONEWAVE_SKIP_NOTARY=1)" >&2
    exit 1
fi

if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
    # the installers refuse a -dirty program: fail before Apple is asked, not after
    [ -z "$notary" ] || { echo "build-macos: the working tree has changes (the programs would say -dirty); commit first" >&2; exit 1; }
    echo "build-macos: warning: the working tree has changes, the programs will say -dirty (not for a release)" >&2
fi

mkdir -p "$out"
# no program or checksum of an earlier run may be left under the release names if this one stops halfway
rm -f "$out/stonewave-aarch64-macos" "$out/stonewave-x86_64-macos" "$out/stonewave-macos.sha256"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

for arch in aarch64 x86_64; do
    target=$arch-apple-darwin
    file=$out/stonewave-$arch-macos
    echo "== $target"
    cargo build --release --locked --target "$target"
    cp "target/$target/release/stonewave" "$file"
    codesign --force --options runtime --timestamp --identifier "$sign_id" --sign "$identity" "$file"
    codesign --verify --strict --verbose=2 "$file"
    got=$(codesign -dv --verbose=4 "$file" 2>&1 | sed -n 's/^TeamIdentifier=//p')
    [ "$got" = "$team" ] || { echo "build-macos: $file is signed by team '$got', expected '$team'" >&2; exit 1; }
    codesign -dv --verbose=4 "$file" 2>&1 | grep -q 'flags=.*runtime' ||
        { echo "build-macos: $file has no hardened runtime" >&2; exit 1; }

    if [ -n "$notary" ]; then
        zip=$work/stonewave-$arch-macos.zip
        ditto -c -k --keepParent "$file" "$zip"
        if [ "$notary" = profile ]; then
            xcrun notarytool submit "$zip" --keychain-profile "$STONEWAVE_NOTARY_PROFILE" --wait | tee "$work/notary.log"
        else
            xcrun notarytool submit "$zip" --key "$STONEWAVE_NOTARY_KEY" --key-id "$STONEWAVE_NOTARY_KEY_ID" \
                --issuer "$STONEWAVE_NOTARY_ISSUER" --wait | tee "$work/notary.log"
        fi
        grep -q 'status: Accepted' "$work/notary.log" ||
            { echo "build-macos: notarization of $file was not accepted (see the log above, then: xcrun notarytool log <id>)" >&2; exit 1; }
    fi
done

(cd "$out" && shasum -a 256 stonewave-aarch64-macos stonewave-x86_64-macos >stonewave-macos.sha256 && cat stonewave-macos.sha256)
"$out/stonewave-$(uname -m | sed 's/arm64/aarch64/')-macos" --version
[ -n "$notary" ] || echo "build-macos: NOT notarized (STONEWAVE_SKIP_NOTARY=1), not for a release" >&2
echo "build-macos: done, $out/stonewave-aarch64-macos and $out/stonewave-x86_64-macos"
