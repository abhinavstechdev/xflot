# Developer release & installer packaging pipeline for xflot
param(
    [switch]$SkipBump,
    [string]$Channel = "stable",
    [string]$ReleaseTag = "",
    [string]$ReleaseNotes = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    # 1. Monotonically advance build number for every distributable package unless -SkipBump
    $counterPath = Join-Path $root "build\build_counter.json"
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $counterPath) | Out-Null
    $buildNum = 101
    if (Test-Path $counterPath) {
        $parsed = Get-Content $counterPath -Raw | ConvertFrom-Json
        $buildNum = [int64]$parsed.build_number
        if (-not $SkipBump) { $buildNum += 1 }
    }
    @{ channel = $Channel; build_number = $buildNum } | ConvertTo-Json | Out-File -Encoding ascii $counterPath
    $env:XFLOT_BUILD_NUMBER = "$buildNum"
    $env:XFLOT_RELEASE_CHANNEL = $Channel
    Remove-Item Env:\XFLOT_EMBED_PAYLOAD_DIR -ErrorAction SilentlyContinue

    # 2. Build production GUI & Console CLI binaries with embedded build metadata + icon
    cargo build --release --bin xflot --bin xflot-cli
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed for xflot / xflot-cli" }

    $relDir = Join-Path $root "target\release"
    $guiExe = Join-Path $relDir "xflot.exe"
    $cliExe = Join-Path $relDir "xflot-cli.exe"
    $dist = Join-Path $root "dist"
    $stage = Join-Path $dist "payload-staging"
    if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
    New-Item -ItemType Directory -Force -Path (Join-Path $stage "bin"), (Join-Path $stage "shaders"), (Join-Path $stage "icons"), (Join-Path $stage "resources") | Out-Null

    Copy-Item $guiExe (Join-Path $stage "xflot.exe") -Force
    Copy-Item $cliExe (Join-Path $stage "bin\xflot.exe") -Force
    Copy-Item $cliExe (Join-Path $stage "bin\xflot-cli.exe") -Force
    Copy-Item (Join-Path $root "shaders\*.hlsl") (Join-Path $stage "shaders") -Force
    Copy-Item (Join-Path $root "resources\xflot.ico") (Join-Path $stage "icons\xflot.ico") -Force
    Copy-Item (Join-Path $root "docs\AI_BRIDGE.md") (Join-Path $stage "resources\AI_BRIDGE.md") -Force

    # Read Cargo.toml version & git commit
    $cargoVer = "0.2.0"
    foreach ($line in Get-Content (Join-Path $root "Cargo.toml")) {
        if ($line -match '^version\s*=\s*"([^"]+)"') { $cargoVer = $Matches[1]; break }
    }
    $parts = $cargoVer.Split('.')
    $gitCommit = try { (git rev-parse --short HEAD 2>$null).Trim() } catch { "nogit" }
    if (-not $gitCommit) { $gitCommit = "nogit" }
    $ts = (Get-Date).ToUniversalTime().ToString("yyyy-MM-dd'T'HH':'mm':'ss'Z'")

    $buildMeta = @{
        major = [int]$parts[0]
        minor = [int]$parts[1]
        patch = [int]$parts[2]
        semver = $cargoVer
        build_number = $buildNum
        build_timestamp = $ts
        git_commit = $gitCommit
        release_channel = $Channel
        data_schema_version = 2
    }
    $buildMeta | ConvertTo-Json -Depth 4 | Out-File -Encoding utf8 (Join-Path $stage "resources\BUILD_META.json")

    # Compute authoritative SHA-256 manifest of all staged files
    $manifestFiles = @()
    foreach ($f in (Get-ChildItem -Path $stage -Recurse -File | Sort-Object FullName)) {
        $rel = $f.FullName.Substring($stage.Length + 1).Replace('\', '/')
        $hash = (Get-FileHash -Path $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        $comp = if ($rel -eq "xflot.exe") { "main_app" }
                elseif ($rel.StartsWith("bin/")) { "cli_mcp" }
                elseif ($rel.StartsWith("shaders/")) { "shaders" }
                elseif ($rel.StartsWith("icons/")) { "icons" }
                else { "resources" }
        $manifestFiles += @{
            relative_path = $rel
            size_bytes = $f.Length
            sha256 = $hash
            component = $comp
        }
    }
    $manifestObj = @{
        manifest_version = 1
        app_name = "xflot"
        build = $buildMeta
        scope = "current_user"
        install_dir = ""
        cli_dir = ""
        files = $manifestFiles
    }
    $manifestObj | ConvertTo-Json -Depth 6 | Out-File -Encoding utf8 (Join-Path $stage "install-manifest.json")

    # 3. Compile standalone Windows installer xflot-setup-x64.exe embedding the verified production payload
    $env:XFLOT_EMBED_PAYLOAD_DIR = $stage
    cargo build --release --bin xflot-setup-x64
    Remove-Item Env:\XFLOT_EMBED_PAYLOAD_DIR -ErrorAction SilentlyContinue
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed for xflot-setup-x64" }

    $setupExe = Join-Path $relDir "xflot-setup-x64.exe"
    Copy-Item $setupExe (Join-Path $dist "xflot-setup-x64.exe") -Force

    # 4. Also build clean portable ZIP bundle (works standalone without dev repo)
    $portableDir = Join-Path $dist "xflot-portable"
    if (Test-Path $portableDir) { Remove-Item $portableDir -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $portableDir | Out-Null
    Copy-Item "$stage\*" $portableDir -Recurse -Force
    Copy-Item $setupExe (Join-Path $portableDir "xflot-uninstall.exe") -Force
    Copy-Item (Join-Path $root "README.md") (Join-Path $portableDir "README.md") -Force
    "# Portable xflot configuration`n" | Out-File -Encoding utf8 (Join-Path $portableDir "xflot.toml")

    $zipPath = Join-Path $dist "xflot-windows-x64-portable.zip"
    if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
    Compress-Archive -Path "$portableDir\*" -DestinationPath $zipPath

    Copy-Item $cliExe (Join-Path $dist "xflot-cli.exe") -Force
    $distGuiExe = Join-Path $dist "xflot.exe"
    Copy-Item $guiExe $distGuiExe -Force
    $distSetupExe = Join-Path $dist "xflot-setup-x64.exe"

    # 5. Generate authoritative release metadata (xflot-release.json) & SHA256SUMS.txt
    if (-not $ReleaseTag) {
        if ($Channel -eq "dev") { $ReleaseTag = "dev-build-$buildNum" } else { $ReleaseTag = "v$cargoVer" }
    }
    if (-not $ReleaseNotes) {
        $ReleaseNotes = "xflot v$cargoVer (Build $buildNum, $Channel, commit $gitCommit)"
    }
    function Asset-Entry($path, $name) {
        if (Test-Path $path) {
            return @{
                name = $name
                size_bytes = (Get-Item $path).Length
                sha256 = (Get-FileHash -Path $path -Algorithm SHA256).Hash.ToLowerInvariant()
            }
        }
        return $null
    }
    $relManifest = @{
        schema_version = 1
        app_name = "xflot"
        repo = "abhinavstechdev/xflot"
        channel = $Channel
        tag = $ReleaseTag
        version = $cargoVer
        build_number = $buildNum
        build_timestamp = $ts
        git_commit = $gitCommit
        data_schema_version = 2
        release_notes = $ReleaseNotes
        assets = @{
            setup_exe = Asset-Entry $distSetupExe "xflot-setup-x64.exe"
            portable_zip = Asset-Entry $zipPath "xflot-windows-x64-portable.zip"
            gui_exe = Asset-Entry $distGuiExe "xflot.exe"
            cli_exe = Asset-Entry (Join-Path $dist "xflot-cli.exe") "xflot-cli.exe"
        }
    }
    $relManifestPath = Join-Path $dist "xflot-release.json"
    $relManifest | ConvertTo-Json -Depth 6 | Out-File -Encoding utf8 $relManifestPath

    $sumsPath = Join-Path $dist "SHA256SUMS.txt"
    $sumLines = @()
    foreach ($assetPath in @($distSetupExe, $zipPath, $distGuiExe, (Join-Path $dist "xflot-cli.exe"), $relManifestPath)) {
        if (Test-Path $assetPath) {
            $h = (Get-FileHash -Path $assetPath -Algorithm SHA256).Hash.ToLowerInvariant()
            $n = Split-Path -Leaf $assetPath
            $sumLines += "$h  $n"
        }
    }
    $sumLines | Out-File -Encoding ascii $sumsPath

    Write-Host "Packaged Build $buildNum ($cargoVer, $Channel, $gitCommit):"
    Write-Host "  Installer EXE : $distSetupExe"
    Write-Host "  Portable ZIP  : $zipPath"
    Write-Host "  CLI Binary    : $(Join-Path $dist 'xflot-cli.exe')"
    Write-Host "  Release Meta  : $relManifestPath"
    Write-Host "  Checksums     : $sumsPath"
}
finally {
    Remove-Item Env:\XFLOT_EMBED_PAYLOAD_DIR -ErrorAction SilentlyContinue
    Pop-Location
}
