#!/bin/bash
# StrCu installer for Linux: installs or updates StrCu on this computer as a systemd service.
#
#   curl -fsSL https://github.com/sakirsek/strcu/releases/latest/download/install.sh | bash
#
# It asks for your password once. StrCu's service runs as root, which is what lets the phone reach the lock screen and
# the sign-in screen. It is a small part: the panel itself runs under an account of its own, "strcu", that owns nothing
# but StrCu's settings, and your own apps, files and clipboard are handled as you.
#
#   /usr/local/lib/strcu    the program and a copy of this script, with a link to the program in /usr/local/bin
#   /var/lib/strcu          the settings (password, paired phones, tunnel token), closed to everybody else
#   /var/log/strcu          what the service did
#
# Running it again updates StrCu: the service is stopped, the program replaced, the service started again. Settings stay.
#
# Uninstall removes the service, the program, its settings, its account, the way through the firewall and the entry in the
# app menu. The Cloudflare side (tunnel, Access) stays. StrCu's own settings do the same with the copy kept beside the
# program.
#
#   curl -fsSL https://github.com/sakirsek/strcu/releases/latest/download/install.sh | bash -s -- --uninstall
#
# Options: --yes uninstalls without asking; --no-start does not open StrCu's window afterwards; --from <folder> installs
# strcu-linux-x86_64 and strcu-linux-x86_64.sha256 from a folder instead of the latest release; --lang tr says it all in
# Turkish; --pause waits for Enter at the end.
#
# STRCU_KEY=strcudev does the same for a development build, which runs beside the installed StrCu.

set -euo pipefail
umask 022

repo=sakirsek/strcu
asset=strcu-linux-x86_64
latest=https://github.com/$repo/releases/latest/download

# Everything is in functions and the last line calls them, so a script that was cut short on its way does nothing
main() {
    uninstall='' yes='' start=1 from='' pause='' lang='' said='' system='' stopped=''
    key=${STRCU_KEY:-strcu}
    while [ $# -gt 0 ]; do
        case $1 in
        --uninstall) uninstall=1 ;;
        --yes) yes=1 ;;
        --no-start) start='' ;;
        --from) from=${2:?--from <folder>}; shift ;;
        --lang) lang=${2:?--lang <code>}; shift ;;
        --pause) pause=1 ;;
        # The script starts itself again as root for the half that needs it. These are how the two halves talk; they are
        # not for typing by hand. StrCu updating itself starts that half alone, and reads what it said from the file
        --system) system=1 ;;
        --key) key=${2:?--key <name>}; shift ;;
        --say-to) said=${2:?--say-to <file>}; shift ;;
        *) echo "install.sh: $1?" >&2; exit 2 ;;
        esac
        shift
    done
    case $key in
    strcu) name=StrCu ;;
    strcudev) name=StrCuDev ;;
    *) echo "install.sh: STRCU_KEY is strcu or strcudev" >&2; exit 2 ;;
    esac
    program=/usr/local/lib/$key
    link=/usr/local/bin/$key
    settings=/var/lib/$key
    logs=/var/log/$key
    unit=/etc/systemd/system/$key.service
    entry=/usr/local/share/applications/$key.desktop
    icon=/usr/local/share/icons/hicolor/scalable/apps/$key.svg
    [ -n "$lang" ] || lang=$(settings_language)
    [ -n "$lang" ] || lang=${LC_ALL:-${LC_MESSAGES:-${LANG:-en}}}

    if [ -n "$system" ]; then
        [ "$(id -u)" = 0 ] || fail "This half needs root." "Bu yarı root ister."
        export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
        if [ -n "$uninstall" ]; then uninstall_system; else install_system; fi
        return
    fi
    if [ -n "$pause" ]; then trap wait_for_enter EXIT; fi
    if [ -n "$uninstall" ]; then uninstall_all; else install_all; fi
}

# ---------- saying things ----------

# The language StrCu was set to; only root may look
settings_language() {
    # The folder is the panel's own: a link or a pipe there is nothing for root to read
    if [ -L "$settings/config.json" ] || ! [ -f "$settings/config.json" ]; then return; fi
    sed -n 's/^.*"language": *"\([a-z]*\)".*$/\1/p' "$settings/config.json" 2>/dev/null | head -n 1 || true
}

pick() {
    case $lang in tr*) printf '%s' "$2" ;; *) printf '%s' "$1" ;; esac
}

# Color, then the text in both languages. StrCu updating itself reads the lines from a file ("Color<tab>text")
tell() {
    local color=$1 text code=''
    text=$(pick "$2" "$3")
    [ -z "$said" ] || printf '%s\t%s\n' "$color" "$text" >>"$said"
    if [ -t 1 ]; then
        case $color in Green) code='32' ;; Yellow) code='33' ;; Red) code='31' ;; esac
    fi
    if [ -n "$code" ]; then printf '\033[%sm%s\033[0m\n' "$code" "$text"; else printf '%s\n' "$text"; fi
}

say() {
    tell Gray "$1" "$2"
}

fail() {
    tell Red "Failed: $1" "Olmadı: $2" >&2
    exit 1
}

wait_for_enter() {
    pick 'Press Enter to close ' "Kapatmak için Enter'a bas "
    read -r _ </dev/tty || true
}

# ---------- the half that is the person's own ----------

install_all() {
    [ "$(uname -s)-$(uname -m)" = Linux-x86_64 ] ||
        fail "StrCu for Linux is built for x86-64 computers." "Linux için StrCu x86-64 bilgisayarlar için derleniyor."
    [ -d /run/systemd/system ] || fail "StrCu needs systemd." "StrCu için systemd gerekiyor."
    command -v kwin_wayland >/dev/null ||
        fail "StrCu for Linux works with KDE Plasma on Wayland, which is not on this computer." \
            "Linux için StrCu, Wayland üzerinde KDE Plasma ile çalışır; bu bilgisayarda yok."

    work=$(mktemp -d)
    trap 'rm -rf -- "$work"; [ -z "$pause" ] || wait_for_enter' EXIT
    if [ -n "$from" ]; then
        cp -- "$from/$asset" "$from/$asset.sha256" "$work/"
    else
        say "Downloading StrCu from github.com/$repo ..." "StrCu github.com/$repo adresinden indiriliyor..."
        get "$asset"
        get "$asset.sha256"
    fi
    get_self
    matches "$work/$asset" "$work/$asset.sha256" || fail_mismatch
    # Whether it runs here at all is better known before anything is changed
    chmod 755 "$work/$asset"
    local why
    if ! why=$("$work/$asset" --version 2>&1); then
        fail "StrCu does not run on this computer: ${why%%$'\n'*}" "StrCu bu bilgisayarda çalışmıyor: ${why%%$'\n'*}"
    fi

    as_root --from "$work"
    if [ -z "$start" ] || [ "$(id -u)" = 0 ] || ! { : >/dev/tty; } 2>/dev/null; then
        say "Open StrCu from the app menu, or in a terminal with: $key" \
            "StrCu'yu uygulama menüsünden ya da terminalde şununla aç: $key"
        return
    fi
    # The window is only a window onto the service, which is already running
    "$link" </dev/tty || true
}

uninstall_all() {
    if ! [ -e "$program" ] && ! [ -e "$unit" ]; then
        say "$name is not installed." "$name kurulu değil."
        return
    fi
    tell Yellow "This removes $name completely:" "Bu, $name'yu tamamen kaldırır:"
    say "  the $key service and $program" "  $key servisi ve $program"
    say "  $settings (all settings: password, paired phones, fingerprints, tunnel token)" \
        "  $settings (tüm ayarlar: parola, eşleşmiş telefonlar, parmak izleri, tünel jetonu)"
    say "  $logs, the $key account, the way through the firewall and the app menu entry" \
        "  $logs, $key hesabı, güvenlik duvarı izni ve uygulama menüsündeki kayıt"
    say "  The tunnel and Access in Cloudflare stay; remove them in the dashboard if you like." \
        "  Cloudflare'daki tünel ve Access kalır; istersen panelden kaldır."
    if [ -z "$yes" ]; then
        local answer=''
        pick 'Remove? [y/N] ' 'Kaldırılsın mı? [e/H] '
        read -r answer </dev/tty || true
        case $answer in y | Y | yes | e | E | evet) ;; *) say "Nothing was removed." "Hiçbir şey kaldırılmadı."; return ;; esac
    fi
    work=$(mktemp -d)
    trap 'rm -rf -- "$work"; [ -z "$pause" ] || wait_for_enter' EXIT
    get_self
    as_root --uninstall
    tell Green "$name was removed." "$name kaldırıldı."
}

get() {
    if command -v curl >/dev/null; then
        curl -fsSL --proto '=https' -o "$work/$1" "$latest/$1"
    elif command -v wget >/dev/null; then
        wget -q --https-only -O "$work/$1" "$latest/$1"
    else
        fail "curl or wget is needed for the download." "İndirmek için curl ya da wget gerekiyor."
    fi || fail "$1 could not be downloaded." "$1 indirilemedi."
}

# This script as a file, to run as root. One that came through a pipe has none, and is fetched again
get_self() {
    local me=${BASH_SOURCE[0]:-}
    if [ -f "$me" ] && whole "$me"; then
        cp -- "$me" "$work/install.sh"
    else
        get install.sh
        whole "$work/install.sh" || fail "The installer did not arrive whole; nothing was changed." \
            "Kurucu eksik indi; hiçbir şey değiştirilmedi."
    fi
}

# Whole, or a piece of something else? The mark is the very last line of the file; written in two halves here, so that the
# only whole one is that line itself
whole() {
    grep -q '^install_system()' "$1" && [ "$(tail -n 1 "$1")" = "# STRCU-INSTALLER""-END" ]
}

# Starts this script again as root for the half below
as_root() {
    local run=(bash "$work/install.sh" --system --key "$key" --lang "$lang" "$@") with='' ways='sudo doas pkexec'
    if [ "$(id -u)" != 0 ]; then
        # Without a terminal only pkexec can ask: it opens a window of its own
        { : </dev/tty; } 2>/dev/null || ways=pkexec
        say "StrCu runs as a service, so your password is asked for once..." \
            "StrCu bir servis olarak çalışır; bu yüzden parolan bir kez soruluyor..."
        for with in $ways ''; do
            [ -n "$with" ] || break
            command -v "$with" >/dev/null || continue
            # There may be a sudo that this person is not allowed to use, as on Debian with a password for root
            [ "$with" != sudo ] || sudo -n true 2>/dev/null || sudo -v || continue
            break
        done
        [ -n "$with" ] || fail "Neither sudo nor pkexec works here; run this as root." \
            "Burada ne sudo ne pkexec çalışıyor; bunu root olarak çalıştır."
        run=("$with" "${run[@]}")
    fi
    "${run[@]}" </dev/null || exit 1
}

# ---------- the half that needs root ----------

# One at a time: an update asked for on the phone and this script in a terminal work with the same files
alone() {
    exec 9>"/run/$key-install.lock"
    flock -n 9 || fail "StrCu is being installed already; try again in a moment." \
        "StrCu zaten kuruluyor; birazdan yeniden dene."
}

matches() {
    local want have
    read -r want _ <"$2" || true
    have=$(sha256sum -- "$1")
    [ ${#want} = 64 ] && [ "${have%% *}" = "${want,,}" ]
}

fail_mismatch() {
    fail "The download does not match its SHA-256 checksum; nothing was changed." \
        "İndirilen dosya SHA-256 özetiyle tutmuyor; hiçbir şey değiştirilmedi."
}

install_system() {
    [ -n "$from" ] || fail "--from is missing" "--from eksik"
    local update='' version
    alone
    [ ! -e "$program/strcu" ] || update=1
    make_account
    mkdir -p "$program"
    # What runs is this copy, checked where only root can change it: the folder it came from may be anybody's
    rm -f "$program/strcu.new"
    trap undo EXIT
    install -m 755 "$from/$asset" "$program/strcu.new"
    matches "$program/strcu.new" "$from/$asset.sha256" || fail_mismatch
    if command -v selinuxenabled >/dev/null && selinuxenabled; then
        # The type programs have; under /usr/local/lib a file is taken for a library
        chcon -t bin_t "$program/strcu.new" || true
    fi
    version=$("$program/strcu.new" --version) || fail "The new StrCu does not run here." "Yeni StrCu burada çalışmıyor."
    tell Green "$name ${version#strcu }, SHA-256 verified." "$name ${version#strcu }, SHA-256 doğrulandı."

    # On the disk before it takes the other's place, in case the power goes
    sync "$program/strcu.new"
    [ -z "$update" ] || ln -f "$program/strcu" "$program/strcu.old"
    # A program that is running cannot be written over, but it can be replaced. Whatever fails from here on, `undo` puts the
    # StrCu that was there back and starts it again
    if systemctl is-active --quiet "$key"; then
        say "Stopping the running StrCu..." "Çalışan StrCu durduruluyor..."
        stopped=1
        systemctl stop "$key"
    fi
    mv -f "$program/strcu.new" "$program/strcu"
    install -m 755 "$0" "$program/install.sh"
    mkdir -p "${link%/*}"
    ln -sfn "$program/strcu" "$link"
    write_unit
    write_entry
    systemctl daemon-reload
    systemctl enable --quiet "$key"
    systemctl start "$key"
    # Started is one thing, staying up another
    sleep 1
    if ! systemctl is-active --quiet "$key"; then
        [ -n "$update" ] ||
            fail "StrCu was installed but does not stay up; journalctl -u $key says why." \
                "StrCu kuruldu ama ayakta kalmıyor; nedenini journalctl -u $key söyler."
        systemctl stop "$key" || true
        systemctl reset-failed "$key" 2>/dev/null || true
        stopped=1
        fail "The new StrCu does not stay up, so the one before is back; journalctl -u $key says why." \
            "Yeni StrCu ayakta kalmıyor; bu yüzden önceki geri kondu. Nedenini journalctl -u $key söyler."
    fi
    stopped=''
    rm -f "$program/strcu.old"
    if [ -n "$update" ]; then
        tell Green "Updated: $program" "Güncellendi: $program"
        return
    fi
    tell Green "Installed: $program" "Kuruldu: $program"
    say "  settings: $settings" "  ayarlar: $settings"
    say "  starts with the computer as a service, before anyone signs in" \
        "  bilgisayarla birlikte, kimse giriş yapmadan önce servis olarak başlıyor"
    say "  uninstall: StrCu's own settings, or $program/install.sh --uninstall" \
        "  kaldırmak için: StrCu'nun ayarları ya da $program/install.sh --uninstall"
}

undo() {
    rm -f "$program/strcu.new"
    if [ -e "$program/strcu.old" ]; then
        mv -f "$program/strcu.old" "$program/strcu" || true
    fi
    [ -z "$stopped" ] || systemctl start "$key" || true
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
Description=StrCu: use this computer from a phone, a tablet or another computer
Documentation=https://github.com/$repo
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

# StrCu in the app menu. KWin before 6.8 also goes by this entry: a program gets the picture of the screen, the list of
# windows and the mouse only if its entry asks for them, and it is known by the path in Exec
write_entry() {
    mkdir -p "${entry%/*}" "${icon%/*}"
    cat >"$icon" <<'ICON'
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256">
  <rect width="256" height="256" rx="56" fill="#171A1E"/>
  <rect x="40" y="56" width="144" height="112" rx="12" fill="none" stroke="#C9CED6" stroke-width="16"/>
  <rect x="136" y="88" width="96" height="144" rx="24" fill="#F5A524" stroke="#171A1E" stroke-width="16"/>
</svg>
ICON
    cat >"$entry" <<ENTRY
[Desktop Entry]
Type=Application
Name=$name
Comment=Use this computer from a phone, a tablet or another computer
Comment[tr]=Bu bilgisayarı telefondan, tabletten ya da başka bir bilgisayardan kullan
Exec=$program/strcu
Icon=$key
Terminal=true
Categories=Network;RemoteAccess;
X-KDE-Wayland-Interfaces=zkde_screencast_unstable_v1,org_kde_plasma_window_management,org_kde_kwin_fake_input
ENTRY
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

uninstall_system() {
    alone
    systemctl disable --now --quiet "$key" 2>/dev/null || true
    rm -f "$unit" "$link" "$entry" "$icon"
    systemctl daemon-reload
    close_port
    rm -rf --one-file-system "$program" "$settings" "$logs"
    rm -f "/run/$key-install.lock"
    if has_account && [ "$(id -u "$key")" -lt 1000 ]; then userdel "$key"; fi
    say "The service, the program and the settings were removed." "Servis, program ve ayarlar kaldırıldı."
}

main "$@"; exit
# STRCU-INSTALLER-END
