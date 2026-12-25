# Builds Sextant for Windows and packages it two ways:
#
#   dist\sextant-<version>-x86_64-windows.zip         portable: unzip anywhere, run sextant.exe
#   dist\sextant-<version>-x86_64-windows-setup.exe   installer (per user, no administrator rights)
#
# Needs the MSVC build tools and Rust. The installer is made when Inno Setup's ISCC.exe is found
# (it is preinstalled on GitHub's Windows runners; otherwise `winget install JRSoftware.InnoSetup`).
#
#   pwsh packaging\windows\package.ps1
#   pwsh packaging\windows\package.ps1 -SkipBuild     package an existing target\...\sextant.exe
param([switch]$SkipBuild)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
Set-Location $root

$manifest = Get-Content Cargo.toml -Raw
if ($manifest -notmatch '(?ms)^\[workspace\.package\].*?^version = "([^"]+)"') { throw 'cannot read the version from Cargo.toml' }
$version = $Matches[1]
$target = 'x86_64-pc-windows-msvc'

if (-not $SkipBuild) {
    # aws-lc (TLS) ships prebuilt assembly objects, so NASM does not have to be installed.
    if (-not $env:AWS_LC_SYS_PREBUILT_NASM) { $env:AWS_LC_SYS_PREBUILT_NASM = '1' }
    cargo build --release --locked -p sextant --target $target
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
}
$exe = Join-Path $root "target\$target\release\sextant.exe"
if (-not (Test-Path $exe)) { throw "$exe was not built" }

$name = "sextant-$version-x86_64-windows"
$dist = Join-Path $root 'dist'
$stage = Join-Path $dist $name
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item $exe $stage
Copy-Item LICENSE (Join-Path $stage 'LICENSE.txt')
Copy-Item NOTICE.md, README.md $stage
Copy-Item docs\WINDOWS.md $stage

$zip = Join-Path $dist "$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path $stage -DestinationPath $zip
Write-Host $zip

$iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
if (-not $iscc) {
    $iscc = @("${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe") |
        Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
}
if ($iscc) {
    & $iscc "/DAppVersion=$version" "/DStage=$stage" "/DOutDir=$dist" "/DOutName=$name-setup" (Join-Path $PSScriptRoot 'sextant.iss')
    if ($LASTEXITCODE -ne 0) { throw 'Inno Setup failed' }
    Write-Host (Join-Path $dist "$name-setup.exe")
} else {
    Write-Warning 'Inno Setup (ISCC.exe) was not found: only the zip was made.'
}

Remove-Item -Force (Join-Path $dist "$name*.sha256")
(Get-ChildItem $dist -File -Filter "$name*") | ForEach-Object {
    $hash = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower()
    "$hash  $($_.Name)" | Set-Content -Encoding ascii "$($_.FullName).sha256"
}
