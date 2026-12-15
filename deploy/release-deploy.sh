#!/usr/bin/env bash
# Installs a GitHub release of a KmerHosting service on its server, with no compiler there.
#
#   release-deploy.sh /etc/kmerhosting/<service>.release.env [tag]
#
# The settings file (an example is deploy/release-deploy.env) names the repository, the release
# asset, where releases are unpacked and how the live build is switched. Each run:
#   1. finds the release tag (the latest one, or the tag given),
#   2. downloads the asset and its .sha256 from github.com (public repositories: no token),
#   3. checks the SHA-256 and unpacks into <releases>/<tag>,
#   4. switches the live build in one rename (a symlink, or the binary), restarts the services,
#   5. checks the health URL, and on failure switches back and restarts the previous build.
# A release whose asset is not uploaded yet is skipped (exit 0); the next run picks it up.
set -Eeuo pipefail
umask 022

config="${1:?usage: release-deploy.sh <settings file> [tag]}"
[[ "${EUID:-$(id -u)}" -eq 0 ]] || { echo "Run as root." >&2; exit 1; }
[[ -f "$config" ]] || { echo "Settings file not found: $config" >&2; exit 1; }
# shellcheck disable=SC1090
. "$config"

: "${KH_REPO:?KH_REPO is not set (owner/name)}"
: "${KH_ASSET:?KH_ASSET is not set}"
: "${KH_BINARY:?KH_BINARY is not set}"
: "${KH_RELEASES_DIR:?KH_RELEASES_DIR is not set}"
: "${KH_SERVICES:?KH_SERVICES is not set}"
: "${KH_HEALTH_URL:?KH_HEALTH_URL is not set}"
KH_MODE="${KH_MODE:-link}"            # link: KH_LINK -> <release>[/KH_LINK_SUBDIR]; bin: copy to KH_BIN_PATH
KH_KEEP="${KH_KEEP:-3}"
KH_HEALTH_TRIES="${KH_HEALTH_TRIES:-30}"
tag="${2:-${KH_TAG:-latest}}"
gh="${KH_GITHUB:-https://github.com}"   # overridable for tests only

[[ "$KH_REPO" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]] || { echo "Invalid KH_REPO: $KH_REPO" >&2; exit 1; }
case "$KH_MODE" in
  link) : "${KH_LINK:?KH_LINK is not set}" ;;
  bin) : "${KH_BIN_PATH:?KH_BIN_PATH is not set}" ;;
  *) echo "KH_MODE must be link or bin" >&2; exit 1 ;;
esac

name="$(basename "$config" .env)"
exec 9>"/run/lock/kh-release-${name//[^A-Za-z0-9._-]/_}.lock"
flock -n 9 || { echo "Another deployment of $name is running."; exit 0; }

log() { printf '%s %s\n' "$(date -u +%FT%TZ)" "$*"; }

if [[ "$tag" == latest ]]; then
  url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$gh/$KH_REPO/releases/latest")"
  tag="${url##*/}"
fi
[[ "$tag" =~ ^v?[0-9]+\.[0-9]+\.[0-9]+([.+-][0-9A-Za-z.+-]+)?$ ]] || { echo "No release found (got '$tag')." >&2; exit 1; }

install -d -m 0755 "$KH_RELEASES_DIR"
state="$KH_RELEASES_DIR/.deployed-tag"
deployed=""
[[ -f "$state" ]] && deployed="$(<"$state")"
if [[ "$tag" == "$deployed" && "${KH_FORCE:-0}" != 1 ]]; then
  log "$name is already at $tag."
  exit 0
fi
# A tag that failed its health check here is not retried on every run (each try restarts the
# service); run with KH_FORCE=1 to try it again.
if [[ -f "$state.failed" && "$(<"$state.failed")" == "$tag" && "${KH_FORCE:-0}" != 1 ]]; then
  log "$tag failed here before; skipped (KH_FORCE=1 to retry)."
  exit 0
fi

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
base="$gh/$KH_REPO/releases/download/$tag"
for file in "$KH_ASSET" "$KH_ASSET.sha256"; do
  code="$(curl -sSL --retry 3 -o "$work/$file" -w '%{http_code}' "$base/$file")"
  if [[ "$code" == 404 ]]; then
    log "$tag has no $file yet (the build may still be running); nothing changed."
    exit 0
  fi
  [[ "$code" == 200 ]] || { echo "Download of $file failed (HTTP $code)." >&2; exit 1; }
done

read -r _ listed < "$work/$KH_ASSET.sha256"
[[ "${listed#\*}" == "$KH_ASSET" ]] || { echo "$KH_ASSET.sha256 names another file: $listed" >&2; exit 1; }
(cd "$work" && sha256sum --check --strict --quiet "$KH_ASSET.sha256") || { echo "SHA-256 mismatch for $KH_ASSET." >&2; exit 1; }
log "Downloaded $KH_ASSET of $tag, SHA-256 checked."

release="$KH_RELEASES_DIR/$tag"
rm -rf -- "$release.new"
install -d -m 0755 "$release.new"
tar --no-same-owner --no-same-permissions -xzf "$work/$KH_ASSET" -C "$release.new"
[[ -x "$release.new/bin/$KH_BINARY" ]] || { rm -rf -- "$release.new"; echo "The asset has no bin/$KH_BINARY." >&2; exit 1; }
chmod -R a+rX "$release.new"
chmod 0755 "$release.new/bin/$KH_BINARY"
inside() { [[ -n "$1" && ( "$1" == "$2" || "$1" == "$2"/* ) ]]; }
if [[ -d "$release" ]] && ! inside "$(readlink -f "${KH_LINK:-/nonexistent}")" "$(readlink -f "$release")"; then
  rm -rf -- "$release"
fi
[[ -d "$release" ]] || mv -T "$release.new" "$release"
rm -rf -- "$release.new"

health() {
  local i
  for ((i = 1; i <= KH_HEALTH_TRIES; i++)); do
    if curl -fs --max-time 5 -o /dev/null "$KH_HEALTH_URL"; then return 0; fi
    sleep 2
  done
  return 1
}

restart() {
  # shellcheck disable=SC2086
  systemctl restart $KH_SERVICES
}

previous=""
if [[ "$KH_MODE" == link ]]; then
  [[ -e "$KH_LINK" ]] && previous="$(readlink -f "$KH_LINK")"
  ln -sfn "$release${KH_LINK_SUBDIR:+/$KH_LINK_SUBDIR}" "$KH_LINK.new"
  mv -Tf "$KH_LINK.new" "$KH_LINK"
else
  if [[ -f "$KH_BIN_PATH" ]]; then
    cp -a "$KH_BIN_PATH" "$KH_BIN_PATH.previous"
    previous="$KH_BIN_PATH.previous"
  fi
  install -m 0755 "$release/bin/$KH_BINARY" "$KH_BIN_PATH.new"
  mv -f "$KH_BIN_PATH.new" "$KH_BIN_PATH"
fi
log "Switched $name to $tag; restarting $KH_SERVICES."
restart

if health; then
  printf '%s\n' "$tag" > "$state.new" && mv -f "$state.new" "$state"
  log "$name $tag is healthy ($KH_HEALTH_URL)."
else
  log "$name $tag failed its health check; switching back."
  printf '%s\n' "$tag" > "$state.failed"
  if [[ -n "$previous" ]]; then
    if [[ "$KH_MODE" == link ]]; then
      ln -sfn "$previous" "$KH_LINK.new" && mv -Tf "$KH_LINK.new" "$KH_LINK"
    else
      cp -a "$previous" "$KH_BIN_PATH.new" && mv -f "$KH_BIN_PATH.new" "$KH_BIN_PATH"
    fi
    restart
    if health; then log "The previous build is back and healthy."; else log "The previous build is not healthy either: check journalctl."; fi
  fi
  exit 1
fi

# Keep the newest releases; the live and the previous one always stay.
live="$(readlink -f "${KH_LINK:-$release}")"
find "$KH_RELEASES_DIR" -mindepth 1 -maxdepth 1 -type d ! -name '*.new' -printf '%T@ %p\n' | sort -rn \
  | tail -n "+$((KH_KEEP + 1))" | cut -d' ' -f2- | while read -r old; do
    dir="$(readlink -f "$old")"
    inside "$live" "$dir" || inside "$previous" "$dir" || rm -rf -- "$old"
  done
