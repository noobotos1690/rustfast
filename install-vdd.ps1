# install-vdd.ps1 — silent install of the virtual-display-rs driver.
# Run elevated:  powershell -ExecutionPolicy Bypass -File .\install-vdd.ps1

$ErrorActionPreference = 'Stop'

function Fail($msg) { Write-Host "FAIL: $msg" -ForegroundColor Red; exit 1 }

# --- 1. Admin check ---------------------------------------------------------
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    ).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) { Fail "Not running as Administrator. Re-run from an elevated PowerShell." }
Write-Host "[1/8] Running as Administrator: OK" -ForegroundColor Green

# --- 2. Temp dir ------------------------------------------------------------
$temp = 'C:\Temp\vdd-install'
if (Test-Path $temp) { Remove-Item $temp -Recurse -Force }
New-Item -ItemType Directory -Path $temp -Force | Out-Null
Write-Host "[2/8] Temp dir: $temp" -ForegroundColor Green

# --- 3. Latest release + download (no API — avoids rate limits) --------------
Write-Host "[3/8] Resolving latest release (no GitHub API)..." -ForegroundColor Green
try {
    # /releases/latest 302-redirects to /releases/tag/<tag>
    $resp = Invoke-WebRequest -Uri 'https://github.com/MolotovCherry/virtual-display-rs/releases/latest' `
        -MaximumRedirection 0 -ErrorAction SilentlyContinue -UseBasicParsing
    $location = $resp.Headers.Location
    if (-not $location) { throw "no redirect location" }
    $tag = ($location -split '/')[-1]
    Write-Host "    Tag: $tag"

    # expanded_assets page lists direct download links without the API
    $assetsHtml = (Invoke-WebRequest -Uri "https://github.com/MolotovCherry/virtual-display-rs/releases/expanded_assets/$tag" `
        -UseBasicParsing).Content
    $zipUrl = [regex]::Matches($assetsHtml, 'href="([^"]+\.zip)"') |
        ForEach-Object { $_.Groups[1].Value } |
        Where-Object { $_ -match 'installer|windows|win|driver' } |
        Select-Object -First 1
    if (-not $zipUrl) {
        $zipUrl = ([regex]::Matches($assetsHtml, 'href="([^"]+\.zip)"') |
            ForEach-Object { $_.Groups[1].Value } | Select-Object -First 1)
    }
    if (-not $zipUrl) { throw "no .zip asset found for $tag" }
    if ($zipUrl -notmatch '^https?://') { $zipUrl = "https://github.com$zipUrl" }
    $assetName = ($zipUrl -split '/')[-1]
    Write-Host "    Asset: $assetName"
} catch { Fail "Release lookup failed: $_" }

$zip = Join-Path $temp $assetName
Write-Host "    Downloading..."
try {
    Invoke-WebRequest -Uri $zipUrl -OutFile $zip -UseBasicParsing
} catch { Fail "Download failed: $_" }
if (-not (Test-Path $zip)) { Fail "Downloaded file missing: $zip" }
Write-Host "[3/8] Download: OK" -ForegroundColor Green

# --- 4. Extract -------------------------------------------------------------
Write-Host "[4/8] Extracting..." -ForegroundColor Green
$extractDir = Join-Path $temp 'extracted'
try { Expand-Archive -Path $zip -DestinationPath $extractDir -Force }
catch { Fail "Expand-Archive failed: $_" }
Write-Host "[4/8] Extract: OK" -ForegroundColor Green

# --- 5. Install certificate -------------------------------------------------
Write-Host "[5/8] Installing driver certificate..." -ForegroundColor Green
$cer = Get-ChildItem -Path $extractDir -Recurse -Filter '*.cer' -ErrorAction SilentlyContinue |
    Select-Object -First 1
if (-not $cer) { Fail "No .cer certificate found under $extractDir" }

foreach ($store in 'root', 'TrustedPublisher') {
    & certutil.exe -addstore -f $store $cer.FullName | Out-Null
    if ($LASTEXITCODE -ne 0) {
        Write-Host "    certutil -addstore $store returned $LASTEXITCODE (may already exist)" -ForegroundColor Yellow
    }
}
Write-Host "    Certificate installed: $($cer.Name)" -ForegroundColor Green

# --- 6. Silent MSI install --------------------------------------------------
Write-Host "[6/8] Installing MSI..." -ForegroundColor Green
$msi = Get-ChildItem -Path $extractDir -Recurse -Filter '*.msi' -ErrorAction SilentlyContinue |
    Select-Object -First 1
if (-not $msi) { Fail "No .msi found under $extractDir" }
Write-Host "    $($msi.FullName)"

$proc = Start-Process msiexec.exe -ArgumentList "/i `"$($msi.FullName)`" /quiet /norestart" -Wait -PassThru
if ($proc.ExitCode -notin 0, 3010) { Fail "msiexec failed with exit code $($proc.ExitCode)" }
Write-Host "[6/8] MSI install: OK (exit $($proc.ExitCode))" -ForegroundColor Green

# --- 7. Wait + pipe check ---------------------------------------------------
Write-Host "[7/8] Waiting 5s then probing IPC pipe..." -ForegroundColor Green
Start-Sleep -Seconds 5
$pipe = [System.IO.Directory]::GetFiles('\\.\pipe\') | Where-Object { $_ -like '*virtualdisplaydriver*' }
if ($pipe) {
    Write-Host "    Pipe found: $pipe" -ForegroundColor Green
} else {
    Write-Host "    WARNING: pipe \\.\pipe\virtualdisplaydriver not visible yet" -ForegroundColor Yellow
}

# --- 8. Result --------------------------------------------------------------
Write-Host "[8/8] SUCCESS: virtual-display-rs driver installed." -ForegroundColor Green
Write-Host "    Test: target\release\latency-test.exe --diagnose-virtual-display"
