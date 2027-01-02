$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    cargo build --release --workspace
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    $version = (Get-Item "target\release\fnoob-app.exe").VersionInfo.ProductVersion
    $name = "feeling-noob-$version-windows-x64"
    $stage = Join-Path "dist" $name
    if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    Copy-Item "target\release\fnoob-app.exe", "target\release\fnoob-scan.exe", "LICENSE" $stage
    Copy-Item "installer\install.ps1", "installer\uninstall.ps1", "installer\Install.cmd", "installer\Uninstall.cmd" $stage
    & "$PSScriptRoot\third-party.ps1" -OutFile (Join-Path $root "$stage\THIRD-PARTY.txt")
    $zip = Join-Path "dist" "$name.zip"
    if (Test-Path $zip) { Remove-Item -Force $zip }
    Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip
    $manifest = Join-Path "dist" "update.json"
    [ordered]@{
        version = $version
        file    = "$name.zip"
        size    = (Get-Item $zip).Length
        sha256  = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
    } | ConvertTo-Json | Set-Content -Encoding ASCII $manifest
    Write-Host "Package: $zip"
    Write-Host "Update information: $manifest"
}
finally {
    Pop-Location
}
