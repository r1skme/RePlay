# Native Windows build. Run from PowerShell with the stable Rust MSVC toolchain.
param(
    [ValidateSet('check','test','notest','side','build','release','clippy','bench')][string]$what='check',
    [string]$crate='',
    [string]$filter=''
)
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
$names = 'Path','CARGO_BUILD_JOBS','CARGO_ENCODED_RUSTFLAGS','REPLAY_AV','REPLAY_HOME','REPLAY_TEST_SILENT','REPLAY_NO_CLIPBOARD'
$old = @{}
foreach ($name in $names) { $old[$name] = [Environment]::GetEnvironmentVariable($name) }
try {
    if (-not (Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
        throw 'Install the stable Rust toolchain from https://rustup.rs and restart PowerShell.'
    }
    $hostLine = rustc -vV | Select-String '^host:'
    if ($hostLine -match 'windows-msvc') {
        if (-not (Get-Command rc.exe -ErrorAction SilentlyContinue)) {
            $sdk = Get-ChildItem -Path "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\rc.exe" -File |
                Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
            if (-not $sdk) { throw 'Windows SDK 10 or 11 is required (rc.exe).' }
            $env:Path = "$($sdk.DirectoryName);$env:Path"
        }
    } elseif ($hostLine -match 'windows-gnu') {
        if (-not (Get-Command windres.exe -ErrorAction SilentlyContinue)) { throw 'Add w64devkit\bin to PATH.' }
    } else { throw 'A Windows host is required.' }
    if ($env:REPLAY_JOBS) { $env:CARGO_BUILD_JOBS = $env:REPLAY_JOBS }
    elseif (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '4' }
    $env:REPLAY_AV = Join-Path $PSScriptRoot 'av'
    if ($what -eq 'release') {
        # Paths in panic and assertion messages survive symbol stripping. Keep
        # the crate name and file, and omit the build machine's user profile.
        $separator = [char]31
        $flags = @()
        if ($env:CARGO_ENCODED_RUSTFLAGS) {
            $flags += $env:CARGO_ENCODED_RUSTFLAGS.Split($separator)
        } elseif ($env:RUSTFLAGS) {
            $flags += $env:RUSTFLAGS.Split(' ',[StringSplitOptions]::RemoveEmptyEntries)
        }
        $cargoHome = if ($env:CARGO_HOME) { [IO.Path]::GetFullPath($env:CARGO_HOME) } else { Join-Path $env:USERPROFILE '.cargo' }
        $flags += "--remap-path-prefix=$env:USERPROFILE=/build"
        $flags += "--remap-path-prefix=$PSScriptRoot=/replay"
        $flags += "--remap-path-prefix=$cargoHome=/cargo"
        $env:CARGO_ENCODED_RUSTFLAGS = $flags -join $separator
    }
    $scope = if ($crate -eq 'rest') { @('--workspace','--exclude','replay-engine') } elseif ($crate) { @('-p',$crate) } else { @('--workspace') }
    $argsList = @(switch ($what) {
        'check' { 'check','--all-targets' }
        'test' { 'test' }
        'notest' { 'test','--no-run' }
        'side' { 'test','--no-fail-fast' }
        'build' { 'build' }
        'release' { 'build','--release' }
        'clippy' { 'clippy','--all-targets' }
        'bench' { 'run','--release','--example','export_bench' }
    })
    $argsList += '--locked'
    if ($what -eq 'bench') {
        if (-not $crate) { throw 'Usage: .\c.ps1 bench <synthetic 1080p60 mp4>' }
        $argsList += @('-p','replay-engine','--',$crate)
    } else { $argsList += $scope }
    if ($what -in 'test','side') {
        $env:REPLAY_NO_CLIPBOARD = '1'
        $env:REPLAY_TEST_SILENT = '1'
        $env:REPLAY_HOME = Join-Path $env:TEMP "replay-ci-$PID"
        $argsList += @('--','--test-threads=1')
        if ($filter) { $argsList += @('--nocapture',$filter) }
    }
    if ($what -eq 'clippy') { $argsList += @('--','-D','warnings') }
    & cargo @argsList
    $rc = $LASTEXITCODE
} finally {
    foreach ($name in $names) { [Environment]::SetEnvironmentVariable($name, $old[$name]) }
    Pop-Location
}
exit $rc
