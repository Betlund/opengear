#!/usr/bin/env bash
#
# OpenGear installer: application binary, desktop integration, AppStream
# metadata and the udev rule that lets the active session talk to the mouse.
#
# The script writes system files, so it re-runs itself through sudo when it is
# not started as root. It never touches your personal OpenGear profiles in
# ~/.config/opengear.
#
# Usage:
#   ./scripts/install.sh --help
#   ./scripts/install.sh --dry-run
#   ./scripts/install.sh
#   sudo ./scripts/install.sh --prefix /opt/opengear
#
# Environment overrides (command-line flags take precedence):
#   PREFIX   installation prefix (default: /usr/local)
#   BINARY   prebuilt binary to install (default: target/release/opengear)
#   DESTDIR  staging root for distribution packaging (default: empty)
#
set -euo pipefail

readonly APP_ID="io.github.opengear.OpenGear"
readonly RULES_FILE="60-opengear.rules"

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
readonly SCRIPT_DIR
REPO_ROOT=$(dirname -- "${SCRIPT_DIR}")
readonly REPO_ROOT
SELF="${SCRIPT_DIR}/$(basename -- "${BASH_SOURCE[0]}")"
readonly SELF

PREFIX=${PREFIX:-/usr/local}
BINARY=${BINARY:-"${REPO_ROOT}/target/release/opengear"}
DESTDIR=${DESTDIR:-}
DRY_RUN=0

log() { printf '%s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

usage() {
    cat <<EOF
OpenGear installer

Usage: $(basename -- "${BASH_SOURCE[0]}") [options]

Options:
  --dry-run        print the actions without changing anything (no sudo)
  --prefix DIR     installation prefix (default: /usr/local)
  --binary PATH    prebuilt opengear binary (default: target/release/opengear)
  -h, --help       show this help

Installs:
  <prefix>/bin/opengear
  <prefix>/share/icons/hicolor/scalable/apps/${APP_ID}.svg
  <prefix>/share/applications/${APP_ID}.desktop
  <prefix>/share/metainfo/${APP_ID}.metainfo.xml
  /etc/udev/rules.d/${RULES_FILE}

Build the binary first:
  cargo build --release                                # updater disabled
  cargo build --release --features firmware-updater    # updater enabled

Uninstall with scripts/uninstall.sh. User profiles in ~/.config/opengear are
never touched by either script.
EOF
}

run() {
    if ((DRY_RUN)); then
        printf '  +'
        printf ' %q' "$@"
        printf '\n'
    else
        "$@"
    fi
}

# ---------------------------------------------------------------------------
# Argument parsing. It runs once before a possible privilege escalation (so
# --help/--dry-run work without root and bad arguments are rejected early) and
# again inside the privileged process.
# ---------------------------------------------------------------------------
parse_args() {
    while (($# > 0)); do
        case "$1" in
            -h | --help)
                usage
                exit 0
                ;;
            --dry-run)
                DRY_RUN=1
                shift
                ;;
            --prefix)
                (($# >= 2)) || die "--prefix requires a directory argument"
                PREFIX=$2
                shift 2
                ;;
            --binary)
                (($# >= 2)) || die "--binary requires a file argument"
                BINARY=$2
                shift 2
                ;;
            *)
                die "unknown argument: $1 (try --help)"
                ;;
        esac
    done
}

parse_args "$@"

if ((DRY_RUN == 0)) && ((EUID != 0)); then
    if ! command -v sudo >/dev/null 2>&1; then
        die "root privileges are required; re-run as root: sudo ${SELF}"
    fi
    log "OpenGear installs system files under ${PREFIX} and /etc/udev/rules.d,"
    log "so the installer will re-run itself through sudo."
    exec sudo PREFIX="${PREFIX}" BINARY="${BINARY}" DESTDIR="${DESTDIR}" -- "${SELF}" "$@"
fi

parse_args "$@"

readonly BIN_DIR="${DESTDIR}${PREFIX}/bin"
readonly BIN_TARGET="${BIN_DIR}/opengear"
readonly ICON_DIR="${DESTDIR}${PREFIX}/share/icons/hicolor/scalable/apps"
readonly ICON_TARGET="${ICON_DIR}/${APP_ID}.svg"
readonly DESKTOP_DIR="${DESTDIR}${PREFIX}/share/applications"
readonly DESKTOP_TARGET="${DESKTOP_DIR}/${APP_ID}.desktop"
readonly METAINFO_DIR="${DESTDIR}${PREFIX}/share/metainfo"
readonly METAINFO_TARGET="${METAINFO_DIR}/${APP_ID}.metainfo.xml"
readonly UDEV_DIR="${DESTDIR}/etc/udev/rules.d"
readonly UDEV_TARGET="${UDEV_DIR}/${RULES_FILE}"

readonly SRC_ICON="${REPO_ROOT}/assets/${APP_ID}.svg"
readonly SRC_DESKTOP="${REPO_ROOT}/data/${APP_ID}.desktop"
readonly SRC_METAINFO="${REPO_ROOT}/data/${APP_ID}.metainfo.xml"
readonly SRC_UDEV="${REPO_ROOT}/data/${RULES_FILE}"

# ---------------------------------------------------------------------------
# Preflight checks: fail before anything is modified.
# ---------------------------------------------------------------------------
for source in "${SRC_ICON}" "${SRC_DESKTOP}" "${SRC_METAINFO}" "${SRC_UDEV}"; do
    [ -f "${source}" ] || die "missing source file: ${source} (run from a full checkout)"
done

if [ ! -f "${BINARY}" ]; then
    die "binary not found: ${BINARY}
Build it first, from the repository root:
  cargo build --release
  cargo build --release --features firmware-updater   # optional: firmware updater"
fi
[ -x "${BINARY}" ] || die "binary is not executable: ${BINARY}"

if ((EUID == 0)); then
    if [ -n "${SUDO_USER:-}" ]; then
        log "Installing system files for user ${SUDO_USER}; they will be owned by root."
    elif ((DRY_RUN == 0)); then
        warn "Running as root directly; installed system files will be owned by root, as expected."
    fi
fi

# ---------------------------------------------------------------------------
# Install.
# ---------------------------------------------------------------------------
log ""
log "Installing OpenGear (${APP_ID})"
log "  prefix:  ${PREFIX}"
if [ -n "${DESTDIR}" ]; then
    log "  DESTDIR: ${DESTDIR}"
fi
if ((DRY_RUN)); then
    log "  mode:    dry run, nothing will be written"
fi

log ""
log "Directories:"
log "  ${BIN_DIR}"
log "  ${ICON_DIR}"
log "  ${DESKTOP_DIR}"
log "  ${METAINFO_DIR}"
log "  ${UDEV_DIR}"
run install -d -m 0755 "${BIN_DIR}" "${ICON_DIR}" "${DESKTOP_DIR}" "${METAINFO_DIR}" "${UDEV_DIR}"

log ""
log "Files:"
log "  ${BIN_TARGET}"
run install -m 0755 "${BINARY}" "${BIN_TARGET}"
log "  ${ICON_TARGET}"
run install -m 0644 "${SRC_ICON}" "${ICON_TARGET}"
log "  ${DESKTOP_TARGET}"
run install -m 0644 "${SRC_DESKTOP}" "${DESKTOP_TARGET}"
log "  ${METAINFO_TARGET}"
run install -m 0644 "${SRC_METAINFO}" "${METAINFO_TARGET}"
log "  ${UDEV_TARGET}"
run install -m 0644 "${SRC_UDEV}" "${UDEV_TARGET}"

# ---------------------------------------------------------------------------
# Refresh system caches. Missing optional tools are only warnings.
# ---------------------------------------------------------------------------
log ""
if command -v udevadm >/dev/null 2>&1; then
    log "Reloading udev rules:"
    run udevadm control --reload-rules \
        || warn "udevadm control failed; reload udev manually or reboot"
    run udevadm trigger \
        || warn "udevadm trigger failed; reconnect the mouse or reboot"
else
    warn "udevadm not found; reload udev rules manually or reboot"
fi

if [ -z "${DESTDIR}" ]; then
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        run gtk-update-icon-cache -f -t "${PREFIX}/share/icons/hicolor" \
            || warn "gtk-update-icon-cache failed; the icon may appear after the next login"
    else
        warn "gtk-update-icon-cache not found; skipping icon cache update"
    fi
    if command -v update-desktop-database >/dev/null 2>&1; then
        run update-desktop-database "${DESKTOP_DIR}" \
            || warn "update-desktop-database failed; the menu entry may appear after the next login"
    else
        warn "update-desktop-database not found; skipping desktop database update"
    fi
fi

# ---------------------------------------------------------------------------
# Summary.
# ---------------------------------------------------------------------------
log ""
if ((DRY_RUN)); then
    log "Dry run complete: no files were written."
else
    log "Done: OpenGear is installed."
fi
log ""
log "Next steps:"
log "  1. Log out and back in (or unplug and replug the mouse) so the udev ACL"
log "     is applied to your session."
log "  2. Start OpenGear from your application grid, or run: opengear"
log "  3. A default build has no firmware updater; rebuild with"
log "     'cargo build --release --features firmware-updater' if you need it."
log ""
log "Uninstall:"
log "  sudo ${SCRIPT_DIR}/uninstall.sh"
