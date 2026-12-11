$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $taskRoot
try {
    . "$PSScriptRoot\environment.ps1"
    & python "$PSScriptRoot\test-package-development-source.py"
    if ($LASTEXITCODE -ne 0) { throw 'Development source archive checks failed' }
    & python "$PSScriptRoot\test-versioning.py"
    if ($LASTEXITCODE -ne 0) { throw 'Versioning checks failed' }
    & python "$PSScriptRoot\test-publish-beta.py"
    if ($LASTEXITCODE -ne 0) { throw 'Beta publication checks failed' }
    & python "$PSScriptRoot\test-release-promotion.py"
    if ($LASTEXITCODE -ne 0) { throw 'Release promotion checks failed' }
    & python "$PSScriptRoot\test-hotfix-policy.py"
    if ($LASTEXITCODE -ne 0) { throw 'Hotfix policy checks failed' }
    & python "$PSScriptRoot\test-owner-evidence.py"
    if ($LASTEXITCODE -ne 0) { throw 'Owner evidence checks failed' }
    & "$PSScriptRoot\test-package-timestamps.ps1"
    if ($LASTEXITCODE -ne 0) { throw 'ZIP timestamp normalization checks failed' }
    & cargo test --workspace --locked
    if ($LASTEXITCODE -ne 0) { throw 'Tests failed' }
    & cargo fmt --check
    if ($LASTEXITCODE -ne 0) { throw 'Formatting check failed' }
    & "$PSScriptRoot\build-desktop.ps1" -Smoke -Debug -OutputDirectory 'target\ui-smoke'
    $taskSmokeFixture = Join-Path $PSScriptRoot 'test-ui-smoke.py'
    if (-not (Test-Path -LiteralPath $taskSmokeFixture)) {
        $taskSmokeFixture = Join-Path $PSScriptRoot 'ui-smoke.py'
    }
    & python $taskSmokeFixture
    if ($LASTEXITCODE -ne 0) { throw 'GPUI smoke test failed' }
    $env:ROLAUNCHER_DESKTOP_TEST_EXE = Join-Path $taskRoot 'target\ui-smoke\RoLauncher.Desktop.exe'
    $env:ROLAUNCHER_UI_SMOKE_DIR = Join-Path $taskRoot 'target\ui-bridge'
    $env:ROLAUNCHER_UI_BRIDGE_SMOKE = '1'
    & cargo test --workspace --locked --lib desktop::tests::desktop_bootstrap_pipe_connects_to_real_rust_api_and_exits -- --ignored
    if ($LASTEXITCODE -ne 0) { throw 'Rust/GPUI bootstrap test failed' }
    Remove-Item Env:ROLAUNCHER_DESKTOP_TEST_EXE,Env:ROLAUNCHER_UI_SMOKE_DIR,Env:ROLAUNCHER_UI_BRIDGE_SMOKE
} finally { Pop-Location }
