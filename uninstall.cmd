@echo off
setlocal EnableExtensions
rem LarpEngine uninstall: removes what install.cmd put beside the game, puts the game's own files back, and
rem removes the Start menu shortcut.
rem   uninstall.cmd [game folder]

set "HERE=%~dp0"
set "GAME=%~1"
if "%GAME%"=="" set "GAME=%HERE%GTA6.Xbox.v1.0.2.1"
set "LIST=%GAME%\larp-installed.txt"
if not exist "%LIST%" (
    echo Nothing installed in "%GAME%".
    exit /b 1
)

for /f "usebackq delims=" %%F in ("%LIST%") do if exist "%GAME%\%%F" del /f /q "%GAME%\%%F"
del /f /q "%LIST%"
if exist "%GAME%\larp.log" del /f /q "%GAME%\larp.log"

set "KEEP=%GAME%\xbox-originals"
if exist "%KEEP%" (
    for %%F in ("%KEEP%\*") do move /y "%%F" "%GAME%\%%~nxF" >nul
    rmdir "%KEEP%"
)

powershell -NoProfile -Command "Remove-Item -ErrorAction SilentlyContinue ([Environment]::GetFolderPath('Programs') + '\GTA 6.lnk')"

echo Uninstalled from "%GAME%"; the game's files are as they were.
