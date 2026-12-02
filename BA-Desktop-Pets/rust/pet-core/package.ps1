param([switch]$Offline, [switch]$SkipBuild, [string]$OutputDirectory)

$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
if (!$SkipBuild) { & (Join-Path $PSScriptRoot 'build.ps1') -Product -Offline:$Offline }
$build = Join-Path $root 'build-rust-pet/product'
$defaultModel = Get-Content -Raw -LiteralPath (Join-Path $root 'assets/default-model.json') | ConvertFrom-Json
$builtModel = Get-Content -Raw -LiteralPath (Join-Path $build 'default-model.json') | ConvertFrom-Json
$defaultAsset = Join-Path $build "model/$($defaultModel.file)"
if ($builtModel.file -ne $defaultModel.file -or $builtModel.sha256 -ne $defaultModel.sha256 -or
    (Get-FileHash -LiteralPath $defaultAsset -Algorithm SHA256).Hash -ne $defaultModel.sha256) {
    throw 'Rebuild the desktop app before packaging the new default model'
}
$dist = if ($OutputDirectory) { [IO.Path]::GetFullPath($OutputDirectory) } else { Join-Path $root 'build-rust-pet/packages' }
$core = Join-Path $build 'BA Desktop Pets.exe'
$stub = Join-Path $build 'ba-desktop-pets-launcher.exe'
$coreInfo = (Get-Item -LiteralPath $core).VersionInfo
$stubInfo = (Get-Item -LiteralPath $stub).VersionInfo
$version = $coreInfo.ProductVersion
if ($version -notmatch '^\d+\.\d+\.\d+$' -or $stubInfo.ProductVersion -ne $version) {
    throw 'The Rust core and launcher need matching product versions'
}
if (!(Test-Path -LiteralPath (Join-Path $build 'winui/BaDesktopPets.Settings.exe'))) { throw 'The WinUI application is missing' }
$prefix = "BA-Desktop-Pets-$version"
$source = $coreInfo.Comments
if ($source -notmatch '^[0-9a-f]{40}(-dirty)?$' -or $stubInfo.Comments -ne $source) {
    throw 'Rebuild the Rust core and launcher together to record their source revision'
}
$sourceCommit = $source.Substring(0,40)
$sourceDirty = $source.EndsWith('-dirty')
$destination = Join-Path $dist $prefix
if (Test-Path -LiteralPath $destination) { throw "Package directory already exists: $destination" }
New-Item -ItemType Directory -Force -Path $dist | Out-Null
$temp = Join-Path $dist ('.package-' + [guid]::NewGuid().ToString('N'))
$stage = Join-Path $temp 'portable'
New-Item -ItemType Directory -Path $temp,$stage | Out-Null
try {
    Copy-Item -LiteralPath $core -Destination $stage
    foreach ($directory in @('winui','licenses')) {
        Copy-Item -LiteralPath (Join-Path $build $directory) -Destination $stage -Recurse
    }
    $models = Join-Path $stage 'model'
    New-Item -ItemType Directory -Path $models | Out-Null
    Copy-Item -LiteralPath $defaultAsset -Destination $models
    $readme = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'README.md')
    foreach ($document in @('CREDITS.md','LICENSE.md','NOTICE.md')) {
        Copy-Item -LiteralPath (Join-Path $root $document) -Destination $stage
        $readme = $readme.Replace("(../../$document)", "($document)")
    }
    Copy-Item -LiteralPath (Join-Path $root 'licenses/GPL-3.0-only.txt') -Destination (Join-Path $stage 'licenses')
    Copy-Item -LiteralPath (Join-Path $root 'licenses/NOTICE.txt') -Destination (Join-Path $stage 'licenses')
    $docs = Join-Path $stage 'docs'
    New-Item -ItemType Directory -Path $docs | Out-Null
    Copy-Item -LiteralPath (Join-Path $root 'docs/LICENSE-SCOPE.md') -Destination $docs
    Set-Content -LiteralPath (Join-Path $stage 'README.md') -Value $readme -Encoding utf8 -NoNewline
    $entries = @(Get-ChildItem -LiteralPath $stage -File -Recurse | Sort-Object FullName | ForEach-Object {
        [ordered]@{ path=[IO.Path]::GetRelativePath($stage,$_.FullName).Replace('\','/'); size=$_.Length;
            sha256=(Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash }
    })
    [ordered]@{ product='BA Desktop Pets'; version=$version; sourceCommit=$sourceCommit; sourceDirty=$sourceDirty; engine='rust-opengl'; architecture='x64'; defaultModel=$defaultModel.file; files=$entries } |
        ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $stage 'release.json') -Encoding utf8
    $files = @(Get-ChildItem -LiteralPath $stage -File -Recurse | Sort-Object FullName)
    $directive = Join-Path $temp 'package.ddf'
    $settings = @('.OPTION EXPLICIT','.Set Cabinet=ON','.Set Compress=ON','.Set CompressionType=LZX',
        '.Set CompressionMemory=21','.Set MaxDiskSize=0','.Set CabinetNameTemplate=payload.cab',
        '.Set DiskDirectoryTemplate=..','.Set RptFileName=..\package.rpt','.Set InfFileName=..\package.inf')
    $paths = foreach ($file in $files) {
        $relative = [IO.Path]::GetRelativePath($stage,$file.FullName)
        '"{0}" "{0}"' -f $relative
    }
    ($settings + $paths) | Set-Content -LiteralPath $directive -Encoding ascii
    Push-Location -LiteralPath $stage
    try {
        & (Join-Path $env:SystemRoot 'System32/makecab.exe') /v0 /f $directive *> (Join-Path $temp 'makecab.log')
        if ($LASTEXITCODE -ne 0) { throw ('Windows Cabinet compression failed: '+(Get-Content -LiteralPath (Join-Path $temp 'makecab.log') -Tail 8)) }
    } finally { Pop-Location }
    $cab = Join-Path $temp 'payload.cab'
    $sum = (Get-FileHash -LiteralPath $cab -Algorithm SHA256).Hash
    $exe = Join-Path $temp "$prefix-x64.exe"
    $zip = Join-Path $temp "$prefix-portable-x64.zip"
    $stream = [IO.File]::Create($exe)
    $footer = [IO.BinaryWriter]::new($stream)
    try {
        foreach ($file in @($stub,$cab)) {
            $inputFile = [IO.File]::OpenRead($file)
            try { $inputFile.CopyTo($stream) } finally { $inputFile.Dispose() }
        }
        $footer.Write([byte[]][Text.Encoding]::ASCII.GetBytes("BAPET01`0"))
        $footer.Write([uint64](Get-Item -LiteralPath $stub).Length)
        $footer.Write([uint64](Get-Item -LiteralPath $cab).Length)
        $footer.Write([uint64](($files | Measure-Object -Property Length -Sum).Sum))
        $footer.Write([byte[]][Convert]::FromHexString($sum))
    } finally { $footer.Dispose() }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::CreateFromDirectory($stage,$zip,[IO.Compression.CompressionLevel]::Optimal,$false)
    $finished = Join-Path $temp 'finished'
    New-Item -ItemType Directory -Path $finished | Out-Null
    foreach ($file in @($exe,$zip)) {
        $name = [IO.Path]::GetFileName($file)
        Move-Item -LiteralPath $file -Destination (Join-Path $finished $name)
        $digest = (Get-FileHash -LiteralPath (Join-Path $finished $name) -Algorithm SHA256).Hash.ToLowerInvariant()
        "$digest  $name" | Set-Content -LiteralPath (Join-Path $finished "$name.sha256") -Encoding ascii
    }
    Move-Item -LiteralPath $finished -Destination $destination
    Write-Output $destination
} finally {
    $actual = (Resolve-Path -LiteralPath $temp).Path
    $parent = (Resolve-Path -LiteralPath $dist).Path
    if ([IO.Path]::GetDirectoryName($actual) -eq $parent -and [IO.Path]::GetFileName($actual).StartsWith('.package-')) {
        Remove-Item -LiteralPath $actual -Recurse -Force
    }
}
