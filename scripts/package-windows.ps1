# Build the Windows artifacts: a portable zip and an NSIS installer.
#
# Both are produced because they serve different users: the zip is for people
# who want a single executable with no footprint, the installer is for people
# who expect Flint to appear in the Start menu and be uninstallable.
param(
    [string]$Version = "0.1.0",
    [string]$TargetDir = "target/release",
    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path "$TargetDir/flint.exe")) {
    throw "flint.exe not found in $TargetDir - build with --features flint-app/gui first"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

# --- portable zip ---------------------------------------------------------
$Stage = Join-Path $OutDir "portable"
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path $Stage | Out-Null
Copy-Item "$TargetDir/flint.exe" $Stage
Copy-Item "README.md" $Stage
Copy-Item "LICENSE" $Stage

$Zip = Join-Path $OutDir "Flint-$Version-windows-x64.zip"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path "$Stage/*" -DestinationPath $Zip
Remove-Item -Recurse -Force $Stage
Write-Host "built $Zip"

# --- NSIS installer -------------------------------------------------------
$Makensis = Get-Command makensis -ErrorAction SilentlyContinue
if (-not $Makensis) {
    Write-Host "makensis not found; skipping the installer (portable zip is still produced)"
    exit 0
}

& $Makensis `
    /DVERSION=$Version `
    /DSRCDIR="$((Resolve-Path $TargetDir).Path)" `
    /DOUTDIR="$((Resolve-Path $OutDir).Path)" `
    "packaging/windows/installer.nsi"

if ($LASTEXITCODE -ne 0) { throw "makensis failed with $LASTEXITCODE" }
Write-Host "built installer in $OutDir"
