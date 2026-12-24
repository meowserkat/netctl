#!/bin/bash
# CI test of a Linux download: install, sign in, update, uninstall. Changes the system it runs on.
set -euo pipefail
tarball=$(realpath "$1")
work=$(mktemp -d)
trap 'sudo journalctl -u netctl -n 30 --no-pager; rm -rf "$work"' EXIT
tar -xzf "$tarball" -C "$work"

status() { curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $2" "$1api/summary"; }
expect() { [ "$1" = "$2" ] || { echo "FAILED: $3: got '$1', expected '$2'"; exit 1; }; echo "ok: $3"; }

out=$(sudo "$work/netctl/install.sh" </dev/null)
echo "$out" | grep -v Password
url=$(echo "$out" | awk '/Open:/{print $2}')
password=$(echo "$out" | awk '/Password:/{print $2}')
expect "$(status "$url" "$password")" 200 "sign in with the password shown"
expect "$(status "$url" wrong)" 401 "a wrong password is refused"
expect "$(sudo stat -c '%U %a' /var/lib/netctl)" "netctl 700" "data folder is private"
expect "$(sudo stat -c '%a' /var/lib/netctl/master.key)" 600 "encryption key is private"
expect "$(systemctl is-enabled netctl)" enabled "starts with the computer"

sudo "$work/netctl/install.sh" </dev/null >/dev/null
expect "$(status "$url" "$password")" 200 "an update keeps the password and address"

echo "a-new-password" | sudo -u netctl netctl set-password
sudo systemctl restart netctl
sleep 2
expect "$(status "$url" a-new-password)" 200 "changed password works"

sudo "$work/netctl/install.sh" --uninstall
expect "$(systemctl is-active netctl || true)" inactive "service is gone after uninstall"
expect "$(sudo test -f /var/lib/netctl/master.key && echo kept)" kept "data is kept after uninstall"
