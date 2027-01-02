param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "Programs\feeling-noob"),
    [string]$ShortcutDir = (Join-Path ([Environment]::GetFolderPath("Programs")) "feeling-noob"),
    [switch]$SkipRegistry,
    [int]$UpdateFrom = 0,
    [string]$ErrorFile = ""
)
$ErrorActionPreference = "Stop"
$source = $PSScriptRoot
$version = (Get-Item (Join-Path $source "fnoob-app.exe")).VersionInfo.ProductVersion
$files = "fnoob-app.exe", "fnoob-scan.exe", "LICENSE", "THIRD-PARTY.txt", "uninstall.ps1", "Uninstall.cmd"
$key = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\feeling-noob"

function Update-Files {
    foreach ($file in $files) {
        Copy-Item -Force (Join-Path $source $file) (Join-Path $InstallDir "$file.new")
    }
    $replaced = @()
    try {
        foreach ($file in $files) {
            $target = Join-Path $InstallDir $file
            Remove-Item -Force -ErrorAction SilentlyContinue "$target.old"
            if (Test-Path -LiteralPath $target) { Move-Item -Force -LiteralPath $target "$target.old" }
            $replaced += $target
            Move-Item -Force -LiteralPath "$target.new" $target
        }
    }
    catch {
        foreach ($target in $replaced) {
            if (Test-Path -LiteralPath "$target.old") {
                Move-Item -Force -LiteralPath "$target.old" $target
            }
        }
        throw
    }
    finally {
        foreach ($file in $files) {
            $target = Join-Path $InstallDir $file
            Remove-Item -Force -ErrorAction SilentlyContinue "$target.new", "$target.old"
        }
    }
}

if ($UpdateFrom -ne 0) {
    try {
        $app = Get-Process -Id $UpdateFrom -ErrorAction SilentlyContinue
        if ($app -and -not $app.WaitForExit(60000)) { throw "feeling-noob did not close in time" }
        Update-Files
        $entry = Get-ItemProperty -Path $key -ErrorAction SilentlyContinue
        if ($entry -and $entry.InstallLocation -eq $InstallDir) {
            Set-ItemProperty -Path $key -Name DisplayVersion -Value $version
        }
    }
    catch {
        if ($ErrorFile) { Set-Content -Encoding UTF8 -LiteralPath $ErrorFile -Value $_.Exception.Message }
    }
    if (-not ($app -and -not $app.HasExited)) {
        Start-Process -FilePath (Join-Path $InstallDir "fnoob-app.exe") -WorkingDirectory $InstallDir
    }
    exit 0
}

if (Get-Process fnoob-app -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$InstallDir*" }) {
    Write-Host "Close feeling-noob first, then run the installer again."
    exit 1
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
foreach ($file in $files) {
    Copy-Item -Force (Join-Path $source $file) (Join-Path $InstallDir $file)
}

New-Item -ItemType Directory -Force -Path $ShortcutDir | Out-Null
$shell = New-Object -ComObject WScript.Shell
$link = $shell.CreateShortcut((Join-Path $ShortcutDir "feeling-noob.lnk"))
$link.TargetPath = Join-Path $InstallDir "fnoob-app.exe"
$link.WorkingDirectory = $InstallDir
$link.IconLocation = (Join-Path $InstallDir "fnoob-app.exe") + ",0"
$link.Save()

if (-not $SkipRegistry) {
    New-Item -Force -Path $key | Out-Null
    $values = @{
        DisplayName     = "feeling-noob"
        DisplayVersion  = $version
        Publisher       = "LewzzJrs"
        InstallLocation = $InstallDir
        DisplayIcon     = (Join-Path $InstallDir "fnoob-app.exe")
        UninstallString = "`"" + (Join-Path $InstallDir "Uninstall.cmd") + "`""
    }
    foreach ($name in $values.Keys) {
        New-ItemProperty -Force -Path $key -Name $name -Value $values[$name] | Out-Null
    }
    New-ItemProperty -Force -Path $key -Name NoModify -Value 1 -PropertyType DWord | Out-Null
    New-ItemProperty -Force -Path $key -Name NoRepair -Value 1 -PropertyType DWord | Out-Null
}

Write-Host "feeling-noob $version is installed in $InstallDir"
Write-Host "Start it from the Start menu."
