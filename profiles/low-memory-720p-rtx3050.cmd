@echo off
rem Aggressive low-memory / low-render-resolution profile for VODKA on RTX 3050 8GB + 8GB system RAM.
rem Place beside vodka-launcher.exe and run this file.
rem 720p output + conservative pipeline/RAM policy; adjust resolution in launcher if desired.
set "LARP_RESOLUTION=1280x720"
set "LARP_HOST_RAM_FLOOR_MB=768"
set "LARP_IN_WORLD_PIPELINE_WORKERS=2"
set "LARP_LAZY_PIPELINES=1"
set "LARP_KEEP_GRAPHICS_PIPELINES=base"
set "LARP_PRELOAD_NO_DEPTH=drawn"
set "LARP_ASYNC_COMPUTE=0"
start "" "%~dp0vodka-launcher.exe"
