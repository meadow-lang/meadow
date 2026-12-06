#!/bin/sh
# Installs Meadow on macOS, Linux and Android (in Termux), from a release.
#
#   curl -fsSL https://raw.githubusercontent.com/meadow-lang/meadow/master/scripts/meadowup-init.sh | sh
#
# All this does is download `meadowup` for this machine and run
# `meadowup install`. meadowup does the rest: it copies itself into
# ~/.meadow/bin, fetches the toolchain, and adds that directory to your PATH.
# It is the same program the Windows `.exe` is, and the one that later runs
# `meadowup update`. Like `rustup-init`, this installer is just the tool itself.
#
# Nothing is built. To build from source, use `scripts/install.sh` from a
# checkout.
#
# Options go to `meadowup install`: with `sh -s -- <options>` after a pipe,
#
#   curl -fsSL …/meadowup-init.sh | sh -s -- --version v0.2.0
#
# `--bundle` installs every language and tool at once instead -- what
# `meadowup install bundle` installs -- and `--bundle nightly` their nightly
# builds. Run with --help for the list.
#
# Where `GITHUB_TOKEN` is set, as a CI job can set it to `${{ github.token }}`,
# the requests to GitHub carry it -- here and in meadowup -- and are held to
# that token's rate limit rather than to the one every unnamed request from
# the runner's address shares, which a busy CI provider's runners exhaust.

set -eu

REPO="meadow-lang/meadow"
VERSION="latest"
PASS_THROUGH=""
# What `meadowup install` is told to install first: nothing for Meadow, or
# `bundle` and the channel after it.
WHAT=""

main() {
    parse_args "$@"
    # A bundle's channel and a release's tag both say which to install.
    case "$WHAT" in
        "bundle "*)
            [ "$VERSION" = "latest" ] \
                || err "--${WHAT} and --version $VERSION both say which release: give one of them"
            ;;
    esac

    target="$(detect_target)"
    asset="meadowup-$target"
    if [ "$VERSION" = "latest" ]; then
        url="https://github.com/$REPO/releases/latest/download/$asset"
    else
        url="https://github.com/$REPO/releases/download/$VERSION/$asset"
        PASS_THROUGH="--version $VERSION $PASS_THROUGH"
    fi

    tmp="$(mktemp -d)"
    # shellcheck disable=SC2064
    trap "rm -rf \"$tmp\"" EXIT

    say "downloading meadowup for $target"
    download "$url" "$tmp/meadowup" || err "could not download $url
       There may be no release build for $target, or no release $VERSION.
       To build from source instead, clone the repository and run
       scripts/install.sh from it."
    chmod 755 "$tmp/meadowup"

    # One that does not run at all -- cut short, built for another machine,
    # or in a temporary directory that may not run programs -- is said to be
    # that, before anything is asked of it.
    if ! "$tmp/meadowup" --version >/dev/null 2>&1; then
        err "the meadowup downloaded for $target does not run here.
       The download may be cut short or for another machine, or $tmp
       may be where programs are not allowed to run (mounted noexec):
       set TMPDIR to a directory where they are, and run this again."
    fi

    # A meadowup from before the bundle -- every release up to 0.4.0 -- would
    # read `install bundle` as a release tagged `bundle`. Its help says
    # whether it knows the bundle.
    case "$WHAT" in
        bundle*)
            if ! "$tmp/meadowup" help 2>/dev/null | grep -q 'install bundle'; then
                err "--bundle needs meadowup 0.5.0 or later, and the meadowup of this
       release is older. Take the nightly's: --version nightly --bundle"
            fi
            ;;
    esac

    # Not `exec`: the trap has to run afterwards to remove the download, which
    # meadowup has already copied into place by then.
    # shellcheck disable=SC2086
    "$tmp/meadowup" install $WHAT $PASS_THROUGH
}

parse_args() {
    while [ $# -gt 0 ]; do
        case "$1" in
            --version)
                [ $# -ge 2 ] || err "--version needs a tag, e.g. --version v0.2.0"
                VERSION="$2"
                shift 2
                ;;
            --bundle)
                WHAT="bundle"
                # A channel may follow: `--bundle nightly`.
                case "${2:-}" in
                    stable|nightly) WHAT="bundle $2"; shift ;;
                esac
                shift
                ;;
            --no-modify-path) PASS_THROUGH="$PASS_THROUGH --no-modify-path"; shift ;;
            --force) PASS_THROUGH="$PASS_THROUGH --force"; shift ;;
            --help|-h) usage; exit 0 ;;
            *) err "unknown option: $1 (try --help)" ;;
        esac
    done
}

usage() {
    cat <<'EOF'
Downloads meadowup and runs `meadowup install`, which installs Meadow.

    meadowup-init.sh [options]

    --version <TAG>    a particular release, not the newest
    --bundle [CHANNEL] every language and tool at once: meadow, meadowup,
                       meadow-fmt, idyll and idyll-fmt, each tool from its
                       language's release, and those not yet published
                       passed over. CHANNEL is stable (the default) or
                       nightly; or, in its place and not with it,
                       --version names Meadow's release.
                       Needs meadowup 0.5.0 or later: until a stable
                       release has it, --version nightly --bundle
    --no-modify-path   do not touch your shell profiles
    --force            install again even if it is already here

Afterwards, meadowup manages the installation:

    meadowup update          bring the toolchain up to date
    meadowup show            what is installed, and where
    meadowup install idyll   Idyll, a language built on Meadow
    meadowup install bundle  every language and tool at once
    meadowup tui             every tool, in a window
    meadowup uninstall

MEADOW_HOME overrides where everything goes. To build from source, run
scripts/install.sh from a checkout.
EOF
}

detect_target() {
    os="$(uname -s)"
    arch="$(uname -m)"

    # Android says it is Linux, and its kernel is; its C library is not
    # glibc, and the Linux build will not run on it. Termux's `uname -o` is
    # the one that says so.
    if [ "$os" = "Linux" ] && [ "$(uname -o 2>/dev/null)" = "Android" ]; then
        case "$arch" in
            aarch64|arm64) echo "aarch64-linux-android"; return ;;
            *) err "no release build for Android on $arch; build from source with scripts/install.sh" ;;
        esac
    fi

    case "$os" in
        Darwin) os_part="apple-darwin" ;;
        Linux) os_part="unknown-linux-gnu" ;;
        *) err "no release build for $os; build from source with scripts/install.sh" ;;
    esac

    # Rosetta reports x86_64 on Apple silicon; the native build is the one
    # to take.
    if [ "$os" = "Darwin" ] && [ "$arch" = "x86_64" ] \
        && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = "1" ]; then
        arch="arm64"
    fi

    case "$arch" in
        x86_64|amd64) arch_part="x86_64" ;;
        arm64|aarch64) arch_part="aarch64" ;;
        *) err "no release build for $arch; build from source with scripts/install.sh" ;;
    esac

    echo "${arch_part}-${os_part}"
}

download() {
    if command -v curl >/dev/null 2>&1; then
        # curl sends a header given with -H to the host asked, and not on to
        # the host a release's download redirects to. The token is handed to
        # curl on its standard input (`-H @-`), never on its command line,
        # which any user of the machine can read; `printf` is the shell's
        # own, so it is on no command line either. `-q`, which only works
        # first, keeps a ~/.curlrc from turning on `verbose`, which would
        # print the header.
        if [ -n "${GITHUB_TOKEN:-}" ]; then
            printf 'Authorization: Bearer %s\n' "$GITHUB_TOKEN" \
                | curl -q --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL \
                    -H @- "$1" -o "$2"
        else
            curl -q --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL "$1" -o "$2"
        fi
    elif command -v wget >/dev/null 2>&1; then
        wget --https-only -q "$1" -O "$2"
    else
        err "need curl or wget"
    fi
}

say() {
    echo "$1"
}

err() {
    echo "error: $1" >&2
    exit 1
}

main "$@"
