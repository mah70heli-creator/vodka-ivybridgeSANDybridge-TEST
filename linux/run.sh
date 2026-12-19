#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=linux/common.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"

mode=play
prepare_mode=
print_env=0
game=
game_dir=
while (($#)); do
    case $1 in
        --dry-run|--config|--prepare|--prepare-shaders|--translate)
            [[ $mode == play ]] || die 'Choose only one of --dry-run, --config or --prepare.'
            mode=${1#--}
            if [[ $mode == prepare ]]; then
                shift
                case ${1:-} in
                    full|balanced|fast) prepare_mode=$1 ;;
                    *) die '--prepare requires full, balanced or fast.' ;;
                esac
            fi ;;
        --print-env) print_env=1 ;;
        -h|--help)
            echo 'Usage: bash linux/run.sh [--print-env] [--dry-run] GAME_EXE_OR_DIR [-- vodka run options...]'
            echo '       bash linux/run.sh [--print-env] --prepare full|balanced|fast GAME_EXE_OR_DIR'
            echo '       bash linux/run.sh [--print-env] --config'
            echo '       bash linux/run.sh [--print-env] --prepare-shaders|--translate GAME_DIR [-- options...]'
            echo 'Preparation scans the game directory without starting gameplay.'
            echo 'Only --print-env skips Wine/Proton. --dry-run loads the title and stops after import binding.'
            exit 0 ;;
        --)
            [[ $mode != prepare ]] || die '--prepare takes no additional arguments.'
            shift; break ;;
        -*) die "Unknown option $1. Put vodka run options after --." ;;
        *) [[ -z $game ]] || die 'Pass one game path.'; game=$1 ;;
    esac
    shift
done

if [[ $mode == config ]]; then
    [[ -z $game && $# == 0 ]] || die '--config takes no game path or additional arguments.'
    args=(config)
else
    game=${game:-${LARP_GAME_EXE:-}}
    [[ -n $game ]] || die 'Pass the game executable or folder, or set LARP_GAME_EXE.'
    [[ $game != *$'\r'* && $game != *$'\n'* ]] || die 'Invalid game path.'
    if [[ $mode == prepare-shaders || $mode == translate ]]; then
        [[ $game == /* ]] || die 'Use an absolute Linux path for the game.'
    fi
    if [[ -d $game ]]; then
        [[ -f $game/game_scarlett_master.exe ]] || game=$game/game
        game=$game/game_scarlett_master.exe
    fi
    [[ -f $game && -r $game ]] || die "Game executable missing or unreadable: $game"
    [[ ${game,,} == *.exe ]] || die 'Choose the game executable (.exe) or its folder.'
    game=$(linux_path "$game")
    game_dir=$(dirname -- "$game")
    export LARP_GAME_DIR
    LARP_GAME_DIR=$(wine_path "$game_dir")
    if [[ $mode == prepare-shaders || $mode == translate ]]; then
        args=("$mode" "$LARP_GAME_DIR" "$@")
    elif [[ $mode == prepare ]]; then
        # Scan the same directory the Windows launcher uses, including archives
        # alongside the executable, even when passed a parent or the file itself.
        args=(prepare-shaders "$(wine_path "$game_dir")" --prepare-mode "$prepare_mode")
    else
        # Only the wrapper controls execution. The second separator belongs to
        # clap and everything beyond it is a literal argument for the title.
        for arg in "$@"; do
            [[ $arg != -- ]] || break
            [[ $arg != --execute && $arg != --execute=* ]] || die 'Do not forward --execute. Omit --dry-run to play.'
        done
        args=(run "$(wine_path "$game")")
        if [[ $mode == play ]]; then args+=(--execute); fi
        args+=("$@")
    fi
fi

preflight
export LARP_DATA_DIR LARP_CACHE_DIR LARP_SHADER_REPLACE
LARP_DATA_DIR=$(wine_path "$data")
LARP_CACHE_DIR=$(wine_path "$cache")
LARP_SHADER_REPLACE=$(wine_path "$shaders")
# Some Proton builds lose the Windows process's stderr. An explicitly
# empty override disables the extra log, including under Proton.
if [[ $runner == proton ]]; then
    export LARP_LOG_FILE=${LARP_LOG_FILE-"$cache/last-run.log"}
fi
# Check before linux_path resolves links. A redirected log must not
# truncate an unrelated file or block launch on a pipe.
if [[ ${LARP_LOG_FILE:-} == /* && ( -L $LARP_LOG_FILE || ( -e $LARP_LOG_FILE && ! -f $LARP_LOG_FILE ) ) ]]; then
    printf 'Skipping non-regular VODKA log: %s\n' "$LARP_LOG_FILE" >&2
    export LARP_LOG_FILE=
fi
if ((!print_env)) && [[ -n ${LARP_LOG_FILE:-} ]]; then
    printf 'VODKA log: %s\n' "$LARP_LOG_FILE" >&2
fi
# Match the desktop launcher's FSR search order for direct and legacy launches.
# An explicit override (including an empty value) always wins.
if [[ ! -v LARP_FSR_PATH ]]; then
    fsr_loader=amd_fidelityfx_loader_dx12.dll
    if [[ -f $bin/fsr/$fsr_loader ]]; then
        export LARP_FSR_PATH="$bin/fsr"
    elif [[ -n $game_dir && -f $game_dir/bin/fsr/$fsr_loader ]]; then
        export LARP_FSR_PATH="$game_dir/bin/fsr"
    fi
fi
# Explicit optional runtime folders, bindings and logs use Windows paths
# inside the CLI. Keep already translated Windows overrides intact.
extra_paths=()
for key in LARP_FSR_PATH LARP_DLSS_PATH LARP_DLSS_INT8_DIR LARP_STREAMLINE_DIR LARP_XESS_PATH LARP_SDL_PATH LARP_MODS_DIR LARP_MNK_BINDINGS LARP_MFG_UNLOCKER LARP_LOG_FILE; do
    value=${!key:-}
    [[ -n $value ]] || continue
    [[ $value != *$'\n'* && $value != *$'\r'* ]] || die "Invalid path for $key"
    case $value in
        [a-zA-Z]:[\\/]*|\\\\*) continue ;;
        /*) ;;
        *) die "Use an absolute Linux or Windows path for $key." ;;
    esac
    path=$(linux_path "$value")
    if [[ $key == LARP_MNK_BINDINGS || $key == LARP_MFG_UNLOCKER || $key == LARP_LOG_FILE ]]; then
        extra_paths+=("$(dirname -- "$path")")
    else
        extra_paths+=("$path")
    fi
    mapped=$(wine_path "$path")
    export "$key=$mapped"
done
export VKD3D_CONFIG=${VKD3D_CONFIG-pipeline_library_app_cache}
if [[ $runner == proton ]]; then
    export STEAM_COMPAT_INSTALL_PATH=${STEAM_COMPAT_INSTALL_PATH:-$bin}
    expose_paths "$bin" "$shaders" "$data" "$cache" "$WINEPREFIX" "${extra_paths[@]}"
    if [[ -n $game_dir ]]; then expose_paths "$game_dir"; fi
else
    export WINEDLLOVERRIDES="${WINEDLLOVERRIDES:+$WINEDLLOVERRIDES;}d3d12,d3d12core,dxgi=n"
fi
export WINEDLLOVERRIDES="${WINEDLLOVERRIDES:+$WINEDLLOVERRIDES;}d3dcompiler_47=n"
# Pass a Windows path to avoid GE-Proton routing the CLI via a GUI shim
# which loses stdout and the process exit status.
cmd=("$command_path" "$(wine_path "$bin/vodka.exe")" "${args[@]}")
if ((print_env)); then
    printf 'Runner=%s\nWINEPREFIX=%s\nLARP_DATA_DIR=%s\nLARP_CACHE_DIR=%s\nLARP_SHADER_REPLACE=%s\n' \
        "$runner" "$WINEPREFIX" "$LARP_DATA_DIR" "$LARP_CACHE_DIR" "$LARP_SHADER_REPLACE"
    if [[ $runner == proton ]]; then printf 'PROTONPATH=%s\n' "$PROTONPATH"; fi
    if [[ -n ${LARP_LOG_FILE:-} ]]; then printf 'LARP_LOG_FILE=%s\n' "$LARP_LOG_FILE"; fi
    if [[ -n ${LARP_FSR_PATH:-} ]]; then printf 'LARP_FSR_PATH=%s\n' "$LARP_FSR_PATH"; fi
    printf '%q ' "${cmd[@]}"
    printf '\n'
    exit 0
fi
mkdir -p -- "$data" "$cache" "$WINEPREFIX"
cd -- "$data"
exec "${cmd[@]}"
