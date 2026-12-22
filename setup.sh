#!/bin/sh
# Install, update or uninstall lan-c0d3r on a Linux gateway with systemd,
# such as a Raspberry Pi Zero 2 W with Raspberry Pi OS Lite (32-bit or 64-bit).
#
#   curl -fsSL https://jgermade.github.io/lan-c0d3r/setup.sh | sh
#   curl -fsSL https://jgermade.github.io/lan-c0d3r/setup.sh | sh -s -- update
#   curl -fsSL https://jgermade.github.io/lan-c0d3r/setup.sh | sh -s -- uninstall
#   wget -qO- https://jgermade.github.io/lan-c0d3r/setup.sh | sh     # without curl
#
# It installs one binary from a GitHub release, checked against the release's
# SHA256SUMS and run once before it replaces anything, as the systemd service
# lan-c0d3r, run by a user of its own. Then it prints the single-use link to
# the first-run setup, which happens in the browser: the authenticator, and
# later the tunnel. With no command and a terminal to ask on, it asks what to
# do when it finds lan-c0d3r installed; with nobody to ask it installs, or
# updates.
#
# Everything is a function and the last line calls `main`, so a download that
# was cut short runs nothing. POSIX sh, because `| sh` is dash on Debian.

set -eu

REPO="jgermade/lan-c0d3r"
SETUP_URL="https://jgermade.github.io/lan-c0d3r/setup.sh"
BIN="/usr/local/bin/lan-c0d3r"
UNIT="/etc/systemd/system/lan-c0d3r.service"
OPTIONS_FILE="/etc/default/lan-c0d3r"
DATA_DIR="/var/lib/lan-c0d3r"
# The data and the binary from before the last update, in case it goes wrong.
BACKUP="$DATA_DIR/before-update"
SERVICE_USER="lan-c0d3r"
DEFAULT_PORT=8443
TMP=""

usage() {
	cat <<EOF
lan-c0d3r setup: install, update or uninstall lan-c0d3r.

Usage:
  curl -fsSL $SETUP_URL | sh -s -- [command] [options]
  sh setup.sh [command] [options]

Commands:
  install      Install the latest release as the service lan-c0d3r, and print
               the link to its first-run setup. When it is installed already,
               update it.
  update       Update to the latest release. If the new version does not
               start, the one before is put back, with its data.
  reinstall    Download and install it again, even if it is the same version.
  uninstall    Stop and remove the service and the binary. The data stays in
               $DATA_DIR unless --purge.
  help         Show this text.

With no command, the script asks what to do when it finds lan-c0d3r
installed. With nobody to ask, it installs or updates.

Options:
  --version VERSION  A release, such as 0.2.0, pre-releases included.
                     Default: the latest release.
  --port PORT        The HTTPS port on the LAN. Default: $DEFAULT_PORT.
  --name NAME        Another name the gateway answers to on the LAN, besides
                     its hostname and <hostname>.local. Repeat for more.
                     --port and --name replace the options in
                     $OPTIONS_FILE.
  --purge            With uninstall: first remove lan-c0d3r' line from each
                     machine's authorized_keys (it asks), then delete the data
                     (the machines' keys, the authenticator's secret, the
                     tunnel's key), the options and the user lan-c0d3r.
  -y, --yes          Do not ask. With uninstall --purge, delete the data even
                     where a machine's line could not be removed.
  -h, --help         Show this text.

Environment:
  LAN_C0D3R_DOWNLOAD_URL  A directory holding lan-c0d3r-linux-<arch>.tar.gz
                           and SHA256SUMS, used instead of GitHub's release:
                           an https:// mirror, or file:// for a build of your
                           own (make dist).
EOF
}

say() { printf '%s\n' "$*"; }
warn() { printf 'lan-c0d3r setup: warning: %s\n' "$*" >&2; }
die() {
	printf 'lan-c0d3r setup: error: %s\n' "$*" >&2
	exit 1
}
need() { command -v "$1" >/dev/null 2>&1; }

# fetch URL FILE: false on any failure, a 404 included. https:// with curl,
# or else wget; file:// is copied.
fetch() {
	case "$1" in
	file://*)
		cp "${1#file://}" "$2" 2>/dev/null
		return
		;;
	https://*) ;;
	*) die "not an https:// or file:// address: $1" ;;
	esac
	if need curl; then
		curl -fsSL --proto '=https' --tlsv1.2 --retry 3 --connect-timeout 20 -o "$2" "$1"
	else
		wget -q --https-only --tries=3 --timeout=20 -O "$2" "$1"
	fi
}

# redirect URL: where URL redirects to.
redirect() {
	if need curl; then
		curl -fsSLI --proto '=https' --tlsv1.2 --retry 3 --connect-timeout 20 \
			-o /dev/null -w '%{url_effective}' "$1"
	else
		wget -q -S --https-only --tries=3 --timeout=20 --max-redirect=0 -O /dev/null "$1" 2>&1 |
			sed -n 's/^ *Location: *//p' | tr -d '\r' | grep .
	fi
}

has_tty() { (: </dev/tty) 2>/dev/null; }

# as_root CMD...: run as root, through sudo when this is not root already.
as_root() {
	if [ "$(id -u)" = 0 ]; then
		"$@"
	elif need sudo; then
		sudo "$@"
	else
		die "this step needs root, and sudo is not installed: run the script as root"
	fi
}

# as_service CMD...: run as the service's user, so that what it writes in the
# data directory stays readable to the service.
as_service() {
	if need runuser; then
		as_root runuser -u "$SERVICE_USER" -- "$@"
	elif need setpriv; then
		as_root setpriv --reuid="$SERVICE_USER" --regid="$SERVICE_USER" --init-groups -- "$@"
	else
		# shellcheck disable=SC2016 # $0 and $@ are the inner shell's arguments
		as_root su -s /bin/sh -c '"$0" "$@"' "$SERVICE_USER" -- "$@"
	fi
}

# Yes or no from a person; with --yes or nobody to ask, the default given.
ask() {
	if [ "$YES" = 1 ] || ! has_tty; then
		[ "$2" = y ]
		return
	fi
	if [ "$2" = y ]; then hint="[Y/n]"; else hint="[y/N]"; fi
	printf '%s %s ' "$1" "$hint" >/dev/tty
	read -r answer </dev/tty || answer=""
	[ -n "$answer" ] || answer=$2
	case "$answer" in
	[yY] | [yY][eE][sS]) return 0 ;;
	*) return 1 ;;
	esac
}

# Yes, from --yes or from a person. Never from the pipe the script came in
# on: with nobody to ask, it stops.
confirm() {
	if [ "$YES" = 1 ]; then return 0; fi
	has_tty || die "there is no terminal to ask on, so nothing was changed: pass --yes"
	ask "$1" n
}

# The release asset's suffix for this machine.
detect_target() {
	[ "$(uname -s)" = Linux ] || die "lan-c0d3r runs on a Linux gateway, and this is $(uname -s)"
	case "$(uname -m)" in
	aarch64 | arm64) TARGET=linux-arm64 ;;
	x86_64 | amd64) TARGET=linux-amd64 ;;
	armv6l | armv7l | armv8l | armhf | arm32) TARGET=linux-arm32 ;;
	*) die "there is no lan-c0d3r build for $(uname -m)" ;;
	esac
}

has_systemd() { [ -d /run/systemd/system ] && need systemctl; }

# A version as the releases name them: digits and dots.
check_version() {
	case "$1" in
	"" | .* | *. | *..* | *[!0-9.]*) die "not a version: $1 (such as 0.2.0)" ;;
	esac
}

# Sets TAG and BASE: which release, and where its files are. With
# LAN_C0D3R_DOWNLOAD_URL there is no tag to ask GitHub about, unless
# --version names one, and the version is whatever the binary says.
resolve_release() {
	TAG=""
	if [ -n "$VERSION" ]; then
		VERSION=${VERSION#v}
		check_version "$VERSION"
		TAG="v$VERSION"
	fi
	if [ -n "${LAN_C0D3R_DOWNLOAD_URL:-}" ]; then
		BASE=${LAN_C0D3R_DOWNLOAD_URL%/}
		case "$BASE" in
		https://* | file:///*) ;;
		*) die "LAN_C0D3R_DOWNLOAD_URL must be an https:// or file:/// address" ;;
		esac
		return
	fi
	if [ -z "$TAG" ]; then
		# The redirect GitHub answers `latest` with names the tag, and costs
		# none of the API's rate limit. Pre-releases are never `latest`.
		latest=$(redirect "https://github.com/$REPO/releases/latest") ||
			die "could not reach GitHub to find the latest release"
		TAG=${latest##*/}
		case "$TAG" in
		v[0-9]*) check_version "${TAG#v}" ;;
		*)
			die "there is no release of lan-c0d3r yet. For a pre-release, pass --version (see https://github.com/$REPO/releases)"
			;;
		esac
	fi
	BASE="https://github.com/$REPO/releases/download/$TAG"
}

# "0.2.0" for a lan-c0d3r binary, or nothing.
version_of() {
	"$1" --version </dev/null 2>/dev/null | awk '$1 == "lan-c0d3r" { print $2; exit }'
}

# newer A B: true when version A comes after version B.
newer() {
	awk -v a="$1" -v b="$2" 'BEGIN {
		n = split(a, x, "."); m = split(b, y, ".")
		for (i = 1; i <= (n > m ? n : m); i++) {
			if (x[i] + 0 > y[i] + 0) exit 0
			if (x[i] + 0 < y[i] + 0) exit 1
		}
		exit 1
	}'
}

sha256() {
	if need sha256sum; then
		sha256sum "$1" | awk '{ print $1 }'
	elif need shasum; then
		shasum -a 256 "$1" | awk '{ print $1 }'
	elif need openssl; then
		openssl dgst -sha256 "$1" | awk '{ print $NF }'
	fi
}

# The sum the release publishes for an asset, in its SHA256SUMS.
expected_sum() {
	fetch "$BASE/SHA256SUMS" "$TMP/SHA256SUMS" ||
		die "could not download $BASE/SHA256SUMS to check the download against"
	sum=$(awk -v f="$1" '$2 == f || $2 == "*" f { print $1; exit }' "$TMP/SHA256SUMS")
	[ -n "$sum" ] || die "$BASE/SHA256SUMS does not list $1"
	printf '%s\n' "$sum"
}

# Downloads the archive, checks it against SHA256SUMS, unpacks it and runs
# the binary once. Sets NEW, the binary, and NEW_VERSION.
fetch_release() {
	asset="lan-c0d3r-$TARGET.tar.gz"
	say "Downloading lan-c0d3r ${TAG:+$TAG }for $TARGET..."
	fetch "$BASE/$asset" "$TMP/$asset" || die "could not download $BASE/$asset${TAG:+
Release $TAG may have no build for $TARGET: see https://github.com/$REPO/releases/tag/$TAG}"

	want=$(expected_sum "$asset")
	got=$(sha256 "$TMP/$asset")
	[ -n "$got" ] || die "no sha256sum, shasum or openssl here to check the download with"
	[ "$got" = "$want" ] || die "$asset does not match its checksum (expected $want, got $got)"

	mkdir "$TMP/new"
	tar -xzf "$TMP/$asset" -C "$TMP/new" lan-c0d3r 2>/dev/null ||
		die "$asset has no lan-c0d3r binary in it"
	NEW="$TMP/new/lan-c0d3r"
	chmod 755 "$NEW"
	# Run before it replaces anything: a binary this system cannot run must
	# not take the place of one that works.
	if ! "$NEW" --version </dev/null >"$TMP/version" 2>"$TMP/error"; then
		die "the downloaded lan-c0d3r does not run on this system:
$(cat "$TMP/error")"
	fi
	NEW_VERSION=$(awk '$1 == "lan-c0d3r" { print $2; exit }' "$TMP/version")
	[ -n "$NEW_VERSION" ] || die "the downloaded binary is not lan-c0d3r: $(cat "$TMP/version")"
	if [ -n "$TAG" ] && [ "v$NEW_VERSION" != "$TAG" ]; then
		die "the archive of $TAG holds lan-c0d3r $NEW_VERSION"
	fi
}

installed() { [ -f "$UNIT" ]; }

check_tools() {
	has_systemd || die "lan-c0d3r installs as a systemd service, and this system does not run systemd"
	need curl || need wget || [ -n "${LAN_C0D3R_DOWNLOAD_URL:-}" ] ||
		die "curl or wget is needed to download lan-c0d3r"
	need tar || die "tar is needed to unpack lan-c0d3r"
	need runuser || need setpriv || need su || die "runuser, setpriv or su is needed"
}

ensure_user() {
	if id -u "$SERVICE_USER" >/dev/null 2>&1; then return; fi
	need useradd || die "useradd is needed to create the user $SERVICE_USER"
	shell=/usr/sbin/nologin
	[ -x "$shell" ] || shell=/sbin/nologin
	[ -x "$shell" ] || shell=/bin/false
	as_root useradd --system --user-group --home-dir "$DATA_DIR" --no-create-home \
		--shell "$shell" --comment "lan-c0d3r service" "$SERVICE_USER" ||
		die "could not create the user $SERVICE_USER"
	say "Created the user $SERVICE_USER."
}

# put_binary FILE: installs FILE as $BIN. Copied beside the old one and
# renamed over it: nobody ever runs half a binary, and a server already
# running keeps the file it started from.
put_binary() {
	dir=$(dirname "$BIN")
	as_root mkdir -p "$dir"
	# shellcheck disable=SC2016 # $1 and $2 are the inner shell's arguments
	if ! as_root sh -c 'cp "$1" "$2.new" && chmod 755 "$2.new" && mv -f "$2.new" "$2"' \
		sh "$1" "$BIN"; then
		as_root rm -f "$BIN.new"
		die "could not write $BIN"
	fi
}

# The options file, on a first install or when --port or --name change it.
# Otherwise it is left as it is: it may have been edited.
write_options() {
	if [ -f "$OPTIONS_FILE" ] && [ -z "$PORT$NAMES" ]; then return; fi
	options="--listen 0.0.0.0:${PORT:-$DEFAULT_PORT}"
	for name in $NAMES; do options="$options --name $name"; done
	cat >"$TMP/options" <<EOF
# Options for \`lan-c0d3r serve\`, which the service lan-c0d3r runs. After a
# change: sudo systemctl restart lan-c0d3r
#
#   --listen ADDRESS  Where the HTTPS listener listens. A port below 1024 also
#                     needs, from \`sudo systemctl edit lan-c0d3r\`:
#                       [Service]
#                       AmbientCapabilities=CAP_NET_BIND_SERVICE
#                       CapabilityBoundingSet=CAP_NET_BIND_SERVICE
#   --name NAME       Another name the gateway answers to on the LAN, besides
#                     its hostname and <hostname>.local; repeat for more. A new
#                     name makes a new certificate, with a new fingerprint.
#
# LAN_C0D3R_LOG=debug logs every request.
LAN_C0D3R_OPTIONS="$options"
EOF
	as_root install -m 0644 "$TMP/options" "$OPTIONS_FILE"
}

# The unit, written on every install and update, so that its hardening
# reaches gateways installed before. Type=notify: `systemctl start` returns
# once lan-c0d3r listens, and fails if it exits first.
# Only the release installer contains the helper script.
PACKAGED_UPDATER=0
write_updater() {
	[ "$PACKAGED_UPDATER" = 1 ] || return 0
	for tool in curl sha256sum runuser timeout; do
		need "$tool" || { say "Missing $tool. Skipping in-app updates."; return 0; }
	done
	cat >"$TMP/updater" <<'UPDATER'
# UPDATE_HELPER
UPDATER
	cat >"$TMP/socket" <<'SOCKET'
[Unit]
Description=lan-c0d3r update requests
[Socket]
ListenStream=/run/lan-c0d3r-update.sock
Accept=yes
MaxConnections=1
SocketGroup=lan-c0d3r
SocketMode=0660
RemoveOnStop=yes
[Install]
WantedBy=sockets.target
SOCKET
	cat >"$TMP/helper-unit" <<'SERVICE'
[Unit]
Description=Install a signed lan-c0d3r release
[Service]
StandardInput=socket
StandardOutput=socket
StandardError=journal
ExecStart=/bin/sh /usr/local/lib/lan-c0d3r-update
RuntimeMaxSec=9min
TimeoutStopSec=150
NoNewPrivileges=yes
PrivateTmp=yes
ProtectHome=yes
ProtectSystem=strict
ReadWritePaths=/run /usr/local/bin /var/lib/lan-c0d3r /var/lib/lan-c0d3r-update
StateDirectory=lan-c0d3r-update
StateDirectoryMode=0700
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK
SERVICE
	as_root install -D -m 0700 "$TMP/updater" /usr/local/lib/lan-c0d3r-update
	as_root install -m 0644 "$TMP/socket" /etc/systemd/system/lan-c0d3r-update.socket
	as_root install -m 0644 "$TMP/helper-unit" /etc/systemd/system/lan-c0d3r-update@.service
	as_root systemctl daemon-reload
	as_root systemctl enable --now lan-c0d3r-update.socket
}

# The local shell runs in a separate, unprivileged socket-activated service.
# Only the gateway's Unix group can connect; no TCP listener or SSH daemon.
write_host_terminal() {
	cat >"$TMP/host-socket" <<'SOCKET'
[Unit]
Description=lan-c0d3r local terminal connections
[Socket]
ListenStream=/run/lan-c0d3r-host.sock
Accept=yes
MaxConnections=16
SocketUser=root
SocketGroup=lan-c0d3r
SocketMode=0660
RemoveOnStop=yes
[Install]
WantedBy=sockets.target
SOCKET
	cat >"$TMP/host-unit" <<EOF
[Unit]
Description=lan-c0d3r isolated local terminal
PartOf=lan-c0d3r.service
[Service]
User=lan-c0d3r-host
DynamicUser=yes
StateDirectory=lan-c0d3r-host
StateDirectoryMode=0700
UMask=0077
StandardInput=socket
StandardOutput=socket
StandardError=journal
ExecStart=$BIN host-terminal-helper
NoNewPrivileges=yes
CapabilityBoundingSet=
AmbientCapabilities=
ProtectSystem=strict
ProtectHome=yes
InaccessiblePaths=-/var/lib/lan-c0d3r -/var/lib/lan-c0d3r-update -/run/lan-c0d3r-update.sock -/run/lan-c0d3r-host.sock
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
ProtectProc=invisible
RestrictSUIDSGID=yes
KillMode=control-group
TimeoutStopSec=5
EOF
	as_root install -m 0644 "$TMP/host-socket" /etc/systemd/system/lan-c0d3r-host.socket
	as_root install -m 0644 "$TMP/host-unit" /etc/systemd/system/lan-c0d3r-host@.service
	as_root systemctl daemon-reload
	as_root systemctl enable --now lan-c0d3r-host.socket
}

write_unit() {
	cat >"$TMP/unit" <<EOF
# Written by lan-c0d3r' setup.sh: an update replaces it. For changes of
# your own: sudo systemctl edit lan-c0d3r
[Unit]
Description=lan-c0d3r: the LAN's coding-agent machines, from one gateway
Documentation=https://github.com/$REPO
Wants=network-online.target
After=network-online.target

[Service]
Type=notify
NotifyAccess=main
User=$SERVICE_USER
Group=$SERVICE_USER
EnvironmentFile=-$OPTIONS_FILE
ExecStart=$BIN serve --data-dir $DATA_DIR \$LAN_C0D3R_OPTIONS
Restart=on-failure
RestartSec=5
TimeoutStartSec=60
StateDirectory=lan-c0d3r
StateDirectoryMode=0700
UMask=0077

# It needs the network, its data directory and /proc/net (routes and
# neighbours, for Wake-on-LAN). Nothing else.
NoNewPrivileges=yes
CapabilityBoundingSet=
AmbientCapabilities=
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
ProtectProc=invisible
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
RemoveIPC=yes
SystemCallArchitectures=native
SystemCallFilter=@system-service
SystemCallFilter=~@privileged @resources
SystemCallErrorNumber=EPERM

[Install]
WantedBy=multi-user.target
EOF
	as_root install -m 0644 "$TMP/unit" "$UNIT"
	write_updater
	write_host_terminal
	as_root systemctl daemon-reload
}

# Starts the service (or restarts it), and waits until it listens. False,
# with its last log lines, when it does not get there.
start_service() {
	as_root systemctl enable --quiet lan-c0d3r
	if as_root systemctl restart lan-c0d3r; then return 0; fi
	if need journalctl; then
		as_root journalctl -u lan-c0d3r -n 15 --no-pager -o cat >&2 || true
	fi
	return 1
}

# The link to the first-run setup, from the running service.
print_setup_link() {
	say ""
	if ! as_service "$BIN" setup-url --data-dir "$DATA_DIR" </dev/null; then
		say ""
		say "This gateway kept the data of an earlier install. Sign in with a code from its"
		say "authenticator, or start over: sudo -u $SERVICE_USER lan-c0d3r totp reset"
	fi
}

next_steps() {
	say ""
	say "Commands on the gateway run as the service's user:"
	say "  sudo -u $SERVICE_USER lan-c0d3r setup-url     a new setup link"
	say "  sudo -u $SERVICE_USER lan-c0d3r totp reset    the authenticator is lost"
	say "Options: $OPTIONS_FILE. Log: journalctl -u lan-c0d3r"
}

# Saves what an update replaces: the binary, the unit and the database,
# with the service stopped so the database is whole.
back_up() {
	as_root systemctl stop lan-c0d3r
	as_root rm -rf "$BACKUP"
	as_root mkdir -m 0700 "$BACKUP"
	as_root cp -p "$BIN" "$BACKUP/lan-c0d3r"
	as_root cp -p "$UNIT" "$BACKUP/lan-c0d3r.service"
	for file in "$DATA_DIR"/lan-c0d3r.db "$DATA_DIR"/lan-c0d3r.db-wal "$DATA_DIR"/lan-c0d3r.db-shm; do
		if as_root test -f "$file"; then as_root cp -p "$file" "$BACKUP/"; fi
	done
	as_root chown -R "$SERVICE_USER:$SERVICE_USER" "$BACKUP"
}

# Puts back what back_up saved, and starts it.
roll_back() {
	put_binary "$BACKUP/lan-c0d3r"
	as_root install -m 0644 "$BACKUP/lan-c0d3r.service" "$UNIT"
	as_root systemctl daemon-reload
	as_root rm -f "$DATA_DIR"/lan-c0d3r.db "$DATA_DIR"/lan-c0d3r.db-wal "$DATA_DIR"/lan-c0d3r.db-shm
	for file in "$BACKUP"/lan-c0d3r.db*; do
		if as_root test -f "$file"; then as_root cp -p "$file" "$DATA_DIR/"; fi
	done
	start_service
}

# install_lan_c0d3r MODE: install (or update if there is something newer),
# update (only if installed) or reinstall.
install_lan_c0d3r() {
	mode=$1
	check_tools
	detect_target
	if [ "$mode" = update ] && ! installed; then
		die "lan-c0d3r is not installed here. To install it: curl -fsSL $SETUP_URL | sh"
	fi
	current=""
	if installed && [ -x "$BIN" ]; then current=$(version_of "$BIN"); fi
	resolve_release

	if [ "$mode" != reinstall ] && [ -n "$current" ] && [ -n "$TAG" ] && [ -z "$PORT$NAMES" ]; then
		if [ "v$current" = "$TAG" ]; then
			say "lan-c0d3r $current is installed, and it is the latest release."
			return
		fi
		if [ -z "$VERSION" ] && newer "$current" "${TAG#v}"; then
			say "lan-c0d3r $current is installed, newer than the latest release (${TAG#v})."
			say "To install ${TAG#v} instead: sh -s -- reinstall --version ${TAG#v}"
			return
		fi
	fi

	TMP=$(mktemp -d "${TMPDIR:-/tmp}/lan-c0d3r-setup.XXXXXX")
	fetch_release
	if [ "$mode" != reinstall ] && [ "$current" = "$NEW_VERSION" ] && [ -z "$PORT$NAMES" ]; then
		say "lan-c0d3r $current is installed, and it is that version."
		return
	fi
	ensure_user

	if [ -n "$current" ]; then
		back_up
		put_binary "$NEW"
		write_options
		write_unit
		if start_service; then
			if [ "$current" = "$NEW_VERSION" ]; then
				say "Reinstalled lan-c0d3r $NEW_VERSION, and it is running."
			else
				say "Updated lan-c0d3r from $current to $NEW_VERSION, and it is running."
			fi
			say "What it replaced is in $BACKUP."
			return
		fi
		warn "lan-c0d3r $NEW_VERSION did not start: putting $current back, with its data"
		roll_back || die "lan-c0d3r $current did not start either: see journalctl -u lan-c0d3r"
		die "the update to $NEW_VERSION failed, and lan-c0d3r $current runs again. Its log is above."
	fi

	put_binary "$NEW"
	write_options
	write_unit
	start_service || die "lan-c0d3r $NEW_VERSION is installed, but it did not start. Its log is above."
	say "Installed lan-c0d3r $NEW_VERSION as the service lan-c0d3r, and it is running."
	print_setup_link
	next_steps
}

uninstall_lan_c0d3r() {
	if ! installed && ! [ -e "$BIN" ] && { [ "$PURGE" = 0 ] || ! [ -e "$DATA_DIR" ]; }; then
		say "lan-c0d3r is not installed here."
		return
	fi
	if [ "$PURGE" = 1 ]; then
		confirm "Uninstall lan-c0d3r, and delete its data in $DATA_DIR (the machines' keys, the authenticator's secret, the tunnel's key), its local terminal home, its options and its user?" ||
			die "nothing was changed"
	elif ! ask "Uninstall lan-c0d3r? Its data stays in $DATA_DIR." y; then
		die "nothing was changed"
	fi
	if installed; then as_root systemctl stop lan-c0d3r || true; fi

	if [ "$PURGE" = 1 ] && [ -x "$BIN" ] && as_root test -f "$DATA_DIR/lan-c0d3r.db" &&
		ask "First remove lan-c0d3r' line from each machine's authorized_keys, over SSH? The machines must be awake." y; then
		if ! as_service "$BIN" remove-machines --yes --data-dir "$DATA_DIR" </dev/null; then
			if [ "$YES" = 1 ]; then
				warn "the machines above keep lan-c0d3r' line: remove it by hand"
			elif ! ask "Delete the data anyway? The machines above keep lan-c0d3r' line until it is removed by hand." n; then
				if installed; then as_root systemctl start lan-c0d3r || true; fi
				die "nothing was deleted, and lan-c0d3r runs again. Wake the machines, then run uninstall --purge again."
			fi
		fi
	fi

	if installed; then
		as_root systemctl disable --quiet lan-c0d3r || true
		if [ -f /etc/systemd/system/lan-c0d3r-update.socket ]; then
			as_root systemctl disable --now lan-c0d3r-update.socket
			as_root rm -f /etc/systemd/system/lan-c0d3r-update.socket /etc/systemd/system/lan-c0d3r-update@.service \
				/usr/local/lib/lan-c0d3r-update /run/lan-c0d3r-update.status
		fi
		if [ -f /etc/systemd/system/lan-c0d3r-host.socket ]; then
			as_root systemctl disable --now lan-c0d3r-host.socket
			as_root systemctl stop 'lan-c0d3r-host@*.service' || true
			as_root rm -f /etc/systemd/system/lan-c0d3r-host.socket /etc/systemd/system/lan-c0d3r-host@.service
		fi
		as_root rm -f "$UNIT"
		as_root systemctl daemon-reload
	fi
	as_root rm -f "$BIN"
	if [ "$PURGE" = 1 ]; then
		as_root rm -rf "$DATA_DIR" /var/lib/lan-c0d3r-update /var/lib/lan-c0d3r-host /var/lib/private/lan-c0d3r-host
		as_root rm -f "$OPTIONS_FILE"
		if id -u "$SERVICE_USER" >/dev/null 2>&1; then as_root userdel "$SERVICE_USER" || true; fi
		say "Uninstalled lan-c0d3r, and deleted its data, its options and its user."
	else
		say "Uninstalled lan-c0d3r. Its data stays in $DATA_DIR, and its options in"
		say "$OPTIONS_FILE: installing it again picks them up. To delete them too:"
		say "  curl -fsSL $SETUP_URL | sh -s -- uninstall --purge"
	fi
}

# With no command: ask, when lan-c0d3r is installed and there is a person.
choose_command() {
	if ! installed || [ "$YES" = 1 ] || ! has_tty; then
		COMMAND=install
		return
	fi
	current=$(version_of "$BIN" || true)
	{
		say "lan-c0d3r ${current:-(unknown version)} is installed. What now?"
		say "  1) Update it to the latest release"
		say "  2) Reinstall it"
		say "  3) Uninstall it, keeping its data"
		say "  4) Uninstall it, and delete its data"
		say "  5) Nothing"
		printf 'Choose [1]: '
	} >/dev/tty
	read -r choice </dev/tty || choice=5
	case "${choice:-1}" in
	1) COMMAND=update ;;
	2) COMMAND=reinstall ;;
	3) COMMAND=uninstall ;;
	4)
		COMMAND=uninstall
		PURGE=1
		;;
	*) exit 0 ;;
	esac
}

# A name as the binary takes it: lower-case DNS labels, not an address.
check_name() {
	case "$1" in
	"" | -* | .* | *. | *..* | *[!a-z0-9.-]*) die "not a host name: $1" ;;
	esac
	case "$1" in
	*[!0-9.]*) ;;
	*) die "not a host name: $1 (addresses need no --name: any works)" ;;
	esac
}

main() {
	COMMAND=""
	VERSION=""
	PORT=""
	NAMES=""
	PURGE=0
	YES=0
	while [ $# -gt 0 ]; do
		case "$1" in
		install | update | reinstall | uninstall) COMMAND=$1 ;;
		help | -h | --help)
			usage
			return
			;;
		--version)
			[ $# -ge 2 ] || die "--version needs a version, such as 0.2.0"
			VERSION=$2
			shift
			;;
		--version=*) VERSION=${1#*=} ;;
		--port)
			[ $# -ge 2 ] || die "--port needs a port"
			PORT=$2
			shift
			;;
		--port=*) PORT=${1#*=} ;;
		--name)
			[ $# -ge 2 ] || die "--name needs a host name"
			NAMES="$NAMES $(printf '%s' "$2" | tr '[:upper:]' '[:lower:]')"
			shift
			;;
		--name=*) NAMES="$NAMES $(printf '%s' "${1#*=}" | tr '[:upper:]' '[:lower:]')" ;;
		--purge) PURGE=1 ;;
		-y | --yes) YES=1 ;;
		*) die "unknown argument: $1 (see --help)" ;;
		esac
		shift
	done
	if [ -n "$PORT" ]; then
		case "$PORT" in
		"" | *[!0-9]* | 0*) die "not a port: $PORT" ;;
		esac
		if [ "$PORT" -lt 1024 ] || [ "$PORT" -gt 65535 ]; then
			die "--port takes 1024 to 65535: a lower port needs a capability (see $OPTIONS_FILE)"
		fi
	fi
	for name in $NAMES; do check_name "$name"; done
	NAMES=${NAMES# }

	[ -n "$COMMAND" ] || choose_command
	if [ "$PURGE" = 1 ] && [ "$COMMAND" != uninstall ]; then
		die "--purge goes with uninstall"
	fi
	if [ "$COMMAND" = uninstall ] && [ -n "$VERSION$PORT$NAMES" ]; then
		die "--version, --port and --name go with install, update and reinstall"
	fi

	trap '[ -z "$TMP" ] || rm -rf "$TMP"' EXIT
	trap 'exit 130' INT
	trap 'exit 143' TERM

	case "$COMMAND" in
	install | update | reinstall) install_lan_c0d3r "$COMMAND" ;;
	uninstall) uninstall_lan_c0d3r ;;
	esac
}

main "$@"
