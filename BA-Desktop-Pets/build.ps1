param([switch]$Offline, [switch]$Test, [switch]$NativeOnly, [string]$ExistingWinUiDirectory)

$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot 'rust/pet-core/build.ps1') -Product @PSBoundParameters
