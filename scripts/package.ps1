param([string]$OutputRootDirectory = 'dist', [switch]$UseCurrentVersion)
$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $taskRoot
try {
    . "$PSScriptRoot\environment.ps1"
    . "$PSScriptRoot\zip-timestamps.ps1"
    if (-not $UseCurrentVersion) {
        & python "$PSScriptRoot\versioning.py"
        if ($LASTEXITCODE -ne 0) { throw 'Development version stamping failed' }
    }
    $taskManifest = Get-Content -LiteralPath 'Cargo.toml' -Raw
    $taskVersion = [regex]::Match($taskManifest, '(?m)^version = "(\d+\.\d+\.\d+(?:-dev\.[0-9a-f]{12})?)"').Groups[1].Value
    if (-not $taskVersion) { throw 'Cannot determine release version' }
    $taskName = "rolauncher-v$taskVersion"
    if ($taskVersion -notmatch '-dev\.') {
        & git diff --quiet HEAD --
        if ($LASTEXITCODE -ne 0) { throw 'Stable source packaging requires a clean committed tree' }
        & python "$PSScriptRoot\public_source.py"
        if ($LASTEXITCODE -ne 0) { throw 'Stable source disclosure check failed' }
    } else {
        & python "$PSScriptRoot\public_source.py" --include-untracked
        if ($LASTEXITCODE -ne 0) { throw 'Development source disclosure check failed' }
    }
    $taskOutput = if ([IO.Path]::IsPathRooted($OutputRootDirectory)) { [IO.Path]::GetFullPath($OutputRootDirectory) } else { [IO.Path]::GetFullPath((Join-Path $taskRoot $OutputRootDirectory)) }
    $taskBinaryZip = Join-Path $taskOutput "$taskName-windows-x64.zip"
    $taskSourceZip = Join-Path $taskOutput "$taskName-source.zip"
    $taskBinaryCandidate = Join-Path $taskOutput "$taskName-windows-x64.pending.zip"
    $taskSourceCandidate = Join-Path $taskOutput "$taskName-source.pending.zip"
    $taskInstaller = Join-Path $taskOutput "$taskName-setup-x64.exe"
    $taskChecksums = Join-Path $taskOutput "$taskName-SHA256SUMS.txt"
    foreach ($taskArtifact in @($taskBinaryZip, $taskSourceZip, $taskBinaryCandidate, $taskSourceCandidate, $taskInstaller, $taskChecksums)) {
        if (Test-Path -LiteralPath $taskArtifact) { throw "Release artifact already exists: $taskArtifact. Bump the version; do not overwrite a release." }
    }
    $taskDistribution = Join-Path $taskOutput $taskName
    if (Test-Path -LiteralPath $taskDistribution) { throw "Distribution directory already exists: $taskDistribution" }
    & "$PSScriptRoot\build.ps1" -UseCurrentVersion -OutputDirectory $taskDistribution
    Copy-Item -LiteralPath 'AGENTS.md' -Destination $taskDistribution
    Normalize-ZipTimestamps $taskDistribution
    Compress-Archive -LiteralPath $taskDistribution -DestinationPath $taskBinaryCandidate
    & python "$PSScriptRoot\public_source.py" --archive $taskBinaryCandidate
    if ($LASTEXITCODE -ne 0) { throw 'Portable archive disclosure check failed' }
    # Release source must be the exact commit, including hidden build inputs.
    # Local development packages retain working-tree files and their stamped identity.
    if ($taskVersion -notmatch '-dev\.') {
        & git diff --quiet HEAD --
        if ($LASTEXITCODE -ne 0) { throw 'Stable source packaging requires a clean committed tree' }
        & git archive --format=zip "--output=$taskSourceCandidate" HEAD
        if ($LASTEXITCODE -ne 0) { throw 'Exact-commit source archive failed' }
    } else {
        & python "$PSScriptRoot\package-development-source.py" $taskSourceCandidate
        if ($LASTEXITCODE -ne 0) { throw 'Development source archive failed' }
    }
    & python "$PSScriptRoot\public_source.py" --archive $taskSourceCandidate
    if ($LASTEXITCODE -ne 0) { throw 'Source archive disclosure check failed' }
    & "$PSScriptRoot\build-installer.ps1" -DistributionDirectory $taskDistribution -OutputDirectory $taskOutput
    [IO.File]::Move($taskBinaryCandidate, $taskBinaryZip)
    [IO.File]::Move($taskSourceCandidate, $taskSourceZip)
    $taskLines = foreach ($taskArtifact in @($taskBinaryZip, $taskSourceZip, $taskInstaller)) {
        $taskHash = Get-FileHash -LiteralPath $taskArtifact -Algorithm SHA256
        "$($taskHash.Hash.ToLowerInvariant())  $(Split-Path -Leaf $taskArtifact)"
    }
    $taskLines | Set-Content -LiteralPath $taskChecksums -Encoding ascii
    Write-Output "Packaged $taskName with source, notices and SHA256 checksums."
} finally { Pop-Location }
