param([string]$TargetDir = (Join-Path $PSScriptRoot 'target'))
$ErrorActionPreference = 'Stop'
$source = (Resolve-Path -LiteralPath $PSScriptRoot).Path
$target = [IO.Path]::GetFullPath($TargetDir)
$cargoDir = if ($env:CARGO_HOME) { [IO.Path]::GetFullPath($env:CARGO_HOME) } else { Join-Path ([Environment]::GetFolderPath('UserProfile')) '.cargo' }
$profileDir = [Environment]::GetFolderPath('UserProfile')
$maps = @("--remap-path-prefix=$source=/src/not-aim-xbox-port",
          "--remap-path-prefix=$target=/build",
          "--remap-path-prefix=$cargoDir=/cargo",
          "--remap-path-prefix=$profileDir=/home/builder",
          '-Clink-arg=/PDBALTPATH:%_PDB%')
$previousFlags = $env:CARGO_ENCODED_RUSTFLAGS
Push-Location -LiteralPath $source
try {
    $env:CARGO_ENCODED_RUSTFLAGS = $maps -join [char]31
    & cargo build --locked --offline --release -p victory --target-dir $target
    if ($LASTEXITCODE) { throw "Cargo failed ($LASTEXITCODE)" }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previousFlags
    Pop-Location
}
