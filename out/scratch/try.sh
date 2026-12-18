#!/bin/sh
# A test run in the background: builds larp, puts it beside the game, starts the game behind the other windows
# (never focused, below-normal priority) for up to $1 seconds (default 60), then shows the last $2 lines of
# larp.log (default 40). The game is stopped at the end; only one run at a time.
cd /e/LarpEngine && cargo build --release --offline -p larp 2>&1 | grep -E "^(error|warning)" -A9 | head -40
cp target/release/larp.dll GTA6.Xbox.v1.0.2.1/larp.dll && cp target/release/forward/*.dll GTA6.Xbox.v1.0.2.1/
powershell -NoProfile -Command "\$env:LARP_BACKGROUND='1'; if (Get-Process larp-build -ErrorAction SilentlyContinue) { \$env:LARP_PACK_READ='1' }; \$game='E:\LarpEngine\GTA6.Xbox.v1.0.2.1'; \$p = Start-Process -FilePath \"\$game\game_scarlett_master.exe\" -WorkingDirectory \$game -WindowStyle Minimized -PassThru; try { \$p.PriorityClass = 'BelowNormal' } catch {}; if (-not \$p.WaitForExit(${1:-60}000)) { Stop-Process -Id \$p.Id -Force; 'still running (stopped)' } else { 'exit ' + \$p.ExitCode }; Get-Content \"\$game\larp.log\" | Select-Object -Last ${2:-40}"
