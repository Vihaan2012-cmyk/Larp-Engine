#!/bin/sh
# A visible run: builds larp, puts it beside the game, starts the game in a normal window at below-normal
# priority for up to $1 seconds (default 180), then shows the frame rate lines. Close the window to end it early.
cd /e/LarpEngine && cargo build --release --offline -p larp 2>&1 | grep -E "^(error|warning)" -A9 | head -40
cp target/release/larp.dll GTA6.Xbox.v1.0.2.1/larp.dll && cp target/release/forward/*.dll GTA6.Xbox.v1.0.2.1/
powershell -NoProfile -Command "\$game='E:\LarpEngine\GTA6.Xbox.v1.0.2.1'; \$p = Start-Process -FilePath \"\$game\game_scarlett_master.exe\" -WorkingDirectory \$game -PassThru; try { \$p.PriorityClass = 'BelowNormal' } catch {}; if (-not \$p.WaitForExit(${1:-180}000)) { Stop-Process -Id \$p.Id -Force; 'still running (stopped)' } else { 'exit ' + \$p.ExitCode }"
