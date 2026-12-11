param([switch]$UseCurrentVersion, [switch]$Debug, [string]$OutputDirectory = 'dist\rolauncher')
$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $taskRoot
try {
    . "$PSScriptRoot\environment.ps1"
    . "$PSScriptRoot\ring-notices.ps1"
    if (-not $UseCurrentVersion) {
        & python "$PSScriptRoot\versioning.py"
        if ($LASTEXITCODE -ne 0) { throw 'Development version stamping failed' }
    }
    $taskProfile = if ($Debug) { 'debug' } else { 'release' }
    $taskDist = if ([IO.Path]::IsPathRooted($OutputDirectory)) { $OutputDirectory } else { Join-Path $taskRoot $OutputDirectory }
    New-Item -ItemType Directory -Force -Path $taskDist | Out-Null
    & "$PSScriptRoot\build-desktop.ps1" -Workspace -Debug:$Debug -OutputDirectory (Join-Path $taskDist 'desktop')
    if ($LASTEXITCODE -ne 0) { throw 'Workspace build failed' }
    Copy-Item -LiteralPath "target\$taskProfile\RoLauncher.exe" -Destination $taskDist
    Copy-Item -LiteralPath 'README.md','LICENSE','THIRD_PARTY_NOTICES.md' -Destination $taskDist
    $taskDisclosureArguments = @('--copy-package-inputs', $taskDist)
    if ((Get-Content -LiteralPath 'Cargo.toml' -Raw) -match '(?m)^version = "\d+\.\d+\.\d+-dev\.') {
        $taskDisclosureArguments += '--include-untracked'
    }
    & python "$PSScriptRoot\public_source.py" @taskDisclosureArguments
    if ($LASTEXITCODE -ne 0) { throw 'Package documentation and licenses failed the disclosure check' }
    $taskHost = (& rustc -vV | Where-Object { $_ -like 'host: *' }) -replace '^host: ', ''
    $taskMetadata = & cargo metadata --locked --offline --filter-platform $taskHost --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Dependency license metadata could not be collected' }
    $taskSdk = @($taskMetadata.packages | Where-Object name -eq 'webview2-com-sys')
    if ($taskSdk.Count -ne 1) { throw 'Could not identify the locked WebView2 SDK package' }
    $taskLoader = Join-Path (Split-Path -Parent $taskSdk[0].manifest_path) 'x64\WebView2Loader.dll'
    if (-not (Test-Path -LiteralPath $taskLoader -PathType Leaf)) { throw 'The locked WebView2 SDK loader is missing' }
    Copy-Item -LiteralPath $taskLoader -Destination $taskDist
    Copy-Item -LiteralPath $taskLoader -Destination "target\$taskProfile\WebView2Loader.dll"
    $taskLicenseDir = Join-Path $taskDist 'licenses'
    New-Item -ItemType Directory -Force -Path $taskLicenseDir | Out-Null
    $taskLicenseMetadata = @()
    foreach ($taskPackage in $taskMetadata.packages) {
        $taskPackageDir = Split-Path -Parent $taskPackage.manifest_path
        $taskPackageNotices = @(Get-ChildItem -LiteralPath $taskPackageDir -File | Where-Object { $_.Name -match '^(LICENSE|COPYING|NOTICE)' })
        if ($taskPackage.name -eq 'ring') {
            $taskPackageNotices += @(Get-RingComponentNotices $taskPackage.version $taskPackageDir)
        }
        if ($taskPackageNotices) {
            $taskDestination = Join-Path $taskLicenseDir ($taskPackage.name + '-' + $taskPackage.version)
            New-Item -ItemType Directory -Force -Path $taskDestination | Out-Null
            foreach ($taskNotice in $taskPackageNotices) { Copy-Item -LiteralPath $taskNotice.FullName -Destination $taskDestination }
        }
        $taskLicenseMetadata += [pscustomobject]@{
            name=$taskPackage.name; version=$taskPackage.version; license=$taskPackage.license
            repository=$taskPackage.repository; notices=@($taskPackageNotices | ForEach-Object Name)
        }
    }
    $taskLicenseMetadata | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $taskLicenseDir 'dependencies.json') -Encoding utf8
    $taskDisclosureArguments[0] = '--check-payload'
    & python "$PSScriptRoot\public_source.py" @taskDisclosureArguments
    if ($LASTEXITCODE -ne 0) { throw 'Build output contains unexpected or restricted files' }
    Write-Output "Built $taskDist\RoLauncher.exe"
} finally { Pop-Location }
