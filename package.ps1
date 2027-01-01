# Build and verify the Windows installer and portable ZIP. No user folders are staged.
param([switch]$NoBuild, [string]$OutputDirectory = '')
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath $PSScriptRoot
$originalHome = $env:REPLAY_HOME
$stage = $null
try {
    if (-not $NoBuild) {
        & (Join-Path $PSScriptRoot 'c.ps1') release replay
        if ($LASTEXITCODE) { throw "cargo build failed ($LASTEXITCODE)" }
    }
    $manifest = & cargo metadata --no-deps --format-version 1 --locked --offline
    if ($LASTEXITCODE) { throw 'Cargo metadata failed.' }
    $metadata = $manifest | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object name -eq 'replay').version -replace '\.0$',''
    $exe = Join-Path $metadata.target_directory 'release\replay.exe'
    if (-not $version -or (Get-Item -LiteralPath $exe).VersionInfo.ProductVersion -ne $version) {
        throw 'Rebuild replay.exe. The embedded version must match the Cargo workspace.'
    }
    $bytes = [IO.File]::ReadAllBytes($exe)
    $ascii = [Text.Encoding]::UTF8.GetString($bytes)
    foreach ($path in @($env:USERPROFILE,$PSScriptRoot,$env:CARGO_HOME)) {
        if ($path -and $path.Length -gt 4 -and $ascii.IndexOf($path,[StringComparison]::OrdinalIgnoreCase) -ge 0) {
            throw 'The binary still contains a local build path. Rebuild via c.ps1 release.'
        }
    }
    if (-not $OutputDirectory) { $OutputDirectory = Join-Path $PSScriptRoot 'dist' }
    $dist = [IO.Directory]::CreateDirectory($OutputDirectory).FullName
    $stage = Join-Path $dist ('stage-' + [Guid]::NewGuid().ToString('N'))
    $payload = Join-Path $stage 'app'
    $env:REPLAY_HOME = Join-Path $stage 'settings'
    $av = 'avcodec-62','avfilter-11','avformat-62','avutil-60','swresample-6','swscale-9'
    $notices = 'FFmpeg','HardwareEncoders','LGPL-2.1','RustCrates'
    [void][IO.Directory]::CreateDirectory("$payload\av")
    [void][IO.Directory]::CreateDirectory("$payload\licenses")
    Copy-Item -LiteralPath $exe -Destination "$payload\replay.exe"
    foreach ($name in $av) {
        Copy-Item -LiteralPath "$PSScriptRoot\av\$name.dll" -Destination "$payload\av"
    }
    foreach ($name in $notices) {
        Copy-Item -LiteralPath "$PSScriptRoot\licenses\$name.txt" -Destination "$payload\licenses"
    }
    Copy-Item -LiteralPath "$PSScriptRoot\LICENSE" -Destination "$payload\licenses\RePlay.txt"
    $setup = "$stage\RePlay-Setup-$version.exe"
    $zip = "$stage\RePlay-$version-portable.zip"
    $p = Start-Process -FilePath $exe -ArgumentList '--pack', ('"' + $payload + '"'), ('"' + $setup + '"') -WindowStyle Hidden -Wait -PassThru
    if ($p.ExitCode) { throw "Could not pack the release ($($p.ExitCode))" }
    $p = Start-Process -FilePath $setup -ArgumentList '--verify-package', ('"' + $payload + '"') -WindowStyle Hidden -Wait -PassThru
    if ($p.ExitCode) { throw 'The installer did not reproduce the staged files byte for byte.' }

    [IO.File]::WriteAllBytes("$payload\portable",[byte[]]@())
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::CreateFromDirectory($payload,$zip,[IO.Compression.CompressionLevel]::Optimal,$false)
    $extracted = Join-Path $stage 'check'
    [IO.Compression.ZipFile]::ExtractToDirectory($zip,$extracted)
    $contents = @(Get-ChildItem -LiteralPath $payload -File -Recurse)
    if ($contents.Count -ne 13 -or @(Get-ChildItem -LiteralPath $extracted -File -Recurse).Count -ne 13) {
        throw 'Unexpected package contents.'
    }
    foreach ($file in $contents) {
        $name = $file.FullName.Substring($payload.Length + 1)
        $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash
        if ((Get-FileHash -LiteralPath (Join-Path $extracted $name) -Algorithm SHA256).Hash -ne $hash) {
            throw "Portable archive mismatch in $name"
        }
    }
    $sums = foreach ($file in @($setup,$zip)) {
        $name = [IO.Path]::GetFileName($file)
        $destination = Join-Path $dist $name
        Copy-Item -LiteralPath $file -Destination $destination -Force
        $hash = (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  $name"
    }
    [IO.File]::WriteAllLines((Join-Path $dist 'SHA256SUMS.txt'),[string[]]$sums,[Text.Encoding]::ASCII)
    $sums
} finally {
    $env:REPLAY_HOME = $originalHome
    if ($stage -and (Test-Path -LiteralPath $stage)) {
        $entry = Get-Item -LiteralPath $stage
        if ($entry.Parent.FullName -eq $dist -and $entry.Name -match '^stage-[a-f0-9]{32}$' -and -not $entry.LinkType) {
            Remove-Item -LiteralPath $entry.FullName -Recurse -Force
        }
    }
    Pop-Location
}
