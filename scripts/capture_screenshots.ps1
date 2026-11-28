Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$root = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $root "target\release\xflot.exe"
$outDir = Join-Path $root "docs\screenshots"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds

function Capture-Region($name, $w, $h, $x, $y) {
    $bmp = New-Object System.Drawing.Bitmap($w, $h)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($x, $y, 0, 0, (New-Object System.Drawing.Size($w, $h)))
    $g.Dispose()
    $path = Join-Path $outDir "$name.png"
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    Write-Host "Saved $path"
}

foreach ($state in @("dormant", "compact", "split", "notification", "expanded")) {
    $p = Start-Process -FilePath $exe -ArgumentList "--demo-state", $state -PassThru
    Start-Sleep -Milliseconds 1200
    $capW = 600
    $capH = 260
    $capX = [int](($screen.Width - $capW) / 2)
    Capture-Region "state_$state" $capW $capH $capX 0
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 250
}

# Capture Settings window
$p = Start-Process -FilePath $exe -ArgumentList "--demo-state", "settings" -PassThru
Start-Sleep -Milliseconds 1400
Capture-Region "state_settings" 680 570 140 100
Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
