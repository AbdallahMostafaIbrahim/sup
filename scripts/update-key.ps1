<#
.SYNOPSIS
Generates the Ed25519 key pair that signs Sup's update manifests.

.DESCRIPTION
Writes the private key to -Path, outside the repository, and prints the
public key as the Rust line to paste into crates\sup-update\src\key.rs.
It refuses to replace an existing key: installed copies trust only the
key they were built with. See docs\release.md.

.EXAMPLE
.\scripts\update-key.ps1

.EXAMPLE
.\scripts\update-key.ps1 -Path D:\keys\sup-update-key
#>
[CmdletBinding()]
param(
    [string]$Path = (Join-Path $env:USERPROFILE '.sup-release\update-key')
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$saved = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
try {
    cargo run --release --locked -q -p sup-update --bin sup-release -- keygen $Path
} finally {
    $ErrorActionPreference = $saved
}
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# Only this Windows account may read the key.
icacls $Path /inheritance:r /grant:r "$($env:USERNAME):F" | Out-Null
if ($LASTEXITCODE -ne 0) { Write-Warning "Could not restrict access to $Path. Check its permissions." }
