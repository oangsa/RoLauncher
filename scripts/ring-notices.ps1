$ringNoticeSpec = Get-Content -LiteralPath "$PSScriptRoot\ring-notices.json" -Raw | ConvertFrom-Json
$ringNoticeDirectory = "licenses/ring-$($ringNoticeSpec.version)"
$ringNoticeSource = Join-Path (Split-Path -Parent $PSScriptRoot) $ringNoticeDirectory

function Get-RingComponentNotices([string]$Version, [string]$CrateDirectory) {
    if ($Version -ne $ringNoticeSpec.version) { throw 'Update component notices for the locked ring version' }
    foreach ($notice in $ringNoticeSpec.files.PSObject.Properties) {
        $source = Get-Item -LiteralPath (Join-Path $ringNoticeSource $notice.Name)
        $upstream = Join-Path $CrateDirectory $notice.Value
        if ((Get-FileHash -LiteralPath $source.FullName).Hash -ne (Get-FileHash -LiteralPath $upstream).Hash) {
            throw 'A ring component notice differs from the locked crate'
        }
        $source
    }
}

function Assert-RingPackageNotices([string]$Payload) {
    foreach ($directory in @($ringNoticeDirectory, "desktop/$ringNoticeDirectory")) {
        foreach ($notice in $ringNoticeSpec.files.PSObject.Properties) {
            $bundled = Join-Path (Join-Path $Payload $directory) $notice.Name
            $source = Join-Path $ringNoticeSource $notice.Name
            if ((Get-FileHash -LiteralPath $bundled).Hash -ne (Get-FileHash -LiteralPath $source).Hash) {
                throw 'An installer ring component notice differs from source'
            }
        }
    }
}
