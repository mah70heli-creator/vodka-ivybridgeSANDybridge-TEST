#!/usr/bin/env bash
# Cross-build the Windows CLI and shader replacements from a Linux checkout.
# Based on XiRIseven's #204 and LarpCity's Linux scripts.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

case ${1:-} in
    ''|--check-deps) ;;
    -h|--help) echo 'Usage: bash linux/build.sh [--check-deps]'; exit 0 ;;
    *) echo 'Usage: bash linux/build.sh [--check-deps]' >&2; exit 2 ;;
esac
[[ $# -le 1 ]] || { echo 'Pass only one build option.' >&2; exit 2; }
target=x86_64-pc-windows-msvc
channel=${RUSTUP_TOOLCHAIN:-$(sed -n 's/^channel = "\([^"]*\)".*/\1/p' rust-toolchain.toml)}
export RUSTUP_AUTO_INSTALL=0 RUSTUP_TOOLCHAIN="$channel"
for tool in rustup cargo cargo-xwin clang-cl llvm-lib lld-link "${DXC:-dxc}"; do
    if ! type -P "$tool" >/dev/null; then
        echo "Missing $tool. See the source build instructions in linux/README.md." >&2
        exit 1
    fi
done
# A compiler on PATH can still fail to load on an older distribution.
export DXC
DXC=$(realpath -- "$(type -P "${DXC:-dxc}")")
if ! "$DXC" --version >/dev/null; then
    echo 'Cannot run DXC. Choose a Linux build compatible with your glibc and set DXC to its executable.' >&2
    exit 1
fi
if ! rustup target list --installed --toolchain "$channel" | grep -Fx "$target" >/dev/null; then
    echo "Install the Rust target with: rustup toolchain install $channel --profile minimal --target $target" >&2
    exit 1
fi
if [[ ${1:-} == --check-deps ]]; then
    echo "Build tools found for Rust $channel ($target)."
    exit 0
fi

export RUSTFLAGS=${RUSTFLAGS:--C target-cpu=x86-64-v3}
cargo xwin build --locked --release --target "$target" -p larp
printf 'Built %s/%s/release/vodka.exe and target/shader-replace/\n' "${CARGO_TARGET_DIR:-target}" "$target"
