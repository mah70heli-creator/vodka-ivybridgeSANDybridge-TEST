# Linux launcher backend

Windows and Linux ship a single Tauri desktop launcher. On Linux, the native `vodka-launcher` starts the Windows runtime through Proton or Wine. See the [Linux setup guide](../../linux/README.md) for dependencies and configuration.

Integration baseline 919fd69. Reviewed [dim-ghub's #1820](https://github.com/skuza-oss/vodka/pull/1820) at ec85a6cb56581c7d5021e5c4dcccc56f24df0ed5.

## Linux regression checklist

- Import only on acceptance. Preserve malformed and unknown original JSON. Fresh defaults are Series S, Full, frame generation off. Preserve both consoles, all modes and six inherited or pinned graphics choices, including exact fractional scale strings.
- Keep game, save, cache, FSR, Proton and Wine tool paths and separate prefixes. Blank means automatic. Scope inherited WINEPREFIX to the original runner. Reject aliases and overlapping state. Accept game file, directory or parent containing game/.
- Check setup runs setup --check then run --print-env using the same environment as Play. No provisioning or state writes. Compiler install requires separate SDK consent even without a game. Keep both digest gates and no overwrite.
- Use literal arguments and the same shell for umu and Wine. Preserve manual overrides, guest paths, mounts, DLL overrides, working directory, both output streams and exit status.
- Report progress and distinguish missing, invalid, zero, all skipped and partial summaries, failed checks, cache errors, unsupported mesh and deferred Fast pipelines. Legacy translation is explicit and never substitutes for Balanced.
- Keep exclusive operation ownership through cancellation. Preserve console history and separate private logs from redacted reports. Check log copying, close confirmation, import and setup prompts, path pickers and manual update guidance.
