@echo off
rem Conservative VODKA profile for 8 GiB system RAM + RTX 3050 8 GiB.
rem Run from the VODKA install folder; inherited variables reach the game process.
set "LARP_HOST_RAM_FLOOR_MB=1024"
set "LARP_IN_WORLD_PIPELINE_WORKERS=2"
set "LARP_LAZY_PIPELINES=1"
set "LARP_KEEP_GRAPHICS_PIPELINES=base"
set "LARP_PRELOAD_NO_DEPTH=drawn"
start "" "%~dp0vodka-launcher.exe"
