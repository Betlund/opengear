#!/usr/bin/env bash
#
# OpenGear pre-flight checks.
#
# Runs the same offline verification suite used during development and the
# hardware-free UI self-tests. It never opens /dev/hidraw*, never writes to the
# mouse and never runs the firmware updater — this is the safe gate to run
# before manual hardware testing.
#
# Usage:
#   ./scripts/preflight.sh            # everything (GUI self-tests via xvfb-run)
#   ./scripts/preflight.sh --quick    # skip the release build
#
set -euo pipefail

cd "$(dirname "$0")/.."

QUICK=0
if [[ "${1:-}" == "--quick" ]]; then
  QUICK=1
fi

step() {
  printf '\n== %s ==\n' "$1"
}

step "formatting"
cargo fmt --check

step "clippy"
cargo clippy --all-targets --features firmware-updater

step "unit + decoder tests (updater feature)"
cargo test --features firmware-updater

step "documentation"
cargo doc --no-deps --features firmware-updater

step "packaging files"
desktop-file-validate data/io.github.opengear.OpenGear.desktop
appstreamcli validate --no-net data/io.github.opengear.OpenGear.metainfo.xml
udevadm verify data/60-opengear.rules
bash -n scripts/install.sh scripts/uninstall.sh

step "screenshots exist"
for image in overview-light overview-dark performance-light buttons-light \
             profiles-light settings-light firmware-light firmware-dialog; do
  test -s "docs/screenshots/${image}.png" || {
    echo "missing docs/screenshots/${image}.png"
    exit 1
  }
done

step "release build"
if [[ "$QUICK" -eq 0 ]]; then
  cargo build --release --features firmware-updater
fi

step "hardware-free UI self-tests"
if command -v xvfb-run >/dev/null 2>&1; then
  tmp_config="$(mktemp -d)"
  trap 'rm -rf "${tmp_config}"' EXIT
  run_selftest() {
    local marker="$1"
    shift
    local output
    output="$(mktemp)"
    if ! XDG_CONFIG_HOME="${tmp_config}" \
      GSETTINGS_BACKEND=memory \
      GSK_RENDERER=cairo \
      xvfb-run -a -s "-screen 0 1400x1000x24" \
      cargo run --quiet --release --features firmware-updater -- "$@" 2>&1 | tee "${output}"; then
      echo "self-test command failed"
      exit 1
    fi
    if ! grep -qF "${marker}" "${output}"; then
      echo "self-test did not print the expected marker: ${marker}"
      echo "(is another OpenGear instance running? development modes are NON_UNIQUE now)"
      exit 1
    fi
    rm -f "${output}"
  }
  run_selftest "SELFTEST PASS (15 checks)" --simulate --self-test
  rm -rf "${tmp_config:?}/opengear"
  run_selftest "SELFTEST PASS (firmware)" --simulate --firmware-self-test
  rm -rf "${tmp_config:?}/opengear"
  run_selftest "SELFTEST PASS (firmware failure)" --simulate --firmware-failure-test
  rm -rf "${tmp_config:?}/opengear"
  run_selftest "STRESS PASS (7 checks)" --simulate --stress-test
  rm -rf "${tmp_config:?}/opengear"
  run_selftest "UI_TEST PASS" --simulate --ui-test

  step "degraded persistence (corrupt + read-only config)"
  degraded_dir="$(mktemp -d)"
  mkdir -p "${degraded_dir}/opengear"
  printf '{ this is not valid json' > "${degraded_dir}/opengear/profiles.json"
  XDG_CONFIG_HOME="${degraded_dir}" GSETTINGS_BACKEND=memory GSK_RENDERER=cairo \
    xvfb-run -a -s "-screen 0 800x600x24" \
    ./target/release/opengear --simulate --exit-after 2500
  if ! compgen -G "${degraded_dir}/opengear/profiles.json.corrupt-*" >/dev/null; then
    echo "corrupt profiles.json was not backed up"
    exit 1
  fi
  echo "corrupt JSON was backed up and the app kept running"

  readonly_dir="$(mktemp -d)"
  chmod 500 "${readonly_dir}"
  XDG_CONFIG_HOME="${readonly_dir}" GSETTINGS_BACKEND=memory GSK_RENDERER=cairo \
    xvfb-run -a -s "-screen 0 800x600x24" \
    ./target/release/opengear --simulate --exit-after 2000
  chmod 700 "${readonly_dir}"
  rm -rf "${readonly_dir}" "${degraded_dir}"
  echo "app starts and exits cleanly with an unwritable config directory"
else
  echo "xvfb-run not found; skipping GUI self-tests"
  echo "run them manually with a display:"
  echo "  cargo run --release --features firmware-updater -- --simulate --self-test"
  echo "  cargo run --release --features firmware-updater -- --simulate --firmware-self-test"
  echo "  cargo run --release --features firmware-updater -- --simulate --firmware-failure-test"
  echo "  cargo run --release --features firmware-updater -- --simulate --stress-test"
  echo "  cargo run --release --features firmware-updater -- --simulate --ui-test"
fi

cat <<'EOF'

All pre-flight checks passed.

Remaining manual steps (real hardware, never automated):
  1. install the udev rule, then re-plug the mouse
  2. ./target/release/opengear --diagnose      # read-only device check
  3. ./target/release/opengear                 # GUI configuration test
  4. firmware flashing requires an explicit maintainer approval — see
     docs/review-firmware.md
EOF
