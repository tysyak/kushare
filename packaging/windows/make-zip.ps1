# Arma kushare-<versión>-windows-x86_64.zip con los binarios de
# target\release. Uso: packaging\windows\make-zip.ps1 <versión>
param([Parameter(Mandatory = $true)][string]$Version)
$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\..\.."
$stage = Join-Path $root "dist\kushare-$Version"
Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
foreach ($b in "kushare", "kushare-gui", "kushare-tui") {
    Copy-Item "$root\target\release\$b.exe" $stage
}
Copy-Item "$root\packaging\common\kushare.png" $stage
Copy-Item "$root\LICENSE" $stage
Copy-Item "$root\packaging\windows\LEEME.txt" $stage
$zip = Join-Path $root "dist\kushare-$Version-windows-x86_64.zip"
Remove-Item $zip -ErrorAction SilentlyContinue
Compress-Archive -Path "$stage\*" -DestinationPath $zip
Write-Output $zip
