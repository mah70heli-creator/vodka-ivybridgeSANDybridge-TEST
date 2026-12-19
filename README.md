# VODKA on Linux (experimental)

Use the Windows **portable ZIP** with [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) and Proton, or with a configured Wine prefix. The scripts launch the command-line runtime directly. They do not require WebView2 or the Windows installer. Direct3D 12 runs through [vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton). Skip the Windows Agility SDK download on Linux.

You need an x86-64-v3 CPU with AVX2, a current 64-bit Vulkan driver, a supported GPU and your own game files. Check `vulkaninfo --summary` for the hardware GPU before troubleshooting VODKA. A software renderer is unsuitable. The community reported gameplay on NVIDIA with GE-Proton 11-17 in [#204](https://github.com/skuza-oss/vodka/pull/204). That report covers an earlier build. Other drivers, GPUs and releases need testing.

## Quick start with Proton

1. Download `vodka-win64.zip` and `SHA256SUMS.txt` from the same release. Compare `sha256sum vodka-win64.zip` with the ZIP entry. Extract into a new, writable folder on a Linux filesystem, separate from the game. Open a terminal there.
2. Install Bash, coreutils, curl, cabextract and umu-launcher through your distribution or trusted upstream packages. Install a recent [GE-Proton](https://github.com/GloriousEggroll/proton-ge-custom) or Proton Experimental. The scripts look in common Steam locations. To pick a specific install, set `PROTONPATH` to its directory, for example `export PROTONPATH="$HOME/.local/share/Steam/steamapps/common/Proton - Experimental"`.
3. Review the Microsoft Windows SDK license for your use. To download its x64 shader compiler from Microsoft, run the first command below. It verifies the SHA-256 of both the cabinet and DLL, then places `d3dcompiler_47.dll` beside `vodka.exe`. It leaves existing files and links alone. Skip this step if the same verified compiler is already installed in your prefix.
4. Run the checks and substitute your game path below. The folder can contain `game_scarlett_master.exe` directly or in a `game/` subfolder. An explicit executable path also works.

```bash
bash linux/setup.sh --install-compiler
bash linux/setup.sh --check
bash linux/run.sh --config
bash linux/run.sh --dry-run "/path/to/title" -- --console series-s
bash linux/run.sh "/path/to/title" -- --console series-s
```

**Only the last command starts gameplay.** `setup.sh --check` checks local files and tools. `run.sh --print-env "/path/to/title"` previews the command. Both avoid starting a runner or creating state. `--config` starts the runtime to show paths. The first Proton invocation may initialize the prefix and let umu provision its Steam runtime. `--dry-run` loads the supplied image and binds imports without passing `--execute`. Use only trusted files and mods. Neither check confirms rendering.

## Existing Wine installation

Use a dedicated, initialized 64-bit prefix with the standard `Z:` mapping to `/`. Configure x64 **vkd3d-proton** (`d3d12.dll`, `d3d12core.dll`) and **[DXVK](https://github.com/doitsujin/dxvk)** (`dxgi.dll`) in the prefix's `drive_c/windows/system32`, or put the three trusted x64 DLLs next to `vodka.exe`. Wine's built-ins alone are insufficient. Do not mix the same prefix between plain Wine and Proton.

```bash
export VODKA_RUNNER=wine
export WINEPREFIX="$HOME/.local/share/vodka/wine"
# If needed, select an executable with export WINE=/absolute/path/to/wine
```

Then use the same setup and run commands above. The wrapper requests native D3D12 and DXGI for Wine and the native shader compiler for either runner. No prefix DLLs are overwritten by the wrapper.

## Graphics and optional libraries

The portable ZIP does not include the optional GPU runtimes. Auto uses DLSS where available, then FSR, then the game's own upscaler. For FSR, use a trusted matching pair of Windows x64 files named `amd_fidelityfx_loader_dx12.dll` and `amd_fidelityfx_upscaler_dx12.dll`. Point to their folder before starting the wrapper.

```bash
export LARP_FSR_PATH="$HOME/.local/share/vodka/fsr"
bash linux/run.sh --print-env "/path/to/title"
```

The preview shows the translated path. Check the runtime log for the actual upscaler. The wrapper also converts absolute Linux paths in `LARP_DLSS_PATH`, `LARP_STREAMLINE_DIR`, `LARP_XESS_PATH`, `LARP_SDL_PATH`, `LARP_MODS_DIR` and `LARP_MNK_BINDINGS`. The last names a file. The others name directories. Windows paths in these variables pass through unchanged.

The graphics driver must expose Shader Model 6.6 and enhanced barriers through vkd3d-proton. Steam Deck and other integrated GPUs are unverified. For a game on removable storage, use its full path under `/run/media/` and confirm the drive is mounted before launching.

## Paths, options and troubleshooting

- Saves default to `$XDG_DATA_HOME/vodka/data` (usually `~/.local/share/vodka/data`). The default prefix is a sibling named `proton` or `wine`. Cache defaults to `$XDG_CACHE_HOME/vodka` (usually `~/.cache/vodka`). Keep saves, prefix and cache separate and outside the source tree. Back up saves before changing builds or runners.
- Set `LARP_LINUX_DATA`, `LARP_LINUX_CACHE` and `WINEPREFIX` to absolute Linux directories to override these defaults. The wrapper also accepts absolute Linux paths in `LARP_DATA_DIR` and `LARP_CACHE_DIR`. It converts paths to Windows syntax before launching. Avoid colons and backslashes in Linux filenames.
- Set `LARP_GAME_EXE` to reuse a game path. Put runtime options after `--`. For example, `LARP_FRAME_RATE=60 bash linux/run.sh "$LARP_GAME_EXE" -- --console series-s`. Output and exit status go directly to your terminal. For logs, append `>>"$HOME/vodka.log" 2>&1`.
- For missing imports, check the complete ZIP and the chosen runner's x64 libraries. For shader errors, check the matching `shader-replace/` folder and verified compiler. Use a fresh folder if an existing DLL conflicts. An SDK cabinet warning about extra bytes at the end can occur during extraction. Both hashes must pass.
- If the log says `Load4` is missing on `RWByteAddressBuffer` while compiling `copies of positions`, check which shader compiler Wine loaded. Run `bash linux/setup.sh --check` from the extracted ZIP. If the compiler is missing, use `bash linux/setup.sh --install-compiler`, then launch through `linux/run.sh`. It requests the native compiler for that launch only. The expected x64 DLL SHA-256 is `3e56c1a0867aa04cbca948b3664fcac5d51275865cd044a45a3fd6ce636ee914`. With hardware ray tracing enabled and supported, look for `host ray tracing: on` in the startup log. See [the Proton report in #3](https://github.com/skuza-oss/vodka/issues/3).
- For a vkd3d-proton shader translation failure, try the experimental `LARP_LOOP_SHAPE=1` on a build that includes [#745](https://github.com/skuza-oss/vodka/pull/745). This changes shader translation and may rebuild caches. Unset it to restore the default. Include the runner, GPU, driver and terminal output when reporting a problem.

## Build from a source checkout

The source-only `linux/build.sh` cross-compiles the Windows CLI. It requires rustup, [cargo-xwin](https://github.com/rust-cross/cargo-xwin), LLVM (`clang-cl`, `llvm-lib`, `lld-link`) and the Linux [DirectX Shader Compiler](https://github.com/microsoft/DirectXShaderCompiler/releases) on PATH. Set `DXC` to the compiler executable if needed. On Ubuntu 22.04, DXC v1.8.2505.1 works with the system glibc. Review cargo-xwin's Microsoft license terms before building. It may download SDK and CRT files on first use.

```bash
bash linux/build.sh --check-deps
bash linux/build.sh
```

The dependency check reports the required Rust toolchain and target if missing. The executable goes to `target/x86_64-pc-windows-msvc/release/vodka.exe`. Keep the same `CARGO_TARGET_DIR` if you override the Cargo output path. The build always puts compiled shaders in `target/shader-replace/`. Run the same setup and launch commands from the checkout root. Run `bash linux/tests/launcher.sh` for offline wrapper tests.

Thanks to [XiRIseven](https://github.com/skuza-oss/vodka/pull/204) for the Proton launch flow, compiler source, Opus cross-build fixes and NVIDIA testing, [LarpCity](https://github.com/larpcity/larp) for the original Linux scripts, portastorta for independent build testing and theolindqvistcode for the Wine GPU and shader investigations ([#745](https://github.com/skuza-oss/vodka/pull/745), [#746](https://github.com/skuza-oss/vodka/pull/746)).
