#!/bin/bash
# Puts StrCu on this computer as a systemd service, or takes it away again.
#
#   sudo ./install.sh --from <folder>    installs or updates StrCu with the strcu program in that folder
#   sudo ./install.sh --uninstall        removes StrCu with its settings
#
# StrCu's service runs as root, which is what lets the phone reach the lock screen and the sign-in screen. It is a
# small part: the panel itself runs under an account of its own, "strcu", that owns nothing but StrCu's settings, and
# your own apps, files and clipboard are handled as you.
#
#   /usr/local/lib/strcu    the program, with a link to it in /usr/local/bin
#   /var/lib/strcu          the settings (password, paired phones, tunnel token), closed to everybody else
#   /var/log/strcu          what the service did
#
# STRCU_KEY=strcudev does the same for a development build, which runs beside the installed StrCu.

set -euo pipefail
umask 022
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

key=${STRCU_KEY:-strcu}
case $key in strcu | strcudev) ;; *) echo "STRCU_KEY: strcu or strcudev" >&2; exit 2 ;; esac
program=/usr/local/lib/$key
link=/usr/local/bin/$key
settings=/var/lib/$key
logs=/var/log/$key
unit=/etc/systemd/system/$key.service

say() {
    case ${LC_ALL:-${LC_MESSAGES:-${LANG:-}}} in tr*) echo "$2" ;; *) echo "$1" ;; esac
}

fail() {
    say "$1" "$2" >&2
    exit 1
}

has_account() {
    getent passwd "$key" >/dev/null
}

make_account() {
    if has_account; then
        # A person's account of that name is not StrCu's to use
        [ "$(id -u "$key")" -lt 1000 ] || fail "There is already a user called $key." "$key adında bir kullanıcı zaten var."
        return
    fi
    useradd --system --user-group --no-create-home --home-dir "$settings" --shell "$(command -v nologin || echo /bin/false)" \
        --comment "StrCu" "$key"
}

write_unit() {
    cat >"$unit" <<UNIT
[Unit]
Description=StrCu: use this computer from a phone
After=dbus.service systemd-logind.service firewalld.service

[Service]
Type=exec
ExecStart=$program/strcu service
LogsDirectory=$key
Restart=on-failure
RestartSec=2
# Only the service is told to stop: it closes the panel, and the panel the tunnel
KillMode=mixed
TimeoutStopSec=15

[Install]
WantedBy=multi-user.target
UNIT
}

install_strcu() {
    local new=$1/strcu
    [ -f "$new" ] || fail "There is no strcu in $1." "$1 klasöründe strcu yok."
    command -v systemctl >/dev/null || fail "StrCu needs systemd." "StrCu için systemd gerekiyor."
    make_account
    mkdir -p "$program"
    # Beside the old one first: a program that is running cannot be written over, but it can be replaced
    install -m 755 "$new" "$program/strcu.new"
    if systemctl is-active --quiet "$key"; then systemctl stop "$key"; fi
    mv -f "$program/strcu.new" "$program/strcu"
    ln -sfn "$program/strcu" "$link"
    write_unit
    systemctl daemon-reload
    systemctl enable --quiet "$key"
    systemctl start "$key"
    say "StrCu is installed and running. Open it with: $key" "StrCu kuruldu ve çalışıyor. Açmak için: $key"
}

# StrCu opens its port in the firewall by itself, for networks marked as home (src/sys/linux/firewall.rs)
close_port() {
    command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1 || return 0
    local port
    for port in $(firewall-cmd --permanent --service="$key" --get-ports 2>/dev/null); do
        firewall-cmd --quiet --zone=home --remove-port="$port" 2>/dev/null || true
    done
    firewall-cmd --quiet --zone=home --remove-service="$key" 2>/dev/null || true
    firewall-cmd --quiet --permanent --zone=home --remove-service="$key" 2>/dev/null || true
    firewall-cmd --quiet --permanent --delete-service="$key" 2>/dev/null || true
}

uninstall_strcu() {
    systemctl disable --now --quiet "$key" 2>/dev/null || true
    rm -f "$unit" "$link"
    systemctl daemon-reload
    close_port
    rm -rf --one-file-system "$program" "$settings" "$logs"
    if has_account && [ "$(id -u "$key")" -lt 1000 ]; then userdel "$key"; fi
    say "StrCu is removed, with its settings." "StrCu ayarlarıyla birlikte kaldırıldı."
}

[ "$(id -u)" = 0 ] || fail "Run this with sudo." "Bunu sudo ile çalıştır."
case ${1:-} in
--from) install_strcu "$(realpath -- "${2:?--from <folder>}")" ;;
--uninstall) uninstall_strcu ;;
*) sed -n '2,/^$/s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
