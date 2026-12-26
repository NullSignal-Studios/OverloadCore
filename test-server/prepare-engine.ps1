# Assembles test-server/engine from the native mod build and the pinned SDK 26.4.1 slices.
#
# The engine folder has the layout the Horizon native mod host expects:
#   horizon-engine.exe        the prebuilt engine binary (keeps the horizon-mod-host entry point)
#   *.dll                     SDK runtime libraries, Rust std, GNU runtime, overload_core.dll
#   native-mods.json          build record (sha256 + build identity) checked at start
#   horizon-native-mods/...   the mod package (manifest + sources) the engine validates
#
# Build the mod first:
#   cd plugin/overload_core
#   cargo horizon-mod build
# Then run start.bat (it calls this script automatically) or run this script by hand.

$ErrorActionPreference = 'Stop'

$here = $PSScriptRoot
$root = Split-Path -Parent $here
$mod = Join-Path $root 'plugin\overload_core\native-mod'
if (-not (Test-Path $mod)) { $mod = Join-Path $root 'plugin\overload_core' }

$commitFull = '0342a42bd8279d6d5ba4b06ef6f3271b797f5667'
$commitShort = '0342a42bd827'
$rustRelease = '1.99.1'
$modId = 'overload_core'

$native = Join-Path $mod "target\horizon-mod\native\$commitShort"
$dll = Join-Path $native "$modId.dll"
$sdk = Join-Path $native 'sdk-whole'
$engineBin = Join-Path $sdk 'bin\horizon-client.exe'

if (-not (Test-Path $dll)) {
    Write-Host "overload_core.dll not found: $dll" -ForegroundColor Red
    Write-Host 'Build it first:  cd plugin\overload_core  &&  cargo horizon-mod build'
    exit 1
}
if (-not (Test-Path $engineBin)) {
    Write-Host "SDK 26.4.1 engine slice not found: $engineBin" -ForegroundColor Red
    Write-Host 'Run `cargo horizon-mod build` in plugin\overload_core to fetch and unpack it.'
    exit 1
}

$manifest = Get-Content (Join-Path $mod 'horizon-mod.toml') -Raw
$version = '0.1.0'
if ($manifest -match '(?m)^version\s*=\s*"([^"]+)"') { $version = $Matches[1] }

$engine = Join-Path $here 'engine'
New-Item -ItemType Directory -Force -Path $engine | Out-Null

function Copy-IfChanged([string]$Source, [string]$Destination) {
    $name = Split-Path -Leaf $Destination
    if ($name -eq '') { $name = Split-Path -Leaf $Source }
    if (Test-Path $Destination) {
        $from = Get-Item $Source
        $to = Get-Item $Destination
        if ($from.Length -eq $to.Length -and $from.LastWriteTimeUtc -le $to.LastWriteTimeUtc) { return }
    }
    Copy-Item $Source $Destination -Force
}

Copy-IfChanged $engineBin (Join-Path $engine 'horizon-engine.exe')

$libs = @('horizon_core.dll', 'horizon_mod_host.dll', 'horizon_mod_runtime.dll', 'horizon_mod_wasm.dll',
          'horizon_simd.dll', 'mod_api.dll', 'mod_points.dll', 'mod_vocab.dll')
foreach ($lib in $libs) {
    Copy-IfChanged (Join-Path $sdk "deps\$lib") (Join-Path $engine $lib)
}

$toolchain = Join-Path $env:USERPROFILE ".rustup\toolchains\$rustRelease-x86_64-pc-windows-gnu"
$stdDll = Get-ChildItem (Join-Path $toolchain 'lib\rustlib\x86_64-pc-windows-gnu\lib') -Filter 'std-*.dll' -ErrorAction SilentlyContinue |
    Select-Object -First 1
if (-not $stdDll) {
    Write-Host "Rust $rustRelease standard library DLL not found under $toolchain" -ForegroundColor Red
    Write-Host "Install it with:  rustup toolchain install $rustRelease-x86_64-pc-windows-gnu"
    exit 1
}
Copy-IfChanged $stdDll.FullName (Join-Path $engine $stdDll.Name)

foreach ($runtime in @('libgcc_s_seh-1.dll', 'libwinpthread-1.dll')) {
    $src = Join-Path $toolchain "bin\$runtime"
    if (Test-Path $src) { Copy-IfChanged $src (Join-Path $engine $runtime) }
}

Copy-IfChanged $dll (Join-Path $engine "$modId.dll")

$sha = (Get-FileHash $dll -Algorithm SHA256).Hash.ToLower()
$identity = "$commitFull $modId $version $rustRelease"
$record = @"
{
  "libraries": [
    {
      "file": "$modId.dll",
      "sha256": "$sha",
      "kind": "mod",
      "mod": "$modId",
      "identity": "$identity"
    }
  ]
}
"@
Set-Content -Path (Join-Path $engine 'native-mods.json') -Value $record -Encoding Ascii

$adjacent = Join-Path $engine "horizon-native-mods\$modId"
if (Test-Path $adjacent) { Remove-Item $adjacent -Recurse -Force }
New-Item -ItemType Directory -Force -Path $adjacent | Out-Null
Copy-Item (Join-Path $mod 'horizon-mod.toml') $adjacent -Force
Copy-Item (Join-Path $mod 'Cargo.toml') $adjacent -Force
Copy-Item (Join-Path $mod 'src') (Join-Path $adjacent 'src') -Recurse -Force

Write-Host "Engine ready: $engine"
Write-Host "  mod $modId $version ($sha)"
