#!/bin/sh
# Installs or updates netctl on Linux (needs systemd). Run it from the unpacked download:
#
#   sudo ./install.sh                 install, or update to this version (settings are kept)
#   sudo ./install.sh --lan           install, and let other computers open the dashboard
#   sudo ./install.sh --local         install for this computer only, without asking
#   sudo ./install.sh --uninstall     remove the program, keep settings and data
#
# Program: /usr/local/bin/netctl   Settings: /etc/netctl/netctl.toml   Data: /var/lib/netctl
set -eu

BIN=/usr/local/bin/netctl
CONF=/etc/netctl/netctl.toml
DATA=/var/lib/netctl
UNIT=/etc/systemd/system/netctl.service

die() { echo "Error: $*" >&2; exit 1; }

lan=ask
action=install
for arg in "$@"; do
  case $arg in
    --lan) lan=yes ;;
    --local) lan=no ;;
    --uninstall) action=uninstall ;;
    -h | --help) sed -n '2,9s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) die "unknown option $arg (try --help)" ;;
  esac
done

[ "$(id -u)" = 0 ] || die "run it with sudo: sudo ./install.sh"
[ -d /run/systemd/system ] || die "this installer needs systemd. You can still start netctl by hand: ./netctl"

if [ $action = uninstall ]; then
  systemctl disable --now netctl 2>/dev/null || true
  rm -f "$UNIT" "$BIN"
  systemctl daemon-reload
  echo "netctl was removed. Settings and data were kept in /etc/netctl and $DATA."
  exit 0
fi

cd "$(dirname "$0")"
[ -f netctl ] || die "the netctl program is missing; unpack the whole download and run install.sh from its folder"
chmod +x netctl
version=$(./netctl --version 2>/dev/null) || die "this download is for another type of processor (this computer is $(uname -m))"

if [ ! -f "$CONF" ] && [ $lan = ask ]; then
  lan=no
  if [ -t 0 ]; then
    echo "Open the dashboard from other computers on your network too?"
    printf "Answer y if this computer has no screen, such as a server or Raspberry Pi. [y/N] "
    read -r answer || answer=
    case $answer in [Yy]*) lan=yes ;; esac
  fi
fi

nologin=$(command -v nologin || echo /bin/false)
id netctl >/dev/null 2>&1 || useradd --system --user-group --home-dir "$DATA" --shell "$nologin" netctl

systemctl stop netctl 2>/dev/null || true
install -m 0755 netctl "$BIN"
install -d -m 0750 -o root -g netctl /etc/netctl
install -d -m 0700 -o netctl -g netctl "$DATA"

if [ $lan = yes ]; then set -- --lan; else set --; fi
info=$("$BIN" -c "$CONF" setup --data-dir "$DATA" "$@")
url=$(echo "$info" | sed -n 's/^url=//p')
password_file=$(echo "$info" | sed -n 's/^password_file=//p')
chown root:netctl "$CONF"
chmod 0640 "$CONF"
chown -R netctl:netctl "$DATA"

cat > "$UNIT" <<EOF
[Unit]
Description=netctl network controller and monitor
After=network-online.target
Wants=network-online.target

[Service]
User=netctl
Group=netctl
WorkingDirectory=$DATA
ExecStart=$BIN -c $CONF serve
Restart=on-failure
RestartSec=10
UMask=0077
# Lets the syslog receiver use port 514.
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths=$DATA
ProtectHome=read-only
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectControlGroups=yes

[Install]
WantedBy=multi-user.target
EOF
systemctl daemon-reload
systemctl enable --quiet netctl
systemctl start netctl

# Give it a moment, so that a failure shows here and not later.
sleep 3
if ! systemctl is-active --quiet netctl; then
  journalctl -u netctl -n 20 --no-pager >&2 || true
  die "netctl did not start; the lines above say why"
fi

if grep -q '^listen = "0\.0\.0\.0' "$CONF"; then
  ip=$(hostname -I 2>/dev/null | cut -d' ' -f1)
  [ -z "$ip" ] || url=$(echo "$url" | sed "s/127\.0\.0\.1/$ip/")
fi
echo
echo "$version is installed and running, and starts with the computer."
echo
echo "  Open:      $url"
echo "  Password:  $(cat "$password_file" 2>/dev/null || echo "see $password_file")"
echo
