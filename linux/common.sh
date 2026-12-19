#!/usr/bin/env bash
# Shared by run.sh and setup.sh. Adapted from XiRIseven's #204 and LarpCity.
# shellcheck shell=bash

die() { printf 'VODKA: %s\n' "$*" >&2; exit 1; }

linux_path() {
    local path
    [[ $1 != *$'\r'* && $1 != *$'\n'* ]] || die 'Wine paths cannot contain newlines.'
    # Check trailing newlines in symlink targets before command substitution.
    IFS= read -r -d '' path < <(realpath -mz -- "$1") || return 1
    [[ $path != *:* && $path != *\\* && $path != *$'\n'* && $path != *$'\r'* ]] ||
        die "Wine paths cannot contain colons, backslashes or newlines: $1"
    printf '%s\n' "$path"
}

wine_path() {
    printf 'Z:%s\n' "${1//\//\\}"
}

state_path() {
    local path parent
    [[ $1 == /* ]] || die "Use an absolute Linux path for $1"
    path=$(linux_path "$1") || return 1
    [[ $path != / ]] || die 'Use a dedicated directory, not /.'
    parent=$path
    while [[ -n $parent ]]; do
        [[ ! -f $parent/.larp-root ]] || die "Keep saves, prefix and caches outside the checkout: $path"
        parent=${parent%/*}
    done
    printf '%s\n' "$path"
}

layout() {
    local target candidate
    root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
    if [[ -f $root/vodka.exe ]]; then
        bin=$root
        shaders=$root/shader-replace
    else
        target=${CARGO_TARGET_DIR:-target}
        [[ $target == /* ]] || target=$root/$target
        bin=$target/x86_64-pc-windows-msvc/release
        shaders=$root/target/shader-replace
    fi
    bin=$(linux_path "$bin")
    if [[ -n ${LARP_SHADER_REPLACE:-} ]]; then
        [[ $LARP_SHADER_REPLACE == /* ]] || die 'Use an absolute Linux path for shader replacements.'
        shaders=$LARP_SHADER_REPLACE
    fi
    shaders=$(linux_path "$shaders")
    [[ -f $bin/vodka.exe && -r $bin/vodka.exe ]] ||
        die "Missing $bin/vodka.exe. Extract the complete portable ZIP or build with bash linux/build.sh."
    if [[ -n ${VODKA_EXPECTED_CORE:-} ]]; then
        [[ $bin/vodka.exe == "$VODKA_EXPECTED_CORE" && ! -L $bin/vodka.exe ]] ||
            die 'The selected runtime changed. Check the installation.'
    fi
    compiler=$bin/d3dcompiler_47.dll
    for candidate in "$bin"/[dD]3[dD][cC][oO][mM][pP][iI][lL][eE][rR]_47.[dD][lL][lL]; do
        [[ -e $candidate || -L $candidate ]] || continue
        [[ ! -e $compiler || $compiler -ef $candidate ]] ||
            die "Multiple copies of d3dcompiler_47.dll in $bin. Use a clean VODKA folder."
        compiler=$candidate
    done
    compiler_sha=3e56c1a0867aa04cbca948b3664fcac5d51275865cd044a45a3fd6ce636ee914
}

matches_hash() {
    local digest
    [[ -f $1 && -r $1 ]] || return 1
    digest=$(sha256sum < "$1") || return 1
    [[ ${digest%% *} == "$2" ]]
}

# HadesX23 (VODKA #1103) recommends GE-Proton 11-16 or newer. Compare
# versions across all Steam installs before choosing a fallback.
find_proton() {
    local steam candidate name major minor best_major=-1 best_minor=-1
    local best='' experimental='' unversioned=''
    if [[ -n ${PROTONPATH:-} ]]; then
        [[ -f $PROTONPATH/proton && -x $PROTONPATH/proton ]] ||
            die "PROTONPATH must name an installed Proton directory containing executable proton: $PROTONPATH"
        linux_path "$PROTONPATH"
        return
    fi
    for steam in "$HOME/.local/share/Steam" "$HOME/.steam/root" \
        "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam" "/usr/share/steam"; do
        for candidate in "$steam"/compatibilitytools.d/GE-Proton*; do
            [[ -f $candidate/proton && -x $candidate/proton ]] || continue
            name=${candidate##*/}
            if [[ $name =~ ^GE-Proton([0-9]+)-([0-9]+)($|[-.]) ]]; then
                major=$((10#${BASH_REMATCH[1]}))
                minor=$((10#${BASH_REMATCH[2]}))
                if ((major > best_major || (major == best_major && minor > best_minor))); then
                    best=$candidate
                    best_major=$major
                    best_minor=$minor
                fi
            elif [[ -z $unversioned ]]; then
                unversioned=$candidate
            fi
        done
        candidate="$steam/steamapps/common/Proton - Experimental"
        if [[ -z $experimental && -f $candidate/proton && -x $candidate/proton ]]; then
            experimental=$candidate
        fi
    done
    if ((best_major > 11 || (best_major == 11 && best_minor >= 16))); then
        linux_path "$best"
    elif [[ -n $experimental ]]; then
        linux_path "$experimental"
    elif [[ -n $best || -n $unversioned ]]; then
        candidate=${best:-$unversioned}
        printf 'VODKA: Using %s. Prefer GE-Proton 11-16 or later, or Proton Experimental.\n' "${candidate##*/}" >&2
        linux_path "$candidate"
    else
        die 'Install GE-Proton or Proton Experimental and set PROTONPATH to its directory.'
    fi
}

# An x86 DLL in the 64-bit search path can have the expected name. Verify
# the DOS header, PE signature, AMD64 machine and PE32+ optional header.
is_x64_pe() {
    local pe
    [[ $(od -An -tx1 -N2 -- "$1" | tr -d '[:space:]') == 4d5a ]] || return 1
    pe=$(od -An -tu4 -j60 -N4 -- "$1" | tr -d '[:space:]') || return 1
    [[ $pe =~ ^[0-9]+$ && $pe -ge 64 ]] || return 1
    [[ $(od -An -tx1 -j"$pe" -N6 -- "$1" | tr -d '[:space:]') == 504500006486 &&
       $(od -An -tx1 -j"$((pe + 24))" -N2 -- "$1" | tr -d '[:space:]') == 0b02 ]]
}

# Plain Wine also ships DLLs with these filenames. Detect the builtin marker
# in the DOS stub so an unconfigured Wine prefix fails with a useful message.
check_wine_dll() {
    local dll=$bin/$1.dll
    [[ -f $dll ]] || dll=$WINEPREFIX/drive_c/windows/system32/$1.dll
    if [[ ! -f $dll || ! -s $dll || ! -r $dll ]] || ! is_x64_pe "$dll" 2>/dev/null ||
        dd if="$dll" bs=16 skip=4 count=1 status=none | LC_ALL=C grep -aqFx 'Wine builtin DLL'; then
        die "Missing native $1.dll. Configure x64 vkd3d-proton (D3D12) and DXVK (DXGI) in $WINEPREFIX or beside vodka.exe."
    fi
}

runner_paths() {
    local base
    [[ ${HOME:-} == /* ]] || die 'Set HOME to an absolute Linux path.'
    [[ ${XDG_DATA_HOME:-} == /* ]] || XDG_DATA_HOME=$HOME/.local/share
    [[ ${XDG_CACHE_HOME:-} == /* ]] || XDG_CACHE_HOME=$HOME/.cache
    base=$XDG_DATA_HOME/vodka
    data=$(state_path "${LARP_LINUX_DATA:-${LARP_DATA_DIR:-$base/data}}")
    cache=$(state_path "${LARP_LINUX_CACHE:-${LARP_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/vodka}}")
    runner=${VODKA_RUNNER:-proton}
    WINEPREFIX=$(state_path "${WINEPREFIX:-$base/$runner}")
    export WINEPREFIX
    [[ $data/ != "$cache/"* && $cache/ != "$data/"* ]] ||
        die 'Choose separate directories for saves and cache.'
    [[ $WINEPREFIX/ != "$cache/"* && $WINEPREFIX/ != "$data/"* &&
       $cache/ != "$WINEPREFIX/"* && $data/ != "$WINEPREFIX/"* ]] ||
        die 'Keep the Wine prefix separate from saves and cache.'
    case $runner in
        proton)
            [[ -z ${PROTONPATH:-} || $PROTONPATH == /* ]] || die 'Use an absolute Linux path for PROTONPATH.'
            PROTONPATH=$(find_proton)
            export PROTONPATH GAMEID=${GAMEID:-umu-default}
            command_path=$(type -P umu-run) || die 'Install umu-launcher to provide umu-run.'
            ;;
        wine)
            [[ ${WINE:-} != */* || $WINE == /* ]] || die 'Use an absolute Linux path for WINE.'
            [[ ${WINE:-} != *$'\n'* && ${WINE:-} != *$'\r'* ]] || die 'Invalid Wine path.'
            command_path=$(type -P "${WINE:-wine}") || die 'Install Wine or set WINE to its executable.'
            [[ -d $WINEPREFIX/drive_c && $WINEPREFIX/dosdevices/z: -ef / ]] ||
                die 'Select an initialized 64-bit Wine prefix with a Z: mapping to / using WINEPREFIX.'
            check_wine_dll d3d12
            check_wine_dll d3d12core
            check_wine_dll dxgi
            ;;
        *) die 'VODKA_RUNNER must be proton or wine.' ;;
    esac
    command_path=$(realpath -s -- "$command_path")
}

preflight() {
    local dxil
    layout
    [[ $(uname -m) == x86_64 ]] || die 'The portable build requires x86-64 Linux.'
    if [[ -r /proc/cpuinfo ]] && ! grep -qw avx2 /proc/cpuinfo; then
        die 'The portable build requires an x86-64-v3 processor with AVX2.'
    fi
    for dxil in "$shaders"/*.dxil; do
        [[ -f $dxil && -s $dxil ]] || die "Missing or empty compiled shaders in $shaders. Extract the full ZIP."
    done
    runner_paths
    if ! matches_hash "$compiler" "$compiler_sha"; then
        [[ ! -e $compiler && ! -L $compiler ]] || die "Unexpected compiler at $compiler. Use a clean VODKA folder."
        matches_hash "$WINEPREFIX/drive_c/windows/system32/d3dcompiler_47.dll" "$compiler_sha" ||
            matches_hash "$WINEPREFIX/pfx/drive_c/windows/system32/d3dcompiler_47.dll" "$compiler_sha" ||
            die 'Missing Microsoft shader compiler. Run bash linux/setup.sh --install-compiler.'
    fi
}

# Make non-home drives visible inside the Steam runtime container.
expose_paths() {
    local path
    for path in "$@"; do
        case $path in
            /run/media/*) ;; # Removable game libraries, including Steam Deck microSD
            /|/home/*|/usr/*|/run/*|/tmp/*|/nix/*|/etc/*|/dev/*|/sys/*|/proc/*) continue ;;
        esac
        case ":${PRESSURE_VESSEL_FILESYSTEMS_RW:-}:" in *":$path:"*) continue ;; esac
        export PRESSURE_VESSEL_FILESYSTEMS_RW="${PRESSURE_VESSEL_FILESYSTEMS_RW:+$PRESSURE_VESSEL_FILESYSTEMS_RW:}$path"
    done
}
