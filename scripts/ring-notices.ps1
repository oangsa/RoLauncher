$ringNoticeSpec = Get-Content -LiteralPath "$PSScriptRoot\ring-notices.json" -Raw | ConvertFrom-Json -AsHashtable
$ringNoticeDirectory = "licenses/ring-$($ringNoticeSpec.version)"
$ringNoticeSource = Join-Path (Split-Path -Parent $PSScriptRoot) $ringNoticeDirectory

function Get-RingComponentNotices([string]$Version, [string]$CrateDirectory) {
    if ($Version -ne $ringNoticeSpec.version) { throw 'Update component notices for the locked ring version' }
    foreach ($name in $ringNoticeSpec.files.Keys) {
        $source = Get-Item -LiteralPath (Join-Path $ringNoticeSource $name)
        $upstream = Join-Path $CrateDirectory $ringNoticeSpec.files[$name]
        if ((Get-FileHash -LiteralPath $source.FullName).Hash -ne (Get-FileHash -LiteralPath $upstream).Hash) {
            throw 'A ring component notice differs from the locked crate'
        }
        $source
    }
}

function Assert-RingPackageNotices([string]$Payload) {
    foreach ($directory in @($ringNoticeDirectory, "desktop/$ringNoticeDirectory")) {
        foreach ($name in $ringNoticeSpec.files.Keys) {
            $bundled = Join-Path (Join-Path $Payload $directory) $name
            $source = Join-Path $ringNoticeSource $name
            if ((Get-FileHash -LiteralPath $bundled).Hash -ne (Get-FileHash -LiteralPath $source).Hash) {
                throw 'An installer ring component notice differs from source'
            }
        }
    }
}
