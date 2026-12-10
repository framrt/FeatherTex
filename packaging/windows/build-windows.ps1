param(
    [string]$Version = "0.1.0"
)

$ErrorActionPreference = "Stop"
$RootDir = (Resolve-Path "$PSScriptRoot\..\..").Path
$TempCertPath = $null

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

        $SignTool = Get-Command "signtool.exe" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
        if (-not $SignTool) {
            $KitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
            if (Test-Path $KitsRoot) {
                $SignTool = Get-ChildItem -Path $KitsRoot -Recurse -Filter "signtool.exe" -ErrorAction SilentlyContinue |
                    Where-Object { $_.FullName -match "\\x64\\" } |
                    Sort-Object FullName -Descending |
                    Select-Object -First 1 -ExpandProperty FullName
            }
        }
        if (-not $SignTool) {
            throw "WINDOWS_CERT_PFX_BASE64 is configured, but signtool.exe was not found."
        }
        & $SignTool sign /f $TempCertPath /p $env:WINDOWS_CERT_PASSWORD /fd SHA256 /tr "http://timestamp.digicert.com" /td SHA256 $ExePath
        if ($LASTEXITCODE -ne 0) {
            throw "signtool.exe failed with exit code $LASTEXITCODE"
        }
        Write-Host "Binary signed with Authenticode certificate."
    }

    $StageDir = Join-Path $env:TEMP ("feathertex_win_" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $StageDir | Out-Null
    $BundleDir = Join-Path $StageDir "FeatherTex-$Version-windows-x86_64"
    New-Item -ItemType Directory -Force -Path $BundleDir | Out-Null

    Copy-Item $ExePath "$BundleDir\feathertex.exe"

    $DemoDest = Join-Path $BundleDir "demo"
    New-Item -ItemType Directory -Force -Path (Join-Path $DemoDest "chapters") | Out-Null
    Copy-Item "$RootDir\demo\main.tex" "$DemoDest\main.tex"
    Copy-Item "$RootDir\demo\references.bib" "$DemoDest\references.bib"
    Copy-Item "$RootDir\demo\chapters\intro.tex" "$DemoDest\chapters\intro.tex"
    Copy-Item "$RootDir\demo\chapters\results.tex" "$DemoDest\chapters\results.tex"

    @"
FeatherTex v$Version (Windows x86_64)
===================================

Requisiti consigliati nel PATH di sistema:
1. Distribuzione LaTeX: MiKTeX o TeX Live (pdflatex, bibtex, biber, chktex, texcount)
2. Anteprima PDF integrata: Poppler per Windows (pdfinfo.exe, pdftoppm.exe / pdftocairo.exe)

Progetto dimostrativo:
Apri il file 'demo\main.tex' con il pulsante "Apri" dentro FeatherTex.

Nota su Windows SmartScreen ("app non verificata"):
Se Windows blocca l'avvio di feathertex.exe perche' scaricato da Internet senza firma commerciale:
- Clicca su "Ulteriori informazioni" -> "Esegui comunque", oppure
- Fai click destro su feathertex.exe -> Proprieta' -> spunta "Annulla blocco" (Unblock) -> OK, oppure
- In Impostazioni -> App -> Impostazioni avanzate app -> "Scegli dove scaricare le app": seleziona "Ovunque".
"@ | Set-Content -Encoding UTF8 "$BundleDir\README-Windows.txt"

    $DistDir = Join-Path $RootDir "dist"
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
    $OutZip = Join-Path $DistDir "feathertex-$Version-windows-x86_64.zip"
    if (Test-Path $OutZip) { Remove-Item $OutZip -Force }
    Compress-Archive -Path "$BundleDir\*" -DestinationPath $OutZip

    Remove-Item $StageDir -Recurse -Force
    Write-Host "Pacchetto Windows creato: $OutZip"
}
finally {
    if ($TempCertPath -and (Test-Path $TempCertPath)) {
        Remove-Item $TempCertPath -Force -ErrorAction SilentlyContinue
    }
    Pop-Location
}

