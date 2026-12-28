#!/usr/bin/env bash
# What has to pass before a change to xc is merged, one step at a time (DEV-2).
#
#   xc/scripts/ci.sh STEP...    run these steps
#   xc/scripts/ci.sh all        run every step, also after one fails; one whose tools are missing is named and left out
#
# .github/workflows/ci.yml runs the same steps, each as its own, and `just ci` runs `all`. The
# workflow also installs what they need. A step that is asked for by name fails without its tools.
set -euo pipefail

xc=$(cd -- "$(dirname -- "$0")/.." && pwd)
cd -- "$xc/.."

# The same crates as `just build`, `just test` and `just check` use.
read -r -a packages <<<"$(sed -n 's/^packages := "\(.*\)"/\1/p' xc/justfile)"
[ "${#packages[@]}" -gt 0 ] || { echo "ci.sh: xc/justfile names no packages" >&2; exit 1; }

steps=(fmt clippy small headless docs build test exports signatures age bzip3 keyring)

# xc prints plainer progress under CI, and its tests expect a plain environment. The ones about
# CI set the variables themselves.
tests() { env -u CI -u GITHUB_ACTIONS cargo test --locked "$@"; }

lint() { cargo clippy --locked "$@" --all-targets -- -D warnings; }

# Prints what a step needs and this computer lacks.
lacks() {
    local tool tools=()
    case $1 in
        docs) tools=(python3) ;;
        exports) tools=(b3sum mtree python3) ;;
        signatures) tools=(minisign) ;;
        age) tools=(age age-keygen rage rage-keygen) ;;
        bzip3) tools=(bzip3) ;;
        keyring) tools=(dbus-run-session gnome-keyring-daemon busctl) ;;
    esac
    for tool in ${tools[@]+"${tools[@]}"}; do
        command -v "$tool" >/dev/null || printf '%s ' "$tool"
    done
}

step_fmt() { cargo fmt "${packages[@]}" --check; }

step_clippy() { lint "${packages[@]}"; }

# The builds that the main ones do not cover, and the engine as xxbackup uses it, without libarchive.
step_small() {
    lint -p xc-core --no-default-features
    lint -p xc-core --no-default-features --features libarchive
    lint -p xc-cli --no-default-features
    tests -p xc-core --no-default-features
}

# The engine is for other programs too, so nothing of the command line belongs in it.
step_headless() {
    local tree
    tree=$(cargo tree --locked -p xc-core -e normal --prefix none)
    if grep -E '^(clap|indicatif|console|shlex) ' <<<"$tree"; then
        echo "ci.sh: xc-core depends on a command-line crate" >&2
        return 1
    fi
}

step_docs() {
    RUSTDOCFLAGS='-D warnings' cargo doc --locked -p xc-core --no-deps
    xc/scripts/api-examples.py
}

step_build() { cargo build --locked "${packages[@]}" --all-targets; }

# With nextest where it is installed: it is quicker and says which tests are slow (nextest.toml).
step_test() {
    if ! cargo nextest --version >/dev/null 2>&1; then
        tests --no-fail-fast "${packages[@]}"
        return
    fi
    local status=0 report=${CARGO_TARGET_DIR:-target}/nextest/default/junit.xml
    rm -f -- "$report"
    env -u CI -u GITHUB_ACTIONS cargo nextest run --locked --config-file xc/nextest.toml "${packages[@]}" || status=$?
    if [ -n "${GITHUB_STEP_SUMMARY:-}" ] && [ -f "$report" ]; then
        python3 -I xc/scripts/slow-tests.py "$report" | tee -a "$GITHUB_STEP_SUMMARY" || status=1
    fi
    # nextest has no doc tests.
    tests --doc -p xc-core || status=1
    return "$status"
}

# Stock tools read the manifests that xc exports.
step_exports() { XC_REQUIRE_MANIFEST_EXPORT_TOOLS=1 tests -p xc-cli --test manifest_export; }

# Hybrid signatures, with the stock Minisign and NIST's vectors.
step_signatures() { XC_REQUIRE_MINISIGN=1 tests -p xc-cli --test manifest_signatures; }

# Encryption, with Go age and rage.
step_age() {
    XC_REQUIRE_AGE=1 tests -p xc-cli --test age
    XC_REQUIRE_AGE=1 tests -p xc-core --test envelope
}

step_bzip3() {
    lint -p xc-cli --features experimental-bzip3
    tests -p xc-cli -p xc-core --features xc-cli/experimental-bzip3,xc-core/experimental-bzip3 -- \
        bzip3 codec:: own_programs
}

# A signing key is unlocked through Secret Service, in a session and keyring of the test's own.
step_keyring() (
    XC_KEYRING_FIXTURE=$(mktemp -d "${TMPDIR:-/tmp}/xc-keyring.XXXXXX")
    trap 'rm -rf -- "$XC_KEYRING_FIXTURE"' EXIT
    export XC_KEYRING_FIXTURE XC_TEST_KEYRING=1
    export XDG_RUNTIME_DIR="$XC_KEYRING_FIXTURE/runtime"
    export XDG_DATA_HOME="$XC_KEYRING_FIXTURE/data"
    export XDG_CONFIG_HOME="$XC_KEYRING_FIXTURE/config"
    install -d -m 700 "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$XC_KEYRING_FIXTURE/control"
    # shellcheck disable=SC2016 # The inner shell expands them.
    env -u GNOME_KEYRING_CONTROL dbus-run-session --config-file=xxplorer/scripts/e2e/session.conf -- bash -ec '
        printf xc-keyring-fixture |
            gnome-keyring-daemon --foreground --unlock --components=secrets --control-directory="$XC_KEYRING_FIXTURE/control" >"$XC_KEYRING_FIXTURE/daemon.log" 2>&1 &
        daemon=$!
        trap "kill -- $daemon 2>/dev/null || true" EXIT
        for _ in {1..50}; do
            if busctl --user list 2>/dev/null | grep -q org.freedesktop.secrets; then break; fi
            sleep .1
        done
        cargo test --locked -p xc-cli --test signing_keys secret_service_unlocks_the_key_in_the_next_process -- --exact
    '
)

known() {
    local step
    for step in "${steps[@]}"; do [ "$step" != "$1" ] || return 0; done
    return 1
}

if [ "$#" -eq 0 ]; then
    echo "Usage: xc/scripts/ci.sh all | STEP..." >&2
    echo "Steps: ${steps[*]}" >&2
    exit 2
fi
all=
wanted=("$@")
if [ "$*" = all ]; then
    all=yes
    wanted=("${steps[@]}")
fi
for step in "${wanted[@]}"; do
    known "$step" || { echo "ci.sh: no step is called $step. Steps: ${steps[*]}" >&2; exit 2; }
done

ready=()
left_out=()
for step in "${wanted[@]}"; do
    missing=$(lacks "$step")
    if [ -z "$missing" ]; then
        ready+=("$step")
    elif [ -n "$all" ]; then
        left_out+=("$step (needs: ${missing% })")
    else
        echo "ci.sh: $step needs: ${missing% }" >&2
        exit 1
    fi
done

# `all` goes on after a step that fails, so that one run shows everything that is wrong.
failed=()
for step in "${ready[@]}"; do
    printf '==> %s\n' "$step" >&2
    # Not in a condition, where bash would ignore `set -e` inside the step.
    set +e
    (set -e; "step_$step")
    status=$?
    set -e
    if [ "$status" -ne 0 ]; then
        failed+=("$step")
        [ -n "$all" ] || break
    fi
done
for step in ${left_out[@]+"${left_out[@]}"}; do
    printf 'Left out: %s\n' "$step" >&2
done
if [ "${#failed[@]}" -gt 0 ]; then
    echo "ci.sh: failed: ${failed[*]}" >&2
    exit 1
fi
