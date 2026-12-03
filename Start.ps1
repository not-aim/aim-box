param(
    [Parameter(Mandatory=$true)][string]$Executable,
    [string]$Runtime = (Join-Path $PSScriptRoot 'bin\victory.exe')
)
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $Executable).Path
$runtimePath = (Resolve-Path -LiteralPath $Runtime).Path
$root = [IO.Path]::GetFullPath($PSScriptRoot).TrimEnd('\') + '\'
if ($exe.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Keep your own dump outside the project directory.'
}
$profilePath = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'aim-box'
$env:VICTORY_GAME_DIR = Split-Path -Parent $exe
$env:VICTORY_CACHE_DIR = Join-Path $profilePath 'cache'
$env:VICTORY_DATA_DIR = Join-Path $profilePath 'data'
$env:VICTORY_MNK_BINDINGS = Join-Path $PSScriptRoot 'bindings.ini'
$env:VICTORY_MNK_HUD = '1'
$env:VICTORY_PC_CONTROLS = '0'
$env:VICTORY_BVH_BUILDER = '0'
$env:VICTORY_RT_RESOLVE = '0'
& $runtimePath run $exe --execute --console series-x
exit $LASTEXITCODE