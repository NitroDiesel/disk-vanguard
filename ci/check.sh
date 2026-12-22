#!/usr/bin/env bash
# M0 CI gates for the dvg workspace. Run from the workspace root: bash ci/check.sh
#  1. build, test and clippy for the host
#  2. the core crates build for a target without std (proves they stay no_std)
#  3. `unsafe` appears only in the platform crates (dv-win, dv-linux, later dv-uefi)
#  4. the Linux backend type-checks and passes clippy from any host
#  5. the Linux package scripts handle the units every version wrote
set -euo pipefail
cd "$(dirname "$0")/.."

# Nothing here may read or change the history and settings of the machine it runs on.
DVG_DATA=$(mktemp -d)
export DVG_DATA
trap 'rm -rf "$DVG_DATA"' EXIT

echo "== host build / test / clippy"
cargo build --workspace --quiet
cargo test --workspace --quiet
cargo clippy --workspace --quiet -- -D warnings

echo "== no_std core (thumbv7em-none-eabihf has no std; install with: rustup target add thumbv7em-none-eabihf)"
if rustup target list --installed | grep -q thumbv7em-none-eabihf; then
  cargo build --quiet --target thumbv7em-none-eabihf -p dv-proto -p dv-safety -p dv-transport -p dv-core
else
  echo "   (skipped: target not installed)"
fi

echo "== unsafe confinement"
bad=$(grep -rlnE --include='*.rs' 'unsafe[[:space:]]*(\{|fn |impl |extern )' crates apps preos/dv-uefi/src | grep -vE '^(crates/(dv-win|dv-linux|dv-uefi)|preos/dv-uefi)/' || true)
if [ -n "$bad" ]; then
  echo "unsafe outside platform crates:"; echo "$bad"; exit 1
fi

echo "== linux type-check and clippy"
# dv-gui needs the Linux windowing libraries (wayland/x11 via pkg-config), so it is checked on a Linux host.
# Clippy too: Linux-only code never compiles on a Windows host, so its lints are only seen here.
cargo clippy --quiet --workspace --exclude dv-gui --all-targets --target x86_64-unknown-linux-gnu -- -D warnings

echo "== macOS / FreeBSD type-check (smartmontools-backed detection; skipped when the target is not installed)"
for t in x86_64-apple-darwin x86_64-unknown-freebsd; do
  if rustup target list --installed | grep -q "$t"; then
    cargo check --quiet --workspace --exclude dv-gui --target "$t"
  else
    echo "   (skipped $t: rustup target add $t)"
  fi
done

echo "== pre-OS (UEFI) edition"
# Needs: rustup target add x86_64-unknown-uefi. Read-only, no_std; reuses dv-proto, dv-core, dv-safety, dv-transport.
(cd preos/dv-uefi && cargo clippy --quiet --release -- -D warnings)

echo "== Linux package scripts"
bash ci/test-linux-packaging.sh

echo "OK"
