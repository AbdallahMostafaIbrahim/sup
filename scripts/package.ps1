<#
.SYNOPSIS
Builds Sup, runs the checks and writes per-user installers to dist\.

.EXAMPLE
.\scripts\package.ps1                  # offline flavor
.\scripts\package.ps1 -Flavor live     # live flavor
.\scripts\package.ps1 -Flavor both -SkipChecks

.EXAMPLE
.\scripts\package.ps1 -Flavor both -UpdateKey "$env:USERPROFILE\.sup-release\update-key"

.NOTES
Also writes dist\sup-update.json, the update manifest for every installer
of this version in dist\. With -UpdateKey, or SUP_UPDATE_KEY naming a key
file, it signs it into dist\sup-update.json.sig. The key must live outside
the repository. See docs\release.md.
#>
[CmdletBinding()]
param(
    [ValidateSet('offline', 'live', 'both')]
    [string]$Flavor = 'offline',
    # Skips format, lint and tests. Use only for a quick local rebuild.
    # release.yml passes it because its other jobs run the checks.
    [switch]$SkipChecks,
    # Path to ISCC.exe when Inno Setup is not in a standard folder.
    [string]$Iscc,
    # The private update key file. Defaults to the SUP_UPDATE_KEY variable.
    [string]$UpdateKey = $env:SUP_UPDATE_KEY,
    # The GitHub repository the release goes to, for download links.
    [string]$Repo = 'AbdallahMostafaIbrahim/sup'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# Runs a native command and stops on a non-zero exit code. Windows
# PowerShell 5.1 turns native stderr into errors under 'Stop', so relax it.
function Invoke-Step {
    param([string]$Name, [scriptblock]$Command)
    Write-Host "==> $Name" -ForegroundColor Cyan
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Command } finally { $ErrorActionPreference = $saved }
    if ($LASTEXITCODE -ne 0) { throw "$Name failed with exit code $LASTEXITCODE" }
}

function Find-Iscc {
    if ($Iscc) { return $Iscc }
    $command = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
    )
    foreach ($path in $candidates) {
        if ($path -and (Test-Path $path)) { return $path }
    }
    throw 'Inno Setup 6 was not found. Install it with: winget install JRSoftware.InnoSetup --scope user'
}

# OpenSSL for SQLCipher builds with Strawberry Perl.
foreach ($dir in 'C:\Strawberry\perl\bin', 'C:\Strawberry\c\bin') {
    if ((Test-Path $dir) -and ($env:PATH -notlike "*$dir*")) { $env:PATH = "$dir;$env:PATH" }
}

# The workspace version in Cargo.toml is the only version source.
$metadata = cargo metadata --no-deps --format-version 1 --locked | ConvertFrom-Json
$version = ($metadata.packages | Where-Object { $_.name -eq 'sup' }).version
if (-not $version) { throw 'Could not read the sup package version.' }
# Windows version resources need four numbers, so drop any pre-release tag.
$core = ($version -split '[-+]')[0]
$numeric = "$core.0"
Write-Host "Sup $version" -ForegroundColor Green

$flavors = if ($Flavor -eq 'both') { @('offline', 'live') } else { @($Flavor) }
$iscc = Find-Iscc
$dist = Join-Path $root 'dist'
$stage = Join-Path $dist 'stage'
New-Item -ItemType Directory -Force $stage | Out-Null

if (-not $SkipChecks) {
    Invoke-Step 'Format' { cargo fmt --all --check }
    Invoke-Step 'Lint' { cargo clippy --release --locked --workspace --all-targets -- -D warnings }
    if ($flavors -contains 'live') {
        Invoke-Step 'Lint the live build' { cargo clippy --release --locked -p sup --features live -- -D warnings }
    }
    if (Get-Command cargo-nextest -ErrorAction SilentlyContinue) {
        Invoke-Step 'Test' { cargo nextest run --release --workspace --locked }
    } else {
        Write-Warning 'cargo-nextest is missing. Using cargo test.'
        Invoke-Step 'Test' { cargo test --release --workspace --locked }
    }
    # The adapter's tests need whatsapp-rust, which the workspace run leaves out.
    if ($flavors -contains 'live') {
        Invoke-Step 'Test the adapter' { cargo test --release --locked -p sup-wa --features whatsapp }
    }
}

# Third-party notices ship inside the installer. cargo-about regenerates
# them, and the build fails if a dependency uses a license not accepted in
# about.toml. Without cargo-about, the committed file is used.
$notices = Join-Path $root 'THIRD_PARTY_NOTICES.html'
if (Get-Command cargo-about -ErrorAction SilentlyContinue) {
    Invoke-Step 'Third-party notices' {
        cargo about generate --locked --all-features -m apps\desktop\Cargo.toml -c packaging\about.toml -o $notices packaging\about.hbs
    }
} elseif (-not (Test-Path $notices)) {
    throw 'THIRD_PARTY_NOTICES.html is missing. Install cargo-about: cargo install --locked cargo-about --features cli'
} else {
    Write-Warning 'cargo-about is missing. Using the committed THIRD_PARTY_NOTICES.html.'
}

$installers = @()
foreach ($f in $flavors) {
    $features = if ($f -eq 'live') { @('--features', 'live') } else { @() }
    Invoke-Step "Build $f" { cargo build --release --locked -p sup @features }

    # Both flavors write target\release\sup.exe, so stage a copy per flavor.
    $exe = Join-Path $stage "$f\sup.exe"
    New-Item -ItemType Directory -Force (Split-Path $exe) | Out-Null
    Copy-Item (Join-Path $root 'target\release\sup.exe') $exe -Force

    # The symbols name the functions in a crash report. Only the PDB of this
    # exact build works. See docs\crash-reports.md.
    $symbols = Join-Path $dist "Sup-$version-$f-symbols.zip"
    Compress-Archive -Path (Join-Path $root 'target\release\sup.pdb') -DestinationPath $symbols -Force

    # build.rs renders the icon from assets\icon.svg into its OUT_DIR.
    $icon = Get-ChildItem (Join-Path $root 'target\release\build') -Recurse -Filter sup.ico |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (-not $icon) { throw 'sup.ico was not found under target\release\build.' }

    $defines = @(
        "/DAppVersion=$version",
        "/DNumericVersion=$numeric",
        "/DFlavor=$f",
        "/DSourceExe=$exe",
        "/DIconFile=$($icon.FullName)",
        "/DNotices=$notices",
        "/O$dist"
    )
    Invoke-Step "Installer $f" { & $iscc /Q @defines (Join-Path $root 'packaging\sup.iss') }
    $installers += Join-Path $dist "Sup-$version-$f-setup.exe"
}

# Signing goes here once there is a certificate. See docs\release.md.

$sums = foreach ($path in $installers) {
    $hash = (Get-FileHash -Algorithm SHA256 $path).Hash.ToLowerInvariant()
    "$hash  $(Split-Path -Leaf $path)"
}
$sumsFile = Join-Path $dist "Sup-$version-SHA256SUMS.txt"
# Keep hashes for flavors built in earlier runs of the same version.
$previous = @()
if (Test-Path $sumsFile) {
    $names = $installers | ForEach-Object { Split-Path -Leaf $_ }
    $previous = Get-Content $sumsFile | Where-Object { $names -notcontains ($_ -split '\s+', 2)[1] }
}
@($previous) + @($sums) | Sort-Object { ($_ -split '\s+', 2)[1] } | Set-Content -Encoding ascii $sumsFile

# The update manifest names each installer of this version with its size,
# hash and download link. Sup installs nothing without a valid signature.
$manifest = Join-Path $dist 'sup-update.json'
Remove-Item "$manifest.sig" -ErrorAction SilentlyContinue
$tag = "v$version"
Invoke-Step 'Update manifest' {
    cargo run --release --locked -q -p sup-update --bin sup-release -- manifest `
        --version $version --dist $dist `
        --base-url "https://github.com/$Repo/releases/download/$tag" `
        --notes "https://github.com/$Repo/releases/tag/$tag"
}
if ($UpdateKey) {
    if (-not (Test-Path -PathType Leaf $UpdateKey)) { throw "The update key $UpdateKey does not exist." }
    $keyPath = (Resolve-Path $UpdateKey).Path
    if ($keyPath.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) {
        throw 'The update key is inside the repository. Move it out, for example to %USERPROFILE%\.sup-release.'
    }
    Invoke-Step 'Sign the update manifest' {
        cargo run --release --locked -q -p sup-update --bin sup-release -- sign --key $keyPath $manifest
    }
} else {
    Write-Warning 'No update key. dist\sup-update.json is unsigned, so Sup will not offer this release as an update.'
}

Write-Host ''
Write-Host 'SHA-256' -ForegroundColor Green
$sums | ForEach-Object { Write-Host $_ }
Write-Host "Written to $sumsFile"
