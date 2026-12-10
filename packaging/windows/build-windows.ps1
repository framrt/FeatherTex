param(
    [string]$Version = "0.1.10"
)

$ErrorActionPreference = "Stop"
$RootDir = (Resolve-Path "$PSScriptRoot\..\..").Path
$CleanVersion = $Version.TrimStart('v', 'V')
if ([string]::IsNullOrWhiteSpace($CleanVersion)) {
    $CleanVersion = "0.1.10"
}
$TempCertPath = $null
$SignToolPath = $null

function Resolve-SignTool {
    $tool = Get-Command "signtool.exe" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
    if (-not $tool) {
        $KitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
        if (Test-Path $KitsRoot) {
            $tool = Get-ChildItem -Path $KitsRoot -Recurse -Filter "signtool.exe" -ErrorAction SilentlyContinue |
                Where-Object { $_.FullName -match "\\x64\\" } |
                Sort-Object FullName -Descending |
                Select-Object -First 1 -ExpandProperty Source
        }
    }
    return $tool
}

function Invoke-AuthenticodeSign {
    param([string]$TargetFile)
    if ([string]::IsNullOrWhiteSpace($TempCertPath)) {
        return
    }
    if (-not $SignToolPath) {
        throw "WINDOWS_CERT_PFX_BASE64 is configured, but signtool.exe was not found."
    }
    & $SignToolPath sign /f $TempCertPath /p $env:WINDOWS_CERT_PASSWORD /fd SHA256 /tr "http://timestamp.digicert.com" /td SHA256 $TargetFile
    if ($LASTEXITCODE -ne 0) {
        throw "signtool.exe failed on '$TargetFile' with exit code $LASTEXITCODE"
    }
    Write-Host "Signed with Authenticode certificate: $TargetFile"
}

function Resolve-InnoSetupCompiler {
    $candidates = @(
        (Get-Command "ISCC.exe" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source),
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
        "C:\ProgramData\Chocolatey\bin\ISCC.exe"
    )
    foreach ($c in $candidates) {
        if ($c -and (Test-Path $c)) {
            return $c
        }
    }
    if (Get-Command "choco" -ErrorAction SilentlyContinue) {
        Write-Host "ISCC.exe not found preinstalled. Installing Inno Setup via Chocolatey..."
        choco install innosetup -y --no-progress
        foreach ($c in @(
            "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
            "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
            "C:\ProgramData\Chocolatey\bin\ISCC.exe"
        )) {
            if (Test-Path $c) {
                return $c
            }
        }
    }
    throw "Inno Setup compiler (ISCC.exe) was not found."
}

Push-Location $RootDir
try {
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed with exit code $LASTEXITCODE"
    }

    $ExePath = "$RootDir\target\release\feathertex.exe"
    if (-not [string]::IsNullOrWhiteSpace($env:WINDOWS_CERT_PFX_BASE64) -and -not [string]::IsNullOrWhiteSpace($env:WINDOWS_CERT_PASSWORD)) {
        $TempCertPath = Join-Path $env:TEMP ("feathertex_sign_" + [guid]::NewGuid().ToString("N") + ".pfx")
        [IO.File]::WriteAllBytes($TempCertPath, [Convert]::FromBase64String($env:WINDOWS_CERT_PFX_BASE64))
        $SignToolPath = Resolve-SignTool
        Invoke-AuthenticodeSign -TargetFile $ExePath
    }

    $DistDir = Join-Path $RootDir "dist"
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

    # 1. Build portable ZIP bundle (includes Install-FeatherTex.cmd for one-click install)
    $StageDir = Join-Path $env:TEMP ("feathertex_win_" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $StageDir | Out-Null
    $BundleDir = Join-Path $StageDir "FeatherTex-$Version-windows-x86_64"
    New-Item -ItemType Directory -Force -Path $BundleDir | Out-Null

    Copy-Item $ExePath "$BundleDir\feathertex.exe"
    Copy-Item "$RootDir\LICENSE" "$BundleDir\LICENSE"
    Copy-Item "$PSScriptRoot\Install-FeatherTex.cmd" "$BundleDir\Install-FeatherTex.cmd"

    $DemoDest = Join-Path $BundleDir "demo"
    New-Item -ItemType Directory -Force -Path (Join-Path $DemoDest "chapters") | Out-Null
    Copy-Item "$RootDir\demo\main.tex" "$DemoDest\main.tex"
    Copy-Item "$RootDir\demo\references.bib" "$DemoDest\references.bib"
    Copy-Item "$RootDir\demo\chapters\intro.tex" "$DemoDest\chapters\intro.tex"
    Copy-Item "$RootDir\demo\chapters\results.tex" "$DemoDest\chapters\results.tex"

    @"
FeatherTex v$CleanVersion (Windows x86_64)
===================================

Installing from this ZIP folder:
- Double-click 'Install-FeatherTex.cmd' to install FeatherTex into
  %LOCALAPPDATA%\Programs\FeatherTex, create a Start Menu shortcut, and register
  .tex / .bib / .sty / .cls associations. Afterward you can delete this folder.
- Or download 'feathertex-$Version-windows-x86_64-setup.exe' from GitHub Releases
  for the standard graphical installer.

Recommended tools in system PATH:
1. LaTeX distribution: MiKTeX or TeX Live (pdflatex, bibtex, biber, chktex, texcount)
2. Embedded PDF preview: Poppler for Windows (pdfinfo.exe, pdftoppm.exe / pdftocairo.exe)

Demo project:
Open 'demo\main.tex' using the "Open" button inside FeatherTex.

Note on Windows SmartScreen ("unrecognized app"):
If Windows blocks launching feathertex.exe because no commercial signature is present:
- Click "More info" -> "Run anyway", or
- Right-click the file -> Properties -> check "Unblock" -> OK, or
- In Settings -> Apps -> Advanced app settings -> "Choose where to get apps": select "Anywhere".
"@ | Set-Content -Encoding UTF8 "$BundleDir\README-Windows.txt"

    $OutZip = Join-Path $DistDir "feathertex-$Version-windows-x86_64.zip"
    if (Test-Path $OutZip) { Remove-Item $OutZip -Force }
    Compress-Archive -Path "$BundleDir\*" -DestinationPath $OutZip
    Remove-Item $StageDir -Recurse -Force
    Write-Host "Created portable Windows ZIP: $OutZip"

    # 2. Build Windows graphical installer via Inno Setup 6
    $Iscc = Resolve-InnoSetupCompiler
    $SetupBaseName = "feathertex-$Version-windows-x86_64-setup"
    $OutSetup = Join-Path $DistDir "$SetupBaseName.exe"
    if (Test-Path $OutSetup) { Remove-Item $OutSetup -Force }

    Write-Host "Using Inno Setup compiler: $Iscc"
    & $Iscc `
        "/DMyAppVersion=$CleanVersion" `
        "/DMyOutputBaseFilename=$SetupBaseName" `
        "/DMyDistDir=$DistDir" `
        "/DMyRootDir=$RootDir" `
        "/DMyExePath=$ExePath" `
        "$PSScriptRoot\feathertex.iss"
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC.exe failed with exit code $LASTEXITCODE"
    }
    if (-not (Test-Path $OutSetup)) {
        throw "Expected installer was not created at $OutSetup"
    }
    Invoke-AuthenticodeSign -TargetFile $OutSetup
    Write-Host "Created Windows Installer: $OutSetup"
}
finally {
    if ($TempCertPath -and (Test-Path $TempCertPath)) {
        Remove-Item $TempCertPath -Force -ErrorAction SilentlyContinue
    }
    Pop-Location
}
