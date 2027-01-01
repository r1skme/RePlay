# Builds the FFmpeg libraries that RePlay ships in its "av" folder.
# Needs gcc, make and sh from w64devkit (https://github.com/skeeto/w64devkit) and Python for unpacking.
# The sources are official and unchanged. To use your own build, replace the DLLs in "av" (same major versions).
param(
  [string]$Tools = "$env:USERPROFILE\.replay-tools",
  [string]$Gcc = "$env:USERPROFILE\.prime-tools\w64devkit\bin",
  [int]$Jobs = 3
)
$ErrorActionPreference = 'Stop'
$sources = @(
  @('ffmpeg', 'ffmpeg.tar.xz', 'https://ffmpeg.org/releases/ffmpeg-8.1.4.tar.xz'),
  @('nvh', 'nvh.zip', 'https://codeload.github.com/FFmpeg/nv-codec-headers/zip/refs/tags/n12.1.14.0'),
  @('vpl', 'vpl.zip', 'https://codeload.github.com/intel/libvpl/zip/refs/tags/v2023.4.0'),
  @('nasm', 'nasm.zip', 'https://www.nasm.us/pub/nasm/releasebuilds/3.02/win64/nasm-3.02-win64.zip'),
  @('amf', 'amf.tar.gz', 'https://github.com/GPUOpen-LibrariesAndSDKs/AMF/releases/download/v1.5.0/AMF-headers-v1.5.0.tar.gz')
)
New-Item -ItemType Directory -Force "$Tools\dl" | Out-Null
foreach ($s in $sources) {
  $name, $file, $url = $s
  if (Test-Path "$Tools\$name") { continue }
  if (-not (Test-Path "$Tools\dl\$file")) { curl.exe -sSL --fail -o "$Tools\dl\$file" $url }
  $tmp = "$Tools\dl\x-$name"
  New-Item -ItemType Directory -Force $tmp | Out-Null
  if ($file -like '*.xz') {
    python -I -c "import tarfile,sys; tarfile.open(sys.argv[1],'r:xz').extractall(sys.argv[2],filter='data')" "$Tools\dl\$file" $tmp
  } else { tar.exe -xf "$Tools\dl\$file" -C $tmp }
  Move-Item (Get-ChildItem $tmp -Directory | Select-Object -First 1).FullName "$Tools\$name"
  Remove-Item $tmp -Recurse -Force
}
$env:PATH = "$Gcc;$Tools\nasm;$env:windir\System32"
(Get-Process -Id $PID).PriorityClass = 'BelowNormal'
& "$Gcc\sh.exe" "$($PSScriptRoot.Replace('\','/'))/build.sh" $Tools.Replace('\','/') $Jobs
exit $LASTEXITCODE
