@echo off
setlocal EnableExtensions
rem LarpEngine install: puts larp.dll and the Xbox-named forwarders beside the game, sets the game's own Xbox
rem builds of PC libraries aside (kept in xbox-originals), and adds "GTA 6" to the Start menu.
rem   install.cmd [game folder]      (undo with uninstall.cmd)

set "HERE=%~dp0"
set "GAME=%~1"
if "%GAME%"=="" set "GAME=%HERE%GTA6.Xbox.v1.0.2.1"
if not exist "%GAME%\game_scarlett_master.exe" (
    echo No game_scarlett_master.exe in "%GAME%".
    echo Usage: install.cmd "path\to\game folder"
    exit /b 1
)
set "FROM=%HERE%"
if not exist "%FROM%larp.dll" set "FROM=%HERE%target\release\"
if not exist "%FROM%larp.dll" (
    echo larp.dll not found next to install.cmd or in target\release.
    exit /b 1
)

set "KEEP=%GAME%\xbox-originals"
if not exist "%KEEP%" mkdir "%KEEP%"
for %%F in (msvcp140.dll msvcp140_1.dll msvcp140_2.dll msvcp140_atomic_wait.dll msvcp140_codecvt_ids.dll vcruntime140.dll vcruntime140_1.dll concrt140.dll vccorlib140.dll vcomp140.dll Bink2Scarlett.dll XboxBvhBuilder.dll libHttpClient.GDK.dll amd_fidelityfx_loader_xbox.dll amd_fidelityfx_upscaler_xbox.dll XCurl.dll) do (
    if exist "%GAME%\%%F" if not exist "%KEEP%\%%F" move /y "%GAME%\%%F" "%KEEP%\%%F" >nul
)

set "LIST=%GAME%\larp-installed.txt"
copy /y "%FROM%larp.dll" "%GAME%\larp.dll" >nul || exit /b 1
echo larp.dll> "%LIST%"
for %%F in ("%FROM%forward\*.dll") do (
    copy /y "%%F" "%GAME%\%%~nxF" >nul || exit /b 1
    echo %%~nxF>> "%LIST%"
)

powershell -NoProfile -Command "$s = (New-Object -ComObject WScript.Shell).CreateShortcut([Environment]::GetFolderPath('Programs') + '\GTA 6.lnk'); $s.TargetPath = '%GAME%\game_scarlett_master.exe'; $s.WorkingDirectory = '%GAME%'; $s.Description = 'GTA 6 (LarpEngine)'; $s.Save()" || exit /b 1

echo Installed into "%GAME%". Search "GTA 6" in Start to play.
