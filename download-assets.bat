@echo off
setlocal enabledelayedexpansion
echo === Villain Wear Asset Pack Downloader (Windows — Strongly Recommended) ===
echo Downloads and verifies the companion Villain Wear Asset Pack (~209 MB):
echo   - villain-wear-captures-cutout (14,436 HD card thumbnails)
echo   - villain-wear-meshpatch (cross-body hair remeshes: male hair on Lucia, female hair on Jason)
echo   - villain-wear-styles.tsv (extra style variants)
echo Source: https://github.com/Villain-GH/villain-wear-assets
echo.

set "DEST=%~1"
if "%DEST%"=="" set "DEST=%~dp0"
set "DEST=%DEST:"=%"
if "%DEST:~-1%"=="\" set "DEST=%DEST:~0,-1%"

if not exist "%DEST%" (
    echo ERROR: Destination folder "%DEST%" does not exist.
    exit /b 1
)

set "PACK_LABEL=Villain Wear Asset Pack (HD card thumbnails, cross-body hair remeshes, style variants)"
set "URL=https://codeload.github.com/Villain-GH/villain-wear-assets/tar.gz/ffc5928ed04be65e7d65bece7888a8e89fe95381"
set "WANT_SHA=c0e31cd3042edceeef1eedf9ba3b7fc09e973eeabcce9cb968463087ccfad2f1"

where curl.exe >nul 2>&1 || (
    echo ERROR: curl.exe not found. Windows 10 1803+ or Windows 11 is required.
    exit /b 1
)
where tar.exe >nul 2>&1 || (
    echo ERROR: tar.exe not found. Windows 10 1803+ or Windows 11 is required.
    exit /b 1
)

set "STAGE=%DEST%\.vw-assets-staging"
if exist "%STAGE%" rmdir /s /q "%STAGE%"
mkdir "%STAGE%" || exit /b 1
set "ARCHIVE=%STAGE%\villain-wear-assets.tar.gz"
set "EXTRACTED=%STAGE%\extracted"
mkdir "%EXTRACTED%" || exit /b 1

echo Downloading %PACK_LABEL%...
curl.exe -fsSL --proto =https --connect-timeout 15 --max-time 900 --max-filesize 536870912 -o "%ARCHIVE%" "%URL%"
if errorlevel 1 (
    echo ERROR: Download failed. Check your internet connection and try again.
    rmdir /s /q "%STAGE%"
    exit /b 1
)

echo Verifying SHA-256...
set "GOT_SHA="
for /f "skip=1 tokens=1" %%H in ('certutil -hashfile "%ARCHIVE%" SHA256') do (
    if not defined GOT_SHA set "GOT_SHA=%%H"
)
set "GOT_SHA=%GOT_SHA: =%"
if /i not "%GOT_SHA%"=="%WANT_SHA%" (
    echo ERROR: SHA-256 mismatch!
    echo   Expected: %WANT_SHA%
    echo   Got:      %GOT_SHA%
    rmdir /s /q "%STAGE%"
    exit /b 1
)
echo SHA-256 OK.

echo Extracting Asset Pack (cards.pack, cross-body hair remeshes, style variants)...
tar.exe -xzf "%ARCHIVE%" --strip-components=1 -C "%EXTRACTED%"
if errorlevel 1 (
    echo ERROR: Extraction failed.
    rmdir /s /q "%STAGE%"
    exit /b 1
)

if not exist "%EXTRACTED%\villain-wear-captures-cutout\cards.pack" (
    echo ERROR: Archive missing villain-wear-captures-cutout\cards.pack
    rmdir /s /q "%STAGE%"
    exit /b 1
)

echo Installing villain-wear-captures-cutout\ into "%DEST%"...
if exist "%DEST%\villain-wear-captures-cutout" rmdir /s /q "%DEST%\villain-wear-captures-cutout"
move /y "%EXTRACTED%\villain-wear-captures-cutout" "%DEST%\villain-wear-captures-cutout" >nul || (
    echo ERROR: Could not move villain-wear-captures-cutout into "%DEST%".
    rmdir /s /q "%STAGE%"
    exit /b 1
)

if exist "%EXTRACTED%\villain-wear-meshpatch\index.tsv" (
    echo Installing villain-wear-meshpatch\ ^(cross-body hair remeshes^) into "%DEST%"...
    if exist "%DEST%\villain-wear-meshpatch" rmdir /s /q "%DEST%\villain-wear-meshpatch"
    move /y "%EXTRACTED%\villain-wear-meshpatch" "%DEST%\villain-wear-meshpatch" >nul || (
        echo ERROR: Could not move villain-wear-meshpatch into "%DEST%".
        rmdir /s /q "%STAGE%"
        exit /b 1
    )
)

if exist "%EXTRACTED%\villain-wear-styles.tsv" (
    echo Installing villain-wear-styles.tsv into "%DEST%"...
    move /y "%EXTRACTED%\villain-wear-styles.tsv" "%DEST%\villain-wear-styles.tsv" >nul || (
        echo ERROR: Could not move villain-wear-styles.tsv into "%DEST%".
        rmdir /s /q "%STAGE%"
        exit /b 1
    )
)

rmdir /s /q "%STAGE%"
echo.
echo Installed Villain Wear Asset Pack ^(card pictures, cross-body hair remeshes, style variants^) into "%DEST%".
exit /b 0
