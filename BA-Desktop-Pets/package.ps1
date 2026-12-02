param([switch]$Offline, [switch]$SkipBuild, [string]$OutputDirectory)

$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot 'rust/pet-core/package.ps1') @PSBoundParameters
