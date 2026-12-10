@echo off
setlocal EnableExtensions

set "SRC_DIR=%~dp0"
if "%SRC_DIR:~-1%"=="\" set "SRC_DIR=%SRC_DIR:~0,-1%"
set "INSTALL_DIR=%LOCALAPPDATA%\Programs\FeatherTex"

if not exist "%SRC_DIR%\feathertex.exe" (
    echo Error: feathertex.exe was not found next to Install-FeatherTex.cmd.
    pause
    exit /b 1
)

echo Installing FeatherTex into "%INSTALL_DIR%"...

if not exist "%INSTALL_DIR%\demo\chapters" mkdir "%INSTALL_DIR%\demo\chapters"
copy /Y "%SRC_DIR%\feathertex.exe" "%INSTALL_DIR%\feathertex.exe" >nul || goto :copy_err
if exist "%SRC_DIR%\LICENSE" copy /Y "%SRC_DIR%\LICENSE" "%INSTALL_DIR%\LICENSE" >nul
if exist "%SRC_DIR%\README-Windows.txt" copy /Y "%SRC_DIR%\README-Windows.txt" "%INSTALL_DIR%\README-Windows.txt" >nul
if exist "%SRC_DIR%\demo\main.tex" copy /Y "%SRC_DIR%\demo\main.tex" "%INSTALL_DIR%\demo\main.tex" >nul
if exist "%SRC_DIR%\demo\references.bib" copy /Y "%SRC_DIR%\demo\references.bib" "%INSTALL_DIR%\demo\references.bib" >nul
if exist "%SRC_DIR%\demo\chapters\intro.tex" copy /Y "%SRC_DIR%\demo\chapters\intro.tex" "%INSTALL_DIR%\demo\chapters\intro.tex" >nul
if exist "%SRC_DIR%\demo\chapters\results.tex" copy /Y "%SRC_DIR%\demo\chapters\results.tex" "%INSTALL_DIR%\demo\chapters\results.tex" >nul

> "%INSTALL_DIR%\Uninstall-FeatherTex.cmd" (
    echo @echo off
    echo setlocal
    echo echo Uninstalling FeatherTex...
    echo del /F /Q "%%APPDATA%%\Microsoft\Windows\Start Menu\Programs\FeatherTex.lnk" 2^>nul
    echo reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\FeatherTex" /f 2^>nul
    echo reg delete "HKCU\Software\Classes\Applications\feathertex.exe" /f 2^>nul
    echo reg delete "HKCU\Software\Classes\FeatherTex.Document" /f 2^>nul
    echo reg delete "HKCU\Software\Classes\.tex\OpenWithProgids" /v "FeatherTex.Document" /f 2^>nul
    echo reg delete "HKCU\Software\Classes\.bib\OpenWithProgids" /v "FeatherTex.Document" /f 2^>nul
    echo reg delete "HKCU\Software\Classes\.sty\OpenWithProgids" /v "FeatherTex.Document" /f 2^>nul
    echo reg delete "HKCU\Software\Classes\.cls\OpenWithProgids" /v "FeatherTex.Document" /f 2^>nul
    echo start "" cmd /c "ping -n 2 127.0.0.1 >nul & rmdir /S /Q ""%%LOCALAPPDATA%%\Programs\FeatherTex"""
    echo echo FeatherTex has been removed.
)

powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$dir = $env:LOCALAPPDATA + '\Programs\FeatherTex'; $exe = Join-Path $dir 'feathertex.exe'; $unins = Join-Path $dir 'Uninstall-FeatherTex.cmd'; Unblock-File -LiteralPath $exe -ErrorAction SilentlyContinue; $lnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'FeatherTex.lnk'; $ws = New-Object -ComObject WScript.Shell; $s = $ws.CreateShortcut($lnk); $s.TargetPath = $exe; $s.WorkingDirectory = $dir; $s.IconLocation = $exe + ',0'; $s.Description = 'FeatherTex LaTeX Editor'; $s.Save(); $uKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FeatherTex'; New-Item -Path $uKey -Force | Out-Null; Set-ItemProperty -Path $uKey -Name DisplayName -Value 'FeatherTex'; Set-ItemProperty -Path $uKey -Name DisplayIcon -Value ($exe + ',0'); Set-ItemProperty -Path $uKey -Name Publisher -Value 'framrt'; Set-ItemProperty -Path $uKey -Name InstallLocation -Value $dir; Set-ItemProperty -Path $uKey -Name UninstallString -Value ('cmd.exe /c ""' + $unins + '""'); Set-ItemProperty -Path $uKey -Name NoModify -Type DWord -Value 1; Set-ItemProperty -Path $uKey -Name NoRepair -Type DWord -Value 1; $appKey = 'HKCU:\Software\Classes\Applications\feathertex.exe'; New-Item -Path ($appKey + '\DefaultIcon') -Force | Out-Null; New-Item -Path ($appKey + '\shell\open\command') -Force | Out-Null; Set-ItemProperty -Path $appKey -Name FriendlyAppName -Value 'FeatherTex'; Set-ItemProperty -Path ($appKey + '\DefaultIcon') -Name '(Default)' -Value ($exe + ',0'); Set-ItemProperty -Path ($appKey + '\shell\open\command') -Name '(Default)' -Value ('""' + $exe + '"" ""%1""'); $progKey = 'HKCU:\Software\Classes\FeatherTex.Document'; New-Item -Path ($progKey + '\DefaultIcon') -Force | Out-Null; New-Item -Path ($progKey + '\shell\open\command') -Force | Out-Null; Set-ItemProperty -Path $progKey -Name '(Default)' -Value 'FeatherTex LaTeX Document'; Set-ItemProperty -Path ($progKey + '\DefaultIcon') -Name '(Default)' -Value ($exe + ',0'); Set-ItemProperty -Path ($progKey + '\shell\open\command') -Name '(Default)' -Value ('""' + $exe + '"" ""%1""'); foreach ($ext in '.tex', '.bib', '.sty', '.cls') { $ow = 'HKCU:\Software\Classes\' + $ext + '\OpenWithProgids'; New-Item -Path $ow -Force | Out-Null; New-ItemProperty -Path $ow -Name 'FeatherTex.Document' -Value '' -PropertyType String -Force | Out-Null }" || goto :reg_err

echo.
echo FeatherTex installed successfully!
echo Location : %INSTALL_DIR%
echo Shortcut : Start Menu ^> FeatherTex
echo You can now safely delete (move to Recycle Bin) this downloaded folder.
echo.
pause
exit /b 0

:copy_err
echo Failed to copy files into "%INSTALL_DIR%". Close FeatherTex if it is running and retry.
pause
exit /b 1

:reg_err
echo Files were copied to "%INSTALL_DIR%", but shortcut/registry setup reported an error.
pause
exit /b 1
