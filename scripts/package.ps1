# Packages portable release and creates a lightweight PowerShell installer
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $root "target\release\xflot.exe"
if (-not (Test-Path $exe)) {
    throw "Release binary not found at $exe. Run 'cargo build --release' first."
}

$dist = Join-Path $root "dist"
$portableDir = Join-Path $dist "xflot-portable"
New-Item -ItemType Directory -Force -Path $portableDir | Out-Null

Copy-Item $exe (Join-Path $portableDir "xflot.exe") -Force
# Empty xflot.toml enables portable mode (config stored next to exe)
if (-not (Test-Path (Join-Path $portableDir "xflot.toml"))) {
    "# Portable xflot configuration`n" | Out-File -Encoding utf8 (Join-Path $portableDir "xflot.toml")
}
Copy-Item (Join-Path $root "README.md") (Join-Path $portableDir "README.md") -Force

$zipPath = Join-Path $dist "xflot-windows-x64-portable.zip"
if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
Compress-Archive -Path "$portableDir\*" -DestinationPath $zipPath

# Lightweight per-user installer script (no admin required)
$installer = @'
$ErrorActionPreference = "Stop"
$installDir = Join-Path $env:LOCALAPPDATA "Programs\xflot"
New-Item -ItemType Directory -Force -Path $installDir | Out-Null
Copy-Item (Join-Path $PSScriptRoot "xflot.exe") (Join-Path $installDir "xflot.exe") -Force
$shell = New-Object -ComObject WScript.Shell
$lnk = $shell.CreateShortcut((Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\xflot.lnk"))
$lnk.TargetPath = Join-Path $installDir "xflot.exe"
$lnk.Save()
Write-Host "Installed xflot to $installDir and added Start Menu shortcut."
'@
$installer | Out-File -Encoding utf8 (Join-Path $dist "install-xflot.ps1")
Copy-Item $exe (Join-Path $dist "xflot.exe") -Force

Write-Host "Packaged:"
Write-Host "  Portable ZIP : $zipPath"
Write-Host "  Installer    : $(Join-Path $dist 'install-xflot.ps1')"
