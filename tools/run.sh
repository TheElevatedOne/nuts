#!/usr/bin/env bash
# Test rig. Runs Venineth with the freshly built mod without touching the installed game, the real Proton prefix, the
# real save or the desktop: the game gets a directory of links to the installed files, its own prefix with a copy of
# the save, and an offscreen gamescope. No Steam, no sound, no window.
#
#   tools/run.sh start [--config FILE] [--tour FILE] [--route FILE] [--label NAME] [--seconds N] [--until-done N]
#                      [--no-mod] [--no-pak] [--args "..."] [--env K=V]...
#   tools/run.sh stop                 stop the game this script started and keep its log under .rig/runs/
#   tools/run.sh pad "<route line>"   hold one controller state, e.g. pad "A" or pad "- 0 1" (stick forward)
#   tools/run.sh shot FILE.png        screenshot of the game
#   tools/run.sh status
#
# --seconds N stops the game after N seconds; --until-done N when the tour is over, or after N seconds.
set -euo pipefail

HERE=$(cd "$(dirname "$0")/.." && pwd)
RIG=${NUTS_RIG:-$HERE/.rig}
GAME=${GAME_DIR:-$HOME/.local/share/Steam/steamapps/common/Venineth}
REAL_PREFIX=${NUTS_PREFIX:-$HOME/.local/share/Steam/steamapps/compatdata/976500/pfx}
PROTON=${NUTS_PROTON:-$HOME/.local/share/Steam/compatibilitytools.d/GE-Proton11_11}
DLL=${NUTS_DLL:-$HERE/target/x86_64-pc-windows-gnu/release/nuts.dll}
EXE=Game-Win64-Shipping.exe
BIN=$RIG/game/Game/Binaries/Win64
PAKS=$RIG/game/Game/Content/Paks
APPDATA=drive_c/users/steamuser/AppData/Local/Game
WIDTH=${NUTS_WIDTH:-1920}
HEIGHT=${NUTS_HEIGHT:-1080}

die() { echo "run.sh: $*" >&2; exit 1; }

prepare_game() {
    mkdir -p "$BIN" "$PAKS"
    ln -sfn "$GAME/Engine" "$RIG/game/Engine"
    ln -sfn "$GAME/Game/Binaries/Win64/$EXE" "$BIN/$EXE"
    ln -sfn "$GAME/Game/Content/Paks/Game-WindowsNoEditor.pak" "$PAKS/Game-WindowsNoEditor.pak"
    rm -f "$PAKS"/*_P.pak
    if [ -z "$no_pak" ]; then
        local p
        for p in "$HERE"/work/*_P.pak; do if [ -f "$p" ]; then ln -sfn "$p" "$PAKS/${p##*/}"; fi; done
    fi
}

# The save and settings are copied from the real prefix once and put back before every run, so that each run
# starts from the same place and nothing a test run saves is kept.
prepare_prefix() {
    mkdir -p "$RIG/pfx"
    if [ ! -d "$RIG/snapshot" ]; then
        mkdir -p "$RIG/snapshot"
        cp -a "$REAL_PREFIX/$APPDATA/." "$RIG/snapshot/"
        rm -rf "$RIG/snapshot/Saved/Crashes" "$RIG/snapshot/Saved/Logs"
    fi
    # KEEP_SAVE=1: what the last run saved stays, for tests of saving itself.
    if [ -z "${KEEP_SAVE:-}" ] || [ ! -d "$RIG/pfx/$APPDATA" ]; then
        rm -rf "${RIG:?}/pfx/$APPDATA"
        mkdir -p "$RIG/pfx/$APPDATA"
        cp -a "$RIG/snapshot/." "$RIG/pfx/$APPDATA/"
    fi
    local ini=$RIG/pfx/$APPDATA/Saved/Config/WindowsNoEditor/GameUserSettings.ini
    if [ -f "$ini" ]; then
        sed -i -E \
            -e 's/^(FullscreenMode|LastConfirmedFullscreenMode|PreferredFullscreenMode)=.*/\1=2/' \
            -e "s/^(ResolutionSizeX|LastUserConfirmedResolutionSizeX|DesiredScreenWidth|LastUserConfirmedDesiredScreenWidth)=.*/\1=$WIDTH/" \
            -e "s/^(ResolutionSizeY|LastUserConfirmedResolutionSizeY|DesiredScreenHeight|LastUserConfirmedDesiredScreenHeight)=.*/\1=$HEIGHT/" \
            "$ini"
    fi
    # No start-up film.
    printf '\n[/Script/MoviePlayer.MoviePlayerSettings]\nbWaitForMoviesToComplete=False\nbMoviesAreSkippable=True\n!StartupMovies=ClearArray\n' \
        >> "$RIG/pfx/$APPDATA/Saved/Config/WindowsNoEditor/Game.ini"
}

start() {
    local config=$HERE/nuts.toml route= tour= label=run refresh=1000 seconds=0 until_done= no_mod= args=
    no_pak=
    local -a extra=()
    while [ $# -gt 0 ]; do
        case $1 in
            --config) config=$2; shift ;;
            --route) route=$2; shift ;;
            --tour) tour=$2; shift ;;
            --label) label=$2; shift ;;
            --seconds) seconds=$2; shift ;;
            --until-done) seconds=$2; until_done=1; shift ;;
            --no-mod) no_mod=1 ;;
            --no-pak) no_pak=1 ;;
            --args) args=$2; shift ;;
            --env) extra+=("$2"); shift ;;
            --refresh) refresh=$2; shift ;;
            *) die "unknown option $1" ;;
        esac
        shift
    done
    [ -f "$RIG/run.pid" ] && die "a run is active; tools/run.sh stop"
    [ -f "$DLL" ] || die "no DLL; make build"
    prepare_game
    prepare_prefix
    rm -f "$BIN"/dxgi.dll "$BIN"/nuts.* "$BIN"/*.dump
    if [ -z "$no_mod" ]; then
        cp "$DLL" "$BIN/dxgi.dll"
        cp "$config" "$BIN/nuts.toml"
        local f
        for f in "$HERE"/.tools/ffx/Kits/FidelityFX/signedbin/*.dll; do if [ -f "$f" ]; then ln -sfn "$f" "$BIN/${f##*/}"; fi; done
        if [ -d "$HERE/work/scene" ]; then ln -sfn "$HERE/work/scene" "$BIN/nuts"; fi
    fi
    printf '0 0 0 0 0 0 0\n' > "$RIG/pad.txt"
    rm -f "$RIG/sound-guard.txt"
    {
        echo '#!/usr/bin/env bash'
        echo "export WINEPREFIX='$RIG/pfx' GAMEID=0 STORE=none PROTONPATH='$PROTON' UMU_RUNTIME_UPDATE=0"
        # No Steam: the test must not show the account in the game or earn achievements.
        echo "export SteamAppId=0 SteamGameId=0"
        # Wine gets no sound driver, so the game has no sound device at all.
        echo "export WINEDLLOVERRIDES='dxgi=n,b;winepulse.drv=d;winealsa.drv=d;wineoss.drv=d'"
        echo "export NUTS_FAKE_PAD='Z:$RIG/pad.txt'"
        [ -n "$tour" ] && echo "export NUTS_TOUR='Z:$(realpath "$tour")'"
        local pair
        for pair in "${extra[@]}"; do echo "export ${pair%%=*}='${pair#*=}'"; done
        echo "cd '$BIN'"
        echo "exec umu-run '$BIN/$EXE' -windowed -ResX=$WIDTH -ResY=$HEIGHT $args"
    } > "$RIG/launch.sh"
    chmod +x "$RIG/launch.sh"

    echo "label=$label started=$(date +%Y%m%d-%H%M%S)" > "$RIG/run.info"
    setsid gamescope --backend headless -W "$WIDTH" -H "$HEIGHT" -w "$WIDTH" -h "$HEIGHT" -r "$refresh" -- \
        "$RIG/launch.sh" > "$RIG/gamescope.log" 2>&1 &
    echo $! > "$RIG/run.pid"
    command -v pactl > /dev/null && { guard_sound & }
    if [ -n "$route" ]; then
        setsid python3 "$HERE/tools/route.py" "$RIG/pad.txt" "$route" > /dev/null 2>&1 &
        echo $! > "$RIG/route.pid"
    fi
    if [ "$seconds" -gt 0 ]; then
        local i
        for ((i = 0; i < seconds; i++)); do
            sleep 1
            [ -f "$RIG/run.pid" ] || break
            if [ -n "$until_done" ] && grep -qE '^tour: (done|.*didn.t open)' "$BIN/nuts.log" 2>/dev/null; then sleep 1; break; fi
            if [ "$i" -gt 45 ] && ! game_pid > /dev/null; then echo "run.sh: the game is gone"; break; fi
        done
        stop
    fi
}

# Stops the run if the game makes sound after all: the tests run while the computer is in use.
guard_sound() {
    local i
    for i in $(seq 1 120); do
        sleep 1
        [ -f "$RIG/run.pid" ] || return 0
        if ! python3 -c '
import json, subprocess, sys
for s in json.loads(subprocess.check_output(["pactl", "-f", "json", "list", "sink-inputs"])):
    p = s.get("properties", {})
    if "Game-Win64" in p.get("application.name", "") or "Game-Win64" in p.get("application.process.binary", ""):
        sys.exit(1)
'; then
            echo "sound guard: the game has a sound stream, run stopped" > "$RIG/sound-guard.txt"
            stop > /dev/null
            return 1
        fi
    done
}

stop() {
    if [ -f "$RIG/route.pid" ]; then
        kill "$(cat "$RIG/route.pid")" 2>/dev/null || true
        rm -f "$RIG/route.pid"
    fi
    # Only this prefix's processes.
    WINEPREFIX=$RIG/pfx "$PROTON/files/bin/wineserver" -k 2>/dev/null || true
    local pid
    pid=$(cat "$RIG/run.pid" 2>/dev/null || true)
    if [ -n "$pid" ]; then
        sleep 2
        kill -- "-$pid" 2>/dev/null || kill "$pid" 2>/dev/null || true
    fi
    rm -f "$RIG/run.pid"
    if [ -f "$RIG/run.info" ] && [ -f "$BIN/nuts.log" ]; then
        # shellcheck disable=SC1091
        local label started
        eval "$(tr ' ' '\n' < "$RIG/run.info" | grep -E '^(label|started)=[A-Za-z0-9._-]*$')"
        local out=$RIG/runs/$started-$label f
        mkdir -p "$out"
        for f in "$BIN"/nuts.*; do if [ -f "$f" ]; then cp "$f" "$out/"; fi; done
        for f in "$BIN"/*.dump; do if [ -f "$f" ]; then mv "$f" "$out/"; fi; done
        ln -sfn "$out" "$RIG/last"
        echo "$out"
    fi
}

# Whether a process belongs to this rig; its environment is left in $environ.
ours() {
    environ=$'\n'$(tr '\0' '\n' < "/proc/$1/environ" 2>/dev/null) || return 1
    [[ $environ == *$'\n'"WINEPREFIX=$RIG/pfx"* ]]
}

# The game's own process among those of the rig (the launcher's command lines name the exe too).
game_pid() {
    local p
    for p in $(pgrep -f "Game-Win64-Shipping.exe"); do
        if [ "$(cat "/proc/$p/comm" 2>/dev/null)" = Game-Win64-Ship ] && ours "$p"; then echo "$p"; return 0; fi
    done
    return 1
}

# The gamescope of this run: another hidden game on this computer has one of its own.
display() {
    local p
    for p in $(pgrep -f "Game-Win64-Shipping.exe"); do
        if ours "$p" && [[ $environ =~ $'\n'GAMESCOPE_WAYLAND_DISPLAY=(gamescope-[0-9]+) ]]; then echo "${BASH_REMATCH[1]}"; return 0; fi
    done
    return 1
}

case ${1:-help} in
    start) shift; start "$@" ;;
    stop) stop ;;
    pid) game_pid ;;
    pad)
        python3 -c 'import sys; sys.path.insert(0, sys.argv[1]); import route; route.write(sys.argv[2], route.state(sys.argv[3].split()))' \
            "$HERE/tools" "$RIG/pad.txt" "$2" ;;
    shot)
        [ -n "${2:-}" ] || die "shot FILE.png"
        screen=$(display) || die "no game is running"
        GAMESCOPE_WAYLAND_DISPLAY=$screen gamescopectl screenshot "$(realpath -m "$2")" ;;
    status)
        cat "$RIG/run.info" 2>/dev/null || echo "no run"
        game_pid || true
        tail -n 3 "$BIN/nuts.log" 2>/dev/null || true ;;
    *) sed -n '2,17p' "$0" ;;
esac
