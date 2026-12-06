#!/usr/bin/env bash
#
# Every check, in one place. CI runs *this script*, not its own copy of the
# steps — so a green run here means a green run there, and adding a check means
# editing one file.
#
#   scripts/check.sh                 tests, and the checks that pass today
#   scripts/check.sh --strict        ...plus rustfmt and clippy (not clean yet)
#   scripts/check.sh --version v0.2.0    ...plus: the tag matches the manifests
#   scripts/check.sh --part meadowboot   only the tests that build MeadowBoot
#   scripts/check.sh --part rest         everything else
#   scripts/check.sh --part meadowboot-1 the MeadowBoot part, cut in two by
#   scripts/check.sh --part meadowboot-2   test name (MEADOWBOOT_HALF_1 below)
#
# The two parts are the whole script between them, for CI to run on two
# machines at once, and the two halves of the MeadowBoot part are that part
# between them, for a machine on which it alone is too long: see `ci.yml`.
#
# `scripts/check-parallel.sh` runs the same checks side by side, and the
# release workflow's smoke test with them: what to run before a push.
#
# Runs from anywhere; paths are resolved against the repository root.

set -euo pipefail

cd "$(dirname "$0")/.."

usage() {
  echo "usage: scripts/check.sh [--strict] [--version vX.Y.Z] [--part all|meadowboot|meadowboot-1|meadowboot-2|rest]" >&2
  exit 2
}

STRICT=0
VERSION=""
PART=all
while [ $# -gt 0 ]; do
  case "$1" in
    --strict) STRICT=1 ;;
    --version | --part)
      # A value, not nothing and not the next option: `--version --strict`
      # would otherwise check a tag called `--strict`.
      case "${2:-}" in
        "" | --*) echo "$1 takes a value" >&2; usage ;;
      esac
      if [ "$1" = "--version" ]; then VERSION="$2"; else PART="$2"; fi
      shift ;;
    *) echo "unknown option: $1" >&2; usage ;;
  esac
  shift
done
case "$PART" in
  all | meadowboot | meadowboot-1 | meadowboot-2 | rest) ;;
  *) echo "--part is all, meadowboot, meadowboot-1, meadowboot-2 or rest, not '$PART'" >&2; usage ;;
esac
# `--strict` is rustfmt and clippy over every workspace, which is the rest
# part's to run, not the MeadowBoot tests'.
case "$PART" in
  meadowboot*)
    if [ "$STRICT" = 1 ]; then
      echo "--strict goes with --part all or rest, not $PART" >&2
      usage
    fi ;;
esac

# The tree is five independent Cargo workspaces, so there is no one
# `cargo test --workspace` that covers it. Missing one is the whole reason this
# script exists.
WORKSPACES="compiler eval glade buildtools installer"

step() { printf '\n\033[1m== %s\033[0m\n' "$1"; }

# --- version -----------------------------------------------------------------
#
# Release assets carry no version, so nothing downstream would notice a tag that
# disagrees with the manifests. Check it while we still can.

if [ -n "$VERSION" ]; then
  step "version"
  bash scripts/version-check.sh "$VERSION"
fi

# --- tests -------------------------------------------------------------------
#
# The test binaries that build MeadowBoot -- `tests/bootstrap.rs`, and the
# differentials that run it -- are most of a run: on a Windows runner, a build
# of MeadowBoot and then the better part of an hour of comparing it with this
# compiler. They are the ones whose source names `meadowboot_exe`, the function
# that builds it, which is what picks them out here, so that a new one goes
# with the others without anybody listing it.
#
# `--part meadowboot` is those and nothing else; `--part rest` is the script
# without them, so that CI can run both at once on two machines.
#
# `--part meadowboot-1` and `--part meadowboot-2` are the MeadowBoot part again,
# cut in two by test name for two machines more: on a Linux runner it alone
# was 50 to 95 minutes of the one-leg runs of December 2026, too near the
# timeout in `ci.yml` for a leg of its own. The first half is the tests of
# those binaries whose full names (`module::test`) contain one of these words,
# the second every other test. libtest takes several filters as "any of them"
# and `--skip` as "none of them", so the two halves are the whole part between
# them, and no test is in both, whatever the words are; the words only decide
# how long each half takes. Each half builds MeadowBoot for itself.
#
# To even them out again, move a word, or add one: the MeadowBoot tests print
# their names as they finish, so a CI log says what each took. libtest starts
# tests in name order, so a long test late in the order (the
# `types_json::every_source_...` one, 20 minutes) sets a half's length as much
# as the sum does. With all five `every_source_` differentials in the first
# half it took 44 minutes and the second 31 (PR #145's first run); two of
# them, 17 minutes each, are here and three in the second.
MEADOWBOOT_HALF_1="every_source_infers every_source_renames syntax_json:: types_json::"

# Every target of `buildtools` as cargo sees it -- `cargo metadata`, so a
# `tests/foo/main.rs` or a `[[test]]` with a path of its own is there too --
# one a line: its kind, its name and its source.
#
# The JSON is read by its shape. A cargo that wrote it otherwise would read as
# no targets at all, which the check of every file in `tests/` below stops.
parse_targets() {
  grep -o '{"kind":\["[a-z-]*"[^]]*\],"crate_types":\[[^]]*\],"name":"[^"]*","src_path":"[^"]*"' |
    sed -e 's/^{"kind":\["\([a-z-]*\)".*"name":"\([^"]*\)","src_path":"\([^"]*\)"$/\1 \2 \3/' \
      -e 's/\\\\/\//g' || true
}

# Whether FILE has a line matching the extended regex PATTERN. An error --
# a file that cannot be read -- is not "no", and stops the script.
mentions() {
  local rc=0
  grep -qE -- "$2" "$1" || rc=$?
  if [ "$rc" -gt 1 ]; then
    echo "could not read $1" >&2
    exit 1
  fi
  return "$rc"
}

# What starts or names a build of MeadowBoot: the function, the variables
# that stand in for one, and its directory as a path.
MEADOWBOOT_MARKS='meadowboot_exe|MEADOWBOOT_EXE|MEADOWBOOT_MEADOW|bootstrap"'
# What a file says when it names `bootstrap/` but builds no MeadowBoot.
NOT_A_BUILD='check\.sh: no MeadowBoot build'

if [ "$PART" != "all" ]; then
  # Not in a `$(...)` of its own: `set -e` does not reach into one, and a
  # failure here would read as no targets.
  if ! METADATA=$(cd buildtools && cargo metadata --no-deps --format-version 1); then
    echo "cargo metadata failed in buildtools" >&2
    exit 1
  fi
  TARGETS=$(printf '%s' "$METADATA" | parse_targets)
  if ! printf '%s\n' "$TARGETS" | grep -q '^test '; then
    echo "no test targets read from cargo metadata in buildtools: has its JSON changed shape?" >&2
    exit 1
  fi
  MEADOWBOOT_TESTS=()
  MEADOWBOOT_SRCS=()
  REST_TARGETS=(--lib --bins)
  EXAMPLES=0
  target_srcs=" "
  test_sources=""
  while read -r kind name src; do
    [ -n "$kind" ] || continue
    target_srcs="$target_srcs$src "
    case "$kind" in
      test)
        test_sources="$test_sources$src
"
        if mentions "$src" 'meadowboot_exe'; then
          MEADOWBOOT_TESTS+=(--test "$name")
          MEADOWBOOT_SRCS+=("$src")
        else
          REST_TARGETS+=(--test "$name")
        fi ;;
      example) EXAMPLES=1 ;;
    esac
  done <<EOF
$TARGETS
EOF
  # Every file in a `tests/` is a test target cargo knows of, or cargo's
  # answer was not read right -- and then a test would be in neither part.
  unseen=""
  for f in buildtools/*/tests/*.rs; do
    case "$target_srcs" in *"/$f "*) ;; *) unseen="$unseen $f" ;; esac
  done
  if [ -n "$unseen" ]; then
    echo "not test targets by cargo metadata, as read here:$unseen: what changed?" >&2
    exit 1
  fi
  # A test that builds MeadowBoot some other way -- by a helper in a module of
  # `tests/`, say -- would be in the rest part, and build MeadowBoot there
  # from nothing: an hour on a Windows runner. So MeadowBoot's build is kept
  # in the test file, under its name, and anything else that names it is
  # refused here: every test target's source, wherever it is, and every file
  # under a `tests/`. A file that names `bootstrap/` for another reason says
  # so with a comment matching NOT_A_BUILD.
  helpers=$(find buildtools -path '*/target' -prune -o -path '*/tests/*' -name '*.rs' -print)
  stray=""
  while read -r f; do
    [ -n "$f" ] || continue
    # A test target's source by cargo's path; the same file as `find` names
    # it is the same file again, already looked at.
    case "$target_srcs" in
      *" $f "*) is_test=1 ;;
      *"/$f "*) continue ;;
      *) is_test=0 ;;
    esac
    if [ "$is_test" = 1 ] && mentions "$f" 'meadowboot_exe'; then continue; fi
    if mentions "$f" "$NOT_A_BUILD"; then continue; fi
    if mentions "$f" "$MEADOWBOOT_MARKS"; then stray="$stray $f"; fi
  done <<EOF
$test_sources$helpers
EOF
  if [ -n "$stray" ]; then
    echo "these build MeadowBoot outside a test's own meadowboot_exe:$stray" >&2
    echo "give the test that builds it a meadowboot_exe, so the MeadowBoot part runs it" >&2
    exit 1
  fi
fi

case "$PART" in meadowboot*)
  # None found would be a bare `cargo test`: everything, and a pass that
  # says nothing about MeadowBoot.
  if [ "${#MEADOWBOOT_TESTS[@]}" = 0 ]; then
    echo "no test in buildtools names meadowboot_exe: what changed?" >&2
    exit 1
  fi
  targets=("${MEADOWBOOT_TESTS[@]}")
  # The arguments for libtest. Names as each test finishes, not dots, so that
  # a log says what each took: what MEADOWBOOT_HALF_1 is chosen by.
  filters=(--format pretty)
  half=""
  if [ "$PART" != "meadowboot" ]; then
    half=", half ${PART#meadowboot-} of 2"
    for word in $MEADOWBOOT_HALF_1; do
      # A word no test has any more would leave the halves correct but
      # lopsided, with nobody told: a word is a test's name, a part of one, or
      # a module of tests.
      case "$word" in
        *::*) pattern="mod ${word%%::*}([^A-Za-z0-9_]|$)" ;;
        *) pattern="fn [A-Za-z0-9_]*$word" ;;
      esac
      named=0
      for src in "${MEADOWBOOT_SRCS[@]}"; do
        if mentions "$src" "$pattern"; then named=1; break; fi
      done
      if [ "$named" = 0 ]; then
        echo "MEADOWBOOT_HALF_1 has '$word', which no MeadowBoot test is named by: what changed?" >&2
        exit 1
      fi
      if [ "$PART" = "meadowboot-1" ]; then filters+=("$word"); else filters+=(--skip "$word"); fi
    done
  fi
  # What the steps before these leave behind in a whole run, and they link:
  # Silo's library, which `compiler`'s native tests build (release, in
  # `silo/target`), and Glade's, which `glade`'s own tests build (debug, in
  # `glade/target`). A debug `meadow` takes a runtime library from there, and
  # without Silo's MeadowBoot does not build at all.
  step "the runtime libraries MeadowBoot links"
  cargo build --quiet --release --manifest-path silo/Cargo.toml
  cargo build --quiet --manifest-path glade/Cargo.toml
  step "test: buildtools (what builds MeadowBoot$half: ${targets[*]} -- ${filters[*]})"
  (cd buildtools && cargo test --quiet --workspace "${targets[@]}" -- "${filters[@]}")
  printf '\n\033[1;32mall checks passed\033[0m (the MeadowBoot part%s)\n' "$half"
  exit 0 ;;
esac

for ws in $WORKSPACES; do
  if [ "$ws" = "buildtools" ] && [ "$PART" = "rest" ]; then
    # What a bare `cargo test` runs -- the libraries, the binaries, every
    # integration test and the doctests -- but the tests above. A bare
    # `cargo test` also compiles the examples, as programs and without running
    # them; `--examples` would build each into a test harness and run that
    # instead, so they are built here as `cargo build` builds them.
    step "test: buildtools (but what builds MeadowBoot)"
    (cd buildtools && cargo test --quiet --workspace "${REST_TARGETS[@]}" && cargo test --quiet --workspace --doc)
    if [ "$EXAMPLES" = 1 ]; then
      (cd buildtools && cargo build --quiet --workspace --examples)
    fi
    continue
  fi
  step "test: $ws"
  (cd "$ws" && cargo test --quiet)
done

# --- the language itself -----------------------------------------------------
#
# `cargo test` in `buildtools` already runs the standard library's own tests
# through the library API. Running them again through the CLI is what proves the
# `meadow test` command works, which nothing else covers.
#
# Both engines, because there are two: the bytecode VM (the default) and the CEK
# machine behind `--cek`. The CEK is the specification, so a disagreement is a VM
# bug — and the cheapest place to notice one is here.

step "meadow test --std (bytecode VM)"
cargo run --quiet --manifest-path buildtools/Cargo.toml -p meadow -- test --std

step "meadow test --std (CEK machine)"
cargo run --quiet --manifest-path buildtools/Cargo.toml -p meadow -- test --std --cek

# The collector again, under pressure: a nursery of 64 slots, so nearly
# everything is promoted, and a marking cycle every few hundred slots, each one
# checked against a whole trace (`MEADOW_GC_VERIFY`). Once with marking on its
# own threads, once on the program's. A missed barrier or a race with the marker
# shows up here as a panic naming the object it lost, long before it would show
# up as a wrong answer.
for mark_threads in 2 0; do
  step "collector stress (marking threads: $mark_threads)"
  export MEADOW_GC_NURSERY=64 MEADOW_GC_TRIGGER=256 MEADOW_GC_VERIFY=1 MEADOW_GC_MARK_THREADS=$mark_threads
  (cd glade && cargo test --quiet)
  cargo run --quiet --manifest-path buildtools/Cargo.toml -p meadow -- test --std
  cargo run --quiet --manifest-path buildtools/Cargo.toml -p meadow -- test examples/Concurrency
  cargo run --quiet --manifest-path buildtools/Cargo.toml -p meadow -- test examples/Stm
  unset MEADOW_GC_NURSERY MEADOW_GC_TRIGGER MEADOW_GC_VERIFY MEADOW_GC_MARK_THREADS
done

# Every example package, on the VM: they are what someone new runs first, so
# they have to keep compiling and their own tests have to keep passing.
for example in examples/*/; do
  step "meadow test ${example%/}"
  cargo run --quiet --manifest-path buildtools/Cargo.toml -p meadow -- test "$example"
done

step "meadow fmt --check"
cargo run --quiet --manifest-path buildtools/Cargo.toml -p meadow -- fmt --check lib/Std examples

# Every Meadow source in the repository, as the editor sees it: opened in the
# language server, which must mark nothing. A build passing says the compiler
# takes a package; this says the editor does too. The two analyse a file
# differently -- a module at a time, macros and all, with what the editor
# fetched -- so a package can build cleanly and still be marked throughout in
# an editor. Left out: the inputs of MeadowBoot's lexer and parser tests,
# which are fragments, some wrong on purpose, and the package its `@cfg`
# rename test reads, which is wrong on purpose everywhere but Windows. The
# release workflow runs the same with each binary it builds.
step "meadow lsp --check (every Meadow source an editor opens)"
# A loop, not `mapfile`: macOS ships bash 3.2, which has none.
sources=()
while IFS= read -r f; do sources+=("$f"); done < <(git ls-files '*.mw' | grep -v -e '^bootstrap/tests/lex/' -e '^bootstrap/tests/parse/' -e '^bootstrap/tests/rename/Cfg/')
cargo run --quiet --manifest-path buildtools/Cargo.toml -p meadow -- lsp --check "${sources[@]}"

# --- the editor extension ----------------------------------------------------
#
# The `.vsix` is only built by `release.yml`, so until this was here a broken
# extension build was discovered when cutting a release — which is how it went
# unnoticed that `npx @vscode/vsce` follows the latest version and that vsce 3
# requires a newer Node than this repository targets.
#
# Skipped rather than failed without npm: the extension is not needed to work on
# the compiler, and CI installs Node so the check still gates a release.

step "vscode extension"
if command -v npm >/dev/null 2>&1; then
  (cd editors/vscode && npm install --silent && npm test --silent >/dev/null && bash build.sh >/dev/null)
  echo "  packaged $(ls -1 editors/vscode/*.vsix | head -1)"
  bash editors/vscode-theme/build.sh >/dev/null
  echo "  packaged $(ls -1 editors/vscode-theme/*.vsix | head -1)"
else
  echo "  skipped: npm not found"
fi

# --- strict ------------------------------------------------------------------
#
# Not yet gating: rustfmt disagrees with the tree in ~220 places (mostly
# edition-2024 import ordering) and clippy has ~42 warnings. Both are worth
# fixing, and once they are, move these above and drop the flag.

if [ "$STRICT" = "1" ]; then
  for ws in $WORKSPACES; do
    step "fmt: $ws"
    (cd "$ws" && cargo fmt --check)
    step "clippy: $ws"
    (cd "$ws" && cargo clippy --all-targets -- -D warnings)
  done
fi

printf '\n\033[1;32mall checks passed\033[0m\n'
