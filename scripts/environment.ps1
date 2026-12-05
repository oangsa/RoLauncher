# Workspace-only GNU tools are optional. Normal builds use installed Rust + MSVC.
$taskRoot = Split-Path -Parent $PSScriptRoot
$taskCargo = Join-Path $taskRoot '.tools\cargo\bin'
if (Test-Path -LiteralPath $taskCargo) {
    $env:CARGO_HOME = Join-Path $taskRoot '.tools\cargo'
    $env:RUSTUP_HOME = Join-Path $taskRoot '.tools\rustup'
    $env:PATH = $taskCargo + ';' + $env:PATH
}
$taskCompiler = Join-Path $taskRoot '.tools\gcc\mingw64\bin'
if (Test-Path -LiteralPath $taskCompiler) {
    $env:PATH = $taskCompiler + ';' + $env:PATH
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = 'gcc.exe'
    $env:CC = 'gcc.exe'
}
