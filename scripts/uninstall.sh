#!/usr/bin/env bash
#
# OpenGear uninstaller: removes the files installed by scripts/install.sh.
#
# It removes only the files that the installer owns. Personal profiles and
# settings in ~/.config/opengear are intentionally left in place.
#
# Usage:
#   ./scripts/uninstall.sh --help
#   ./scripts/uninstall.sh --dry-run
#   ./scripts/uninstall.sh
#   sudo ./scripts/uninstall.sh --prefix /opt/opengear
#
# Environment overrides (command-line flags take precedence):
#   PREFIX   installation prefix the app was installed to (default: /usr/local)
#   DESTDIR  staging root for distribution packaging (default: empty)
#
set -euo pipefail

readonly APP_ID="io.github.opengear.OpenGear"
readonly RULES_FILE="60-opengear.rules"

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
readonly SCRIPT_DIR
SELF="${SCRIPT_DIR}/$(basename -- "${BASH_SOURCE[0]}")"
readonly SELF

PREFIX=${PREFIX:-/usr/local}
DESTDIR=${DESTDIR:-}
DRY_RUN=0

log() { printf '%s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

usage() {
    cat <<EOF
OpenGear uninstaller

Usage: $(basename -- "${BASH_SOURCE[0]}") [options]

Options:
  --dry-run      print the actions without changing anything (no sudo)
  --prefix DIR   installation prefix to remove from (default: /usr/local)
  -h, --help     show this help

Removes:
  <prefix>/bin/opengear
  <prefix>/share/icons/hicolor/scalable/apps/${APP_ID}.svg
  <prefix>/share/applications/${APP_ID}.desktop
  <prefix>/share/metainfo/${APP_ID}.metainfo.xml
  /etc/udev/rules.d/${RULES_FILE}

Keeps ~/.config/opengear (profiles and settings). Remove it manually if you
really want to delete your configuration.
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

remove_file() {
    local target=$1
    if [ -e "${target}" ]; then
        log "  ${target}"
        run rm -f "${target}"
    else
        log "  ${target} (not installed)"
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
    log "Removing system files under ${PREFIX} and /etc/udev/rules.d,"
    log "so the uninstaller will re-run itself through sudo."
    exec sudo PREFIX="${PREFIX}" DESTDIR="${DESTDIR}" -- "${SELF}" "$@"
fi

parse_args "$@"

readonly BIN_TARGET="${DESTDIR}${PREFIX}/bin/opengear"
readonly ICON_DIR="${DESTDIR}${PREFIX}/share/icons/hicolor/scalable/apps"
readonly ICON_TARGET="${ICON_DIR}/${APP_ID}.svg"
readonly DESKTOP_DIR="${DESTDIR}${PREFIX}/share/applications"
readonly DESKTOP_TARGET="${DESKTOP_DIR}/${APP_ID}.desktop"
readonly METAINFO_DIR="${DESTDIR}${PREFIX}/share/metainfo"
readonly METAINFO_TARGET="${METAINFO_DIR}/${APP_ID}.metainfo.xml"
readonly UDEV_DIR="${DESTDIR}/etc/udev/rules.d"
readonly UDEV_TARGET="${UDEV_DIR}/${RULES_FILE}"

log ""
log "Removing OpenGear (${APP_ID}) from ${PREFIX}"
if ((DRY_RUN)); then
    log "  mode: dry run, nothing will be removed"
fi

log ""
log "Files:"
remove_file "${BIN_TARGET}"
remove_file "${ICON_TARGET}"
remove_file "${DESKTOP_TARGET}"
remove_file "${METAINFO_TARGET}"
remove_file "${UDEV_TARGET}"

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
            || warn "gtk-update-icon-cache failed"
    else
        warn "gtk-update-icon-cache not found; skipping icon cache update"
    fi
    if command -v update-desktop-database >/dev/null 2>&1; then
        run update-desktop-database "${DESKTOP_DIR}" \
            || warn "update-desktop-database failed"
    else
        warn "update-desktop-database not found; skipping desktop database update"
    fi
fi

# ---------------------------------------------------------------------------
# Summary.
# ---------------------------------------------------------------------------
log ""
if ((DRY_RUN)); then
    log "Dry run complete: no files were removed."
else
    log "Done: OpenGear was uninstalled."
fi
log ""
log "Your profiles and settings in ~/.config/opengear were left untouched."
log "Remove them manually if you want to delete your configuration:"
log "  rm -rf ~/.config/opengear"
