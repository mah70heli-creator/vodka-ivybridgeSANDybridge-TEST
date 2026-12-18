@echo off
rem FPS-focused VODKA profile for 8 GiB system RAM + RTX 3050 8 GiB.
rem Put this file beside vodka-launcher.exe and run it for the game session.
rem Offloads queue submission so the title thread can get back to frame work sooner.
rem Replays the prior pipeline list to warm the disk cache; RAM retention stays conservative.
set "LARP_SUBMIT_AHEAD=1"
set "LARP_LAZY_PIPELINES=0"
set "LARP_IN_WORLD_PIPELINE_WORKERS=2"
set "LARP_HOST_RAM_FLOOR_MB=1024"
set "LARP_PRELOAD_NO_DEPTH=drawn"
start "" "%~dp0vodka-launcher.exe"
