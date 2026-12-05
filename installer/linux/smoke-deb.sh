#!/usr/bin/env bash
set -euo pipefail

package="${1:?deb package required}"
service=synapta-connect.service
base=http://127.0.0.1:52402/api/v1/local
await_health() {
    curl --fail --silent --show-error --retry 20 --retry-connrefused --retry-delay 1 "$base/health" >/dev/null
}
status() {
    local token
    token="$(sudo cat /var/lib/synapta-connect/local_token)"
    curl --fail --silent --show-error -H "X-Synapta-Local: $token" "$base/status"
}

sudo dpkg -i "$package"
await_health
test "$(systemctl show -p User --value "$service")" = synapta-connect
first="$(status | jq -er 'select(.agent.mode == "service" and .pairing_mode == false) | .host_pubkey_fingerprint')"
sudo /usr/bin/synapta-connect panel --link | grep -q '^http://127.0.0.1:52402/synaptaconnect'

sudo dpkg -i "$package"
await_health
test "$(status | jq -er '.host_pubkey_fingerprint')" = "$first"
sudo dpkg --remove synapta-connect
test -d /var/lib/synapta-connect || sudo test -d /var/lib/synapta-connect
if systemctl is-active --quiet "$service"; then
    echo 'Removing the package did not stop Synapta Connect.' >&2
    exit 1
fi
echo 'DEB installation, owner panel, state preservation and service removal passed.'
