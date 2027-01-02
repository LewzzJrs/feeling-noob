param([Parameter(Mandatory)][string]$OutFile)
$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$platform = "x86_64-pc-windows-msvc"

$shipped = @{}
$tree = cargo tree --workspace --target $platform -e normal --prefix none --locked -f "{p}"
if ($LASTEXITCODE -ne 0) { throw "cargo tree failed" }
foreach ($line in $tree) {
    $parts = $line -split " "
    if ($parts.Count -ge 2) { $shipped["$($parts[0]) $($parts[1].TrimStart('v'))"] = $true }
}
$json = cargo metadata --format-version 1 --locked --filter-platform $platform
if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed" }
$packages = ($json | ConvertFrom-Json).packages |
    Where-Object { $_.source -and $shipped["$($_.name) $($_.version)"] } |
    Sort-Object name, version

$pattern = "^(licen[sc]e|copying|notice|unlicense|copyright)"
$standard = [ordered]@{}
$seen = @{}
$out = New-Object Text.StringBuilder
[void]$out.AppendLine("feeling-noob contains the libraries and fonts listed here.")
[void]$out.AppendLine("The source code of each library is available at https://crates.io/crates/<name>/<version>.")

function Read-Text($file) { [IO.File]::ReadAllText($file.FullName).Trim() }

foreach ($package in $packages) {
    foreach ($file in Get-ChildItem -File (Split-Path $package.manifest_path) | Where-Object Name -Match $pattern) {
        $text = Read-Text $file
        if ($text -match "Apache License\s+Version 2\.0" -and $text -match "END OF TERMS AND CONDITIONS" -and -not $standard["Apache-2.0"]) {
            $standard["Apache-2.0"] = $text
        }
        if ($text -match "Boost Software License - Version 1\.0" -and -not $standard["BSL-1.0"]) {
            $standard["BSL-1.0"] = $text
        }
    }
}

foreach ($package in $packages) {
    $id = "$($package.name) $($package.version)"
    [void]$out.AppendLine("`r`n" + ("=" * 72) + "`r`n$id")
    [void]$out.AppendLine("License: $($package.license)")
    if ($package.authors) { [void]$out.AppendLine("Authors: $($package.authors -join ', ')") }
    if ($package.repository) { [void]$out.AppendLine("Project: $($package.repository)") }
    $root = Split-Path $package.manifest_path
    $files = @(Get-ChildItem -File $root | Where-Object Name -Match $pattern)
    $fonts = Join-Path $root "fonts"
    if (Test-Path $fonts) { $files += @(Get-ChildItem -File $fonts -Filter "*.txt") }
    if (-not ($files | Where-Object { $_.DirectoryName -eq $root })) {
        $name = @($standard.Keys | Where-Object { $package.license -like "*$_*" })[0]
        if (-not $name) { throw "No license text for $id ($($package.license))" }
        [void]$out.AppendLine("Used under ${name}: see the end of this file.")
    }
    foreach ($file in $files) {
        $text = Read-Text $file
        if ($seen[$text]) {
            [void]$out.AppendLine("$($file.Name): same text as in $($seen[$text])")
        }
        else {
            $seen[$text] = "$id, $($file.Name)"
            [void]$out.AppendLine("`r`n--- $($file.Name)`r`n`r`n$text")
        }
    }
}

[void]$out.AppendLine("`r`n" + ("=" * 72) + "`r`nRust standard library")
[void]$out.AppendLine("License: MIT OR Apache-2.0")
[void]$out.AppendLine("Project: https://github.com/rust-lang/rust")
[void]$out.AppendLine("Used under Apache-2.0: see the end of this file.")
foreach ($name in $standard.Keys) {
    [void]$out.AppendLine("`r`n" + ("=" * 72) + "`r`nLicense text: $name`r`n`r`n$($standard[$name])")
}
[IO.File]::WriteAllText($OutFile, $out.ToString(), (New-Object Text.UTF8Encoding $false))
Write-Host "$(@($packages).Count) libraries listed"
