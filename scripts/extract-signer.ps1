<#
.SYNOPSIS
    Extract minimal SodaMusic signing components (bdms.node + metasecml.dll, ~7 MB) into ./runtime/ for SoTa.

.DESCRIPTION
    Supports three modes:
      1. Auto-detect an existing local SodaMusic installation (Registry + common paths) and copy only the 2 required files.
      2. Extract directly from a local official Windows installer (-Installer <path>) using 7-Zip without installing.
      3. Prompt to download the latest official Windows installer from qishui.douyin.com (-Download), extract, and clean up.

.EXAMPLE
    .\scripts\extract-signer.ps1
    .\scripts\extract-signer.ps1 -Installer "D:\Downloads\SodaMusic-win32_x64.exe"
    .\scripts\extract-signer.ps1 -Download
#>

[CmdletBinding()]
param(
    [string]$Installer = "",
    [switch]$Download,
    [switch]$Force
)

$ErrorActionPreference = "Stop"

$ProjectRoot = Split-Path -Parent $PSScriptRoot
$RuntimeDir = Join-Path $ProjectRoot "runtime"
$BridgeScript = Join-Path $ProjectRoot "bridge\bdms-signer.mjs"
$RequiredFiles = @("bdms.node", "metasecml.dll")

function Write-Step([string]$Msg) {
    Write-Host "[SoTa] $Msg" -ForegroundColor Cyan
}

function Write-Ok([string]$Msg) {
    Write-Host "[OK]   $Msg" -ForegroundColor Green
}

function Write-Warn([string]$Msg) {
    Write-Host "[WARN] $Msg" -ForegroundColor Yellow
}

function Find-7Zip {
    $cmd = Get-Command 7z -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $candidates = @(
        "$env:ProgramFiles\7-Zip\7z.exe",
        "${env:ProgramFiles(x86)}\7-Zip\7z.exe",
        "$env:LOCALAPPDATA\Programs\7-Zip\7z.exe"
    )
    foreach ($c in $candidates) {
        if ($c -and (Test-Path $c)) { return $c }
    }
    return $null
}

function Find-UnpackedDirInRoot([string]$Root) {
    if (-not $Root -or -not (Test-Path $Root)) { return $null }
    if (Test-Path (Join-Path $Root "bdms.node")) { return $Root }

    $verDirs = Get-ChildItem -Path $Root -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^\d+\.\d+\.\d+' } |
        Sort-Object { [version]($_.Name -replace '[^0-9.].*$', '') } -Descending

    $searchBases = @()
    foreach ($d in $verDirs) { $searchBases += $d.FullName }
    $searchBases += $Root

    foreach ($base in $searchBases) {
        $candidates = @(
            (Join-Path $base "resources\app.asar.unpacked"),
            (Join-Path $base "resources\app.asar.unpacked\mssdk")
        )
        foreach ($cand in $candidates) {
            if ((Test-Path (Join-Path $cand "bdms.node")) -and (Test-Path (Join-Path $cand "metasecml.dll"))) {
                return $cand
            }
        }
    }
    return $null
}

function Find-LocalSodaMusic {
    # 1. Common paths across drives
    $roots = @(
        "C:\Program Files\Soda Music",
        "D:\Soda Music",
        "E:\Soda Music",
        "F:\Soda Music",
        (Join-Path $env:LOCALAPPDATA "Programs\Soda Music"),
        (Join-Path $env:LOCALAPPDATA "Programs\汽水音乐")
    )
    foreach ($r in $roots) {
        $found = Find-UnpackedDirInRoot $r
        if ($found) { return $found }
    }

    # 2. Windows Registry Uninstall keys
    $regPaths = @(
        "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*",
        "HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*",
        "HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*"
    )
    foreach ($rp in $regPaths) {
        $items = Get-ItemProperty $rp -ErrorAction SilentlyContinue |
            Where-Object { $_.DisplayName -match 'Soda Music|汽水音乐' }
        foreach ($item in $items) {
            if ($item.InstallLocation) {
                $found = Find-UnpackedDirInRoot $item.InstallLocation
                if ($found) { return $found }
            }
            if ($item.DisplayIcon) {
                $iconPath = ($item.DisplayIcon -replace ',.*$', '' -replace '"', '').Trim()
                if ($iconPath) {
                    $parent = Split-Path -Parent $iconPath
                    $found = Find-UnpackedDirInRoot $parent
                    if ($found) { return $found }
                    $grand = Split-Path -Parent $parent
                    $found = Find-UnpackedDirInRoot $grand
                    if ($found) { return $found }
                }
            }
        }
    }
    return $null
}

function Resolve-OfficialInstallerUrl {
    Write-Step "Fetching latest Windows x64 installer link from https://qishui.douyin.com/ ..."
    $resp = Invoke-WebRequest -Uri "https://qishui.douyin.com/" -UseBasicParsing -TimeoutSec 15 -Headers @{
        "User-Agent" = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)"
    }
    $m = [regex]::Match($resp.Content, 'https://[^"''\\\s<>]+win32_x64\.exe')
    if (-not $m.Success) {
        throw "Could not auto-detect Windows installer URL on qishui.douyin.com. Please download manually from https://qishui.douyin.com/ and pass -Installer <path>."
    }
    return $m.Value
}

function Extract-FromInstaller([string]$InstallerPath) {
    if (-not (Test-Path $InstallerPath)) {
        throw "Installer not found: $InstallerPath"
    }
    $sevenZip = Find-7Zip
    if (-not $sevenZip) {
        Write-Warn "7-Zip (7z.exe) is required to unpack the Windows installer."
        Write-Host "Install it with:  winget install 7zip.7zip" -ForegroundColor White
        throw "7z.exe not found in PATH or standard locations."
    }

    $tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("sota-extract-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
    New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null

    try {
        Write-Step "Unpacking installer with 7-Zip (no installation performed)..."
        & $sevenZip x -y "-o$tmpDir" "$InstallerPath" | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "7z failed to unpack installer (exit code $LASTEXITCODE)."
        }

        # Check if bdms.node is already unpacked or inside nested .7z (e.g. $PLUGINSDIR\app-64.7z)
        $bdms = Get-ChildItem -Path $tmpDir -Filter "bdms.node" -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $bdms) {
            $nestedArchives = Get-ChildItem -Path $tmpDir -Filter "*.7z" -Recurse -ErrorAction SilentlyContinue
            foreach ($arc in $nestedArchives) {
                $subDir = Join-Path $tmpDir ("nested_" + $arc.BaseName)
                New-Item -ItemType Directory -Path $subDir -Force | Out-Null
                Write-Step "Extracting nested archive $($arc.Name)..."
                & $sevenZip x -y "-o$subDir" "$($arc.FullName)" "*bdms.node" "*metasecml.dll" -r | Out-Null
                $bdms = Get-ChildItem -Path $subDir -Filter "bdms.node" -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
                if ($bdms) { break }
            }
        }

        $meta = Get-ChildItem -Path $tmpDir -Filter "metasecml.dll" -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $bdms -or -not $meta) {
            throw "Could not find bdms.node and metasecml.dll inside the installer."
        }

        New-Item -ItemType Directory -Path $RuntimeDir -Force | Out-Null
        Copy-Item -Path $bdms.FullName -Destination (Join-Path $RuntimeDir "bdms.node") -Force
        Copy-Item -Path $meta.FullName -Destination (Join-Path $RuntimeDir "metasecml.dll") -Force
        Write-Ok "Extracted minimal signing files to $RuntimeDir"
    }
    finally {
        Remove-Item -Path $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

function Test-RuntimeSigner {
    $node = Get-Command node -ErrorAction SilentlyContinue
    if (-not $node) {
        Write-Warn "Node.js not found in PATH. Install Node.js 18+ to verify and run SoTa."
        return
    }
    if (-not (Test-Path $BridgeScript)) {
        Write-Warn "Bridge script not found at $BridgeScript, skipping self-test."
        return
    }

    Write-Step "Running signer self-test against runtime\bdms.node..."
    $bdmsPath = (Join-Path $RuntimeDir "bdms.node").Replace('\', '\\')
    $payload = '{"url":"https://api.qishui.com/luna/pc/search/track?aid=386288&app_name=luna_pc&device_platform=pc&q=test","device_id":"7312345678901234567","bdms_path":"' + $bdmsPath + '","headers":{"Accept":"application/json","User-Agent":"LunaPC/3.0.0(290101097)","x-ss-stub":"D41D8CD98F00B204E9800998ECF8427E"}}'
    $out = $payload | & $node.Source "$BridgeScript" 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "Signer self-test failed: $out"
    }
    $text = ($out -join "")
    if ($text -match '"X-Helios"' -and $text -match '"X-Medusa"') {
        Write-Ok "Signer self-test passed (X-Helios & X-Medusa generated)."
    } else {
        throw "Signer self-test returned unexpected output: $text"
    }
}

function Update-ConfigPath {
    $primary = Join-Path $ProjectRoot "sota.json"
    $legacy = Join-Path $ProjectRoot "soda-tui.json"
    $cfgPath = if (Test-Path $primary) { $primary } elseif (Test-Path $legacy) { $legacy } else { $null }
    if (-not $cfgPath) {
        Write-Step "No config file yet; SoTa will auto-detect runtime\bdms.node on first launch."
        return
    }

    try {
        $json = Get-Content -Path $cfgPath -Raw -Encoding UTF8 | ConvertFrom-Json
        $relPath = Join-Path $RuntimeDir "bdms.node"
        $json | Add-Member -MemberType NoteProperty -Name "bdms_path" -Value $relPath -Force
        $jsonText = $json | ConvertTo-Json -Depth 5
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::WriteAllText($cfgPath, $jsonText, $utf8NoBom)
        Write-Ok "Updated bdms_path in $(Split-Path -Leaf $cfgPath) (existing Cookie preserved)."
    }
    catch {
        Write-Warn "Could not update $cfgPath automatically; SoTa will still auto-detect runtime\bdms.node."
    }
}

# --- Main flow ---
if (-not $Force -and (Test-Path (Join-Path $RuntimeDir "bdms.node")) -and (Test-Path (Join-Path $RuntimeDir "metasecml.dll")) -and -not $Installer -and -not $Download) {
    Write-Ok "runtime\ already contains bdms.node & metasecml.dll (pass -Force to overwrite)."
    Test-RuntimeSigner
    exit 0
}

$downloadedTempInstaller = $null

try {
    if ($Installer) {
        Extract-FromInstaller -InstallerPath $Installer
    }
    elseif (-not $Download) {
        $localDir = Find-LocalSodaMusic
        if ($localDir) {
            Write-Step "Found local SodaMusic at $localDir"
            New-Item -ItemType Directory -Path $RuntimeDir -Force | Out-Null
            foreach ($f in $RequiredFiles) {
                Copy-Item -Path (Join-Path $localDir $f) -Destination (Join-Path $RuntimeDir $f) -Force
            }
            Write-Ok "Copied minimal signing files (~7 MB) into $RuntimeDir"
        }
        else {
            Write-Warn "No local SodaMusic installation was detected."
            $ans = Read-Host "Download the official Windows installer from qishui.douyin.com and extract only the signing files? (Y/N)"
            if ($ans -match '^[Yy]') {
                $Download = $true
            } else {
                Write-Host "Aborted. You can also download the installer manually and run:" -ForegroundColor Yellow
                Write-Host "  .\scripts\setup-signer.cmd `"<path-to-installer.exe>`"" -ForegroundColor White
                exit 1
            }
        }
    }

    if ($Download) {
        $url = Resolve-OfficialInstallerUrl
        $downloadedTempInstaller = Join-Path ([System.IO.Path]::GetTempPath()) ("SodaMusic-setup-" + [Guid]::NewGuid().ToString("N").Substring(0, 8) + ".exe")
        Write-Step "Downloading official installer (~96 MB) to temp folder..."
        Write-Host "  URL: $url" -ForegroundColor DarkGray
        Invoke-WebRequest -Uri $url -OutFile $downloadedTempInstaller -UseBasicParsing
        Extract-FromInstaller -InstallerPath $downloadedTempInstaller
    }

    Test-RuntimeSigner
    Update-ConfigPath

    $totalBytes = (Get-ChildItem $RuntimeDir -File | Measure-Object -Property Length -Sum).Sum
    $totalMb = [math]::Round($totalBytes / 1MB, 2)
    Write-Ok "All done! runtime\ total size: $totalMb MB. You can now run .\target\release\sota.exe (or .\sota.exe)."
}
finally {
    if ($downloadedTempInstaller -and (Test-Path $downloadedTempInstaller)) {
        Remove-Item -Path $downloadedTempInstaller -Force -ErrorAction SilentlyContinue
        Write-Step "Cleaned up temporary installer."
    }
}
