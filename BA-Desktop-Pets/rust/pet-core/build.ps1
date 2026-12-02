param([switch]$Offline, [switch]$Test, [switch]$Product, [switch]$NativeOnly, [string]$ExistingWinUiDirectory)

$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$assetManifest = Join-Path $root 'assets/default-model.json'
$defaultModel = Get-Content -Raw -LiteralPath $assetManifest | ConvertFrom-Json
$defaultAsset = Join-Path $root "assets/$($defaultModel.file)"
if ((Get-FileHash -LiteralPath $defaultAsset -Algorithm SHA256).Hash -ne $defaultModel.sha256) {
    throw 'The default GLB differs from assets/default-model.json'
}
$output = Join-Path $root 'build-rust-pet'
$savedPath = $env:Path
$savedCargo = $env:CARGO_HOME
$savedRustFlags = $env:RUSTFLAGS
$savedTarget = $env:CARGO_TARGET_DIR
$savedNuGet = $env:NUGET_PACKAGES
$savedSource = $env:BA_DESKTOP_PETS_SOURCE
try {
    $env:BA_DESKTOP_PETS_SOURCE = $null
    if (Get-Command git -ErrorAction SilentlyContinue) {
        $commit = & git -C $root rev-parse HEAD 2>$null
        if ($LASTEXITCODE -eq 0) {
            $changes = & git -C $root status --porcelain
            if ($LASTEXITCODE -ne 0) { throw 'Cannot determine whether the source tree has local changes' }
            $env:BA_DESKTOP_PETS_SOURCE = $commit.Trim() + $(if ($changes) { '-dirty' } else { '' })
        }
    }
    $env:CARGO_TARGET_DIR = Join-Path $output 'cargo'
    $localTools = Join-Path $root '.tools'
    $gnu = Join-Path $localTools 'rustup/toolchains/stable-x86_64-pc-windows-gnu/bin'
    $mingw = Join-Path $localTools 'w64devkit/bin'
    $cargo = 'cargo'
    if ((Test-Path (Join-Path $gnu 'cargo.exe')) -and (Test-Path (Join-Path $mingw 'gcc.exe'))) {
        $env:Path = "$gnu;$mingw;$env:Path"
        if ($env:RUSTFLAGS -notmatch 'link-self-contained=') {
            $env:RUSTFLAGS = "$env:RUSTFLAGS -C link-self-contained=yes".Trim()
        }
        $cargo = Join-Path $gnu 'cargo.exe'
    }
    if ($Offline -and (Test-Path (Join-Path $localTools 'cargo/registry'))) {
        $env:CARGO_HOME = Join-Path $localTools 'cargo'
    }
    $flags = @('--manifest-path', (Join-Path $PSScriptRoot 'Cargo.toml'), '--locked', '--release')
    if ($Offline) { $flags += '--offline' }
    if ($Test) {
        & $cargo test @flags
        if ($LASTEXITCODE -ne 0) { throw 'Rust desktop tests failed' }
    }
    & $cargo build @flags
    if ($LASTEXITCODE -ne 0) { throw 'Rust desktop build failed' }

    $binary = Join-Path $output $(if ($Product) { 'product' } else { 'bin' })
    $models = Join-Path $binary 'model'
    New-Item -ItemType Directory -Force -Path $models | Out-Null
    $exe = Join-Path $binary $(if ($Product) { 'BA Desktop Pets.exe' } else { 'BA Desktop Pets-Rust.exe' })
    Copy-Item -LiteralPath (Join-Path $output 'cargo/release/ba-desktop-pets-core.exe') -Destination $exe
    Copy-Item -LiteralPath (Join-Path $output 'cargo/release/ba-desktop-pets-launcher.exe') -Destination $binary
    Copy-Item -LiteralPath $defaultAsset -Destination $models
    Copy-Item -LiteralPath $assetManifest -Destination $binary
    $winui = Join-Path $binary 'winui'
    if ($NativeOnly) {
        Write-Output $exe
        return
    }
    if ($ExistingWinUiDirectory) {
        $existing = [IO.Path]::GetFullPath($ExistingWinUiDirectory)
        if (!(Test-Path -LiteralPath (Join-Path $existing 'BaDesktopPets.Settings.exe'))) { throw 'WinUI executable is missing' }
        New-Item -ItemType Directory -Force -Path $winui | Out-Null
        Get-ChildItem -LiteralPath $existing -Force | Copy-Item -Recurse -Force -Destination $winui
    } else {
        $options = @()
        if ($Offline) { $options += '-p:NuGetAudit=false', '-p:RestoreIgnoreFailedSources=true' }
        $dotnet = Join-Path $localTools 'dotnet-winui/dotnet.exe'
        if (!(Test-Path -LiteralPath $dotnet)) { $dotnet = 'dotnet' }
        $nuget = Join-Path $localTools 'winui-nuget'
        if (!$env:NUGET_PACKAGES -and (Test-Path -LiteralPath $nuget)) { $env:NUGET_PACKAGES = $nuget }
        & $dotnet publish (Join-Path $root 'winui/BA-Desktop-Pets-Settings.csproj') -c Release -o $winui @options
        if ($LASTEXITCODE -ne 0) { throw 'WinUI build failed' }
    }
    if ($Product) {
        $metadataFlags = @('--manifest-path', (Join-Path $PSScriptRoot 'Cargo.toml'), '--locked', '--format-version', '1')
        if ($Offline) { $metadataFlags += '--offline' }
        $graph = & $cargo metadata @metadataFlags | ConvertFrom-Json
        if ($LASTEXITCODE -ne 0) { throw 'Cannot read Rust dependency licenses' }
        $licenses = Join-Path $binary 'licenses/rust'
        New-Item -ItemType Directory -Force -Path $licenses | Out-Null
        foreach ($dependency in ($graph.packages | Where-Object source)) {
            $destination = Join-Path $licenses ($dependency.name+'-'+$dependency.version)
            New-Item -ItemType Directory -Force -Path $destination | Out-Null
            Get-ChildItem -LiteralPath (Split-Path $dependency.manifest_path) -File |
                Where-Object Name -Match '^(license|licence|copying|notice)([._-]|$)' |
                Copy-Item -Destination $destination -Force
        }
        $graph.packages | Where-Object source | Sort-Object name | ForEach-Object {
            "$($_.name) $($_.version) | $($_.license) | $($_.repository)"
        } | Set-Content -LiteralPath (Join-Path $licenses 'dependencies.txt') -Encoding utf8
    }
    Write-Output $exe
} finally {
    $env:Path = $savedPath
    $env:CARGO_HOME = $savedCargo
    $env:RUSTFLAGS = $savedRustFlags
    $env:CARGO_TARGET_DIR = $savedTarget
    $env:NUGET_PACKAGES = $savedNuGet
    $env:BA_DESKTOP_PETS_SOURCE = $savedSource
}
