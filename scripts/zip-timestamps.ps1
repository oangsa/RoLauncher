function Normalize-ZipTimestamps {
    param([Parameter(Mandatory=$true)][string]$Directory)

    # DOS/ZIP timestamps require 1980..2107 local time; 1980-01-02 UTC stays >= 1980-01-01 across all timezones.
    $minUtc = [DateTime]::new(1980, 1, 2, 0, 0, 0, [DateTimeKind]::Utc)
    $maxUtc = [DateTime]::new(2099, 12, 31, 0, 0, 0, [DateTimeKind]::Utc)

    foreach ($entry in Get-ChildItem -LiteralPath $Directory -Recurse -Force) {
        if ($entry.LastWriteTimeUtc -lt $minUtc) {
            $entry.LastWriteTimeUtc = $minUtc
        } elseif ($entry.LastWriteTimeUtc -gt $maxUtc) {
            $entry.LastWriteTimeUtc = $maxUtc
        }
    }
}
