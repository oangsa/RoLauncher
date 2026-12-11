$ErrorActionPreference = 'Stop'
$taskRoot = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $taskRoot
try {
    . "$PSScriptRoot\zip-timestamps.ps1"
    $taskTemp = Join-Path ([IO.Path]::GetTempPath()) ('rolauncher-zip-ts-' + [guid]::NewGuid().ToString('N'))
    $taskStage = Join-Path $taskTemp 'stage'
    $taskSubdir = Join-Path $taskStage 'nested'
    $taskZip = Join-Path $taskTemp 'archive.zip'
    $taskExtract = Join-Path $taskTemp 'extracted'
    New-Item -ItemType Directory -Force -Path $taskSubdir | Out-Null

    $taskFile = Join-Path $taskSubdir 'NOTICE.txt'
    $taskContent = "Upstream license notice bytes`n"
    [System.IO.File]::WriteAllText($taskFile, $taskContent, [System.Text.UTF8Encoding]::new($false))
    $taskExpectedHash = (Get-FileHash -LiteralPath $taskFile -Algorithm SHA256).Hash

    # Simulate an old crate tarball file with a pre-1980 Unix epoch timestamp.
    $epochUtc = [DateTime]::new(1970, 1, 1, 0, 0, 0, [DateTimeKind]::Utc)
    [System.IO.File]::SetLastWriteTimeUtc($taskFile, $epochUtc)
    [System.IO.Directory]::SetLastWriteTimeUtc($taskSubdir, $epochUtc)

    Normalize-ZipTimestamps $taskStage

    $minUtc = [DateTime]::new(1980, 1, 2, 0, 0, 0, [DateTimeKind]::Utc)
    if ([System.IO.File]::GetLastWriteTimeUtc($taskFile) -lt $minUtc) {
        throw 'File timestamp was not clamped for ZIP packaging'
    }
    if ([System.IO.Directory]::GetLastWriteTimeUtc($taskSubdir) -lt $minUtc) {
        throw 'Directory timestamp was not clamped for ZIP packaging'
    }
    if ((Get-FileHash -LiteralPath $taskFile -Algorithm SHA256).Hash -ne $taskExpectedHash) {
        throw 'Normalize-ZipTimestamps modified file contents'
    }

    Compress-Archive -LiteralPath $taskStage -DestinationPath $taskZip
    Expand-Archive -LiteralPath $taskZip -DestinationPath $taskExtract -Force
    $taskExtractedFile = Join-Path $taskExtract 'stage\nested\NOTICE.txt'
    if (-not (Test-Path -LiteralPath $taskExtractedFile -PathType Leaf)) {
        throw 'Extracted archive is missing normalized file'
    }
    if ((Get-FileHash -LiteralPath $taskExtractedFile -Algorithm SHA256).Hash -ne $taskExpectedHash) {
        throw 'Archived file bytes differ after timestamp normalization'
    }
    Write-Output 'ZIP timestamp normalization tests passed.'
} finally {
    if ($taskTemp -and (Test-Path -LiteralPath $taskTemp)) {
        Remove-Item -LiteralPath $taskTemp -Recurse -Force -ErrorAction SilentlyContinue
    }
    Pop-Location
}
