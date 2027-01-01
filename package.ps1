# Makes what users download: dist\RePlay-Setup-<version>.exe and dist\RePlay-<version>-portable.zip.
# .\package.ps1           builds the program first
# .\package.ps1 -NoBuild  takes the one from the last release build
param([switch]$NoBuild)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
if (-not $NoBuild) {
  & .\c.ps1 release
  if ($LASTEXITCODE) { exit $LASTEXITCODE }
}
$exe = "$PSScriptRoot\target\release\replay.exe"
$version = [regex]::Match([IO.File]::ReadAllText("$PSScriptRoot\Cargo.toml"), 'version = "([^"]+)"').Groups[1].Value
$dist = "$PSScriptRoot\dist"
$stage = "$dist\stage"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force "$stage\av", "$stage\licenses" | Out-Null
Copy-Item $exe $stage
Copy-Item "$PSScriptRoot\av\*.dll" "$stage\av"
Copy-Item "$PSScriptRoot\licenses\*.txt" "$stage\licenses"
Copy-Item -LiteralPath "$PSScriptRoot\LICENSE" -Destination "$stage\licenses\RePlay.txt"

$setup = "$dist\RePlay-Setup-$version.exe"
$p = Start-Process $exe -ArgumentList '--pack', "`"$stage`"", "`"$setup`"" -Wait -PassThru
if ($p.ExitCode) { throw "The setup was not made, see $env:LOCALAPPDATA\RePlay\log.txt" }

# A file named "portable" keeps the settings next to the program.
New-Item -ItemType File -Force "$stage\portable" | Out-Null
$zip = "$dist\RePlay-$version-portable.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive -Path "$stage\*" -DestinationPath $zip -CompressionLevel Optimal
Remove-Item $stage -Recurse -Force
Get-FileHash $setup, $zip -Algorithm SHA256 | ForEach-Object { '{0}  {1:N1} MB  {2}' -f (Split-Path $_.Path -Leaf), ((Get-Item $_.Path).Length / 1MB), $_.Hash }
