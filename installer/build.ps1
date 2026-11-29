# Builds the Windows installer (.msi) and the portable .zip from an
# executable that is already built.
#
#   pwsh installer/build.ps1 [-Exe target\release\drawpaint.exe] [-OutDir dist]
#
# Needs the .NET SDK. The WiX Toolset is installed as a .NET tool the first
# time, pinned to the version this installer was written for.

param(
    [string]$Exe = "target\release\drawpaint.exe",
    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not (Test-Path $Exe)) {
    throw "No se encuentra $Exe. Compila antes con: cargo build --release -p drawpaint"
}

# The version comes from the workspace, so it cannot drift from the program.
$metadata = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json
$version = ($metadata.packages | Where-Object { $_.name -eq "drawpaint" }).version
if (-not $version) { throw "No se pudo leer la versión de Cargo." }

$wixVersion = "5.0.2"
$tools = Join-Path $root "target\wix-tools"
$wix = Join-Path $tools "wix.exe"
if (-not (Test-Path $wix)) {
    dotnet tool install wix --version $wixVersion --tool-path $tools
    if ($LASTEXITCODE -ne 0) { throw "No se pudo instalar WiX." }
}

New-Item -ItemType Directory -Force $OutDir | Out-Null
$msi = Join-Path $OutDir "drawpaint-$version-windows-x64.msi"
& $wix build installer\drawpaint.wxs -arch x64 `
    -b assets `
    -d "Version=$version" -d "Exe=$Exe" -d "License=LICENSE" `
    -o $msi
if ($LASTEXITCODE -ne 0) { throw "WiX no pudo crear el instalador." }

# The portable version: the same program, with nothing to install.
$stage = Join-Path $OutDir "portable"
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item $Exe (Join-Path $stage "drawpaint.exe")
Copy-Item LICENSE (Join-Path $stage "LICENSE.txt")
Copy-Item README.md (Join-Path $stage "README.md")
$zip = Join-Path $OutDir "drawpaint-$version-windows-x64-portable.zip"
Remove-Item -Force $zip -ErrorAction SilentlyContinue
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip
Remove-Item -Recurse -Force $stage

Write-Host "Instalador: $msi"
Write-Host "Portable:   $zip"
