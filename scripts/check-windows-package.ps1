param(
    [Parameter(Mandatory = $true)]
    [string]$Archive
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$archivePath = (Resolve-Path $Archive).Path
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead($archivePath)

try {
    $entries = @(
        $zip.Entries |
            ForEach-Object { $_.FullName -replace '\\', '/' } |
            Where-Object { $_ -ne '' }
    )

    foreach ($entry in $entries) {
        if (
            $entry.StartsWith('/') -or
            [System.IO.Path]::IsPathRooted($entry) -or
            $entry -match '(^|/)\.\.(?:/|$)'
        ) {
            throw "unsafe archive entry: $entry"
        }
    }

    $required = @(
        'v1vid.exe'
        'v1vid-ui.exe'
        'v1vid.ico'
        'README.md'
        'LICENSE'
        'THIRD_PARTY_NOTICES.md'
    )

    foreach ($file in $required) {
        if ($entries -notcontains $file) {
            throw "missing archive entry: $file"
        }
    }

    if ($entries.Count -ne $required.Count) {
        throw "unexpected archive entries: $($entries -join ', ')"
    }

    Write-Host "check-windows-package.ps1: valid $Archive"
}
finally {
    $zip.Dispose()
}
