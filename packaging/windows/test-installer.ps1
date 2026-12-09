#Requires -Version 7.0
param([Parameter(Mandatory)][string]$Installer)

$ErrorActionPreference = 'Stop'
$setup = (Resolve-Path -LiteralPath $Installer).Path
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Moiren_is1'
if (Test-Path -LiteralPath $uninstallKey) {
    throw 'Run the installer smoke test on a machine without an existing Moiren installation.'
}

function Invoke-CheckedProcess {
    param([string]$File, [string[]]$Arguments)
    $process = Start-Process -FilePath $File -ArgumentList $Arguments -PassThru -Wait -WindowStyle Hidden
    if ($process.ExitCode -ne 0) {
        throw "$File exited with code $($process.ExitCode)."
    }
}

$temp = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) "moiren-setup-$([guid]::NewGuid())")
$appDir = Join-Path $temp.FullName 'app'
$exe = Join-Path $appDir 'moiren-app.exe'
$uninstaller = Join-Path $appDir 'unins000.exe'
$manifest = Join-Path $temp.FullName 'empty plugin manifest.json'
[IO.File]::WriteAllText($manifest, '[]')
$silent = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART')
$previousAppData = $env:APPDATA
$env:APPDATA = Join-Path $temp.FullName 'profile'
try {
    # Run setup twice to check that the same AppId supports in-place replacement.
    foreach ($attempt in 1..2) {
        Invoke-CheckedProcess $setup ($silent + @('/NOICONS', "/DIR=`"$appDir`"", "/LOG=`"$($temp.FullName)\setup-$attempt.log`""))
        if (-not (Test-Path -LiteralPath $uninstallKey)) {
            throw 'Current-user uninstall registration is missing.'
        }
        $gpuiLicense = Join-Path $appDir 'licenses/LICENSE.gpui-pre.txt'
        if (-not (Test-Path -LiteralPath $gpuiLicense -PathType Leaf)) {
            throw 'The GPUI license is missing from the installation.'
        }
        $report = Join-Path $temp.FullName "scanner report $attempt.json"
        Invoke-CheckedProcess $exe @('--internal-plugin-scanner', '--probe-files', "`"$manifest`"", "`"$report`"")
        if ((Get-Content -LiteralPath $report -Raw) -cne '[]') {
            throw 'The installed desktop scanner did not write the expected empty report.'
        }
        if ($attempt -eq 1 -and (Test-Path -LiteralPath (Join-Path $env:APPDATA 'Moiren'))) {
            throw 'The installed desktop scanner touched the app profile.'
        }
        Invoke-CheckedProcess $exe @('--gain', '0.25')
    }
} catch {
    Get-ChildItem -LiteralPath $temp.FullName -Filter 'setup-*.log' | Get-Content -Tail 50
    throw
} finally {
    $env:APPDATA = $previousAppData
    if (Test-Path -LiteralPath $uninstaller) {
        Invoke-CheckedProcess $uninstaller $silent
    }
    if ((Test-Path -LiteralPath $exe) -or (Test-Path -LiteralPath $uninstallKey)) {
        throw 'Uninstall left the executable or current-user registration behind.'
    }
    # The test owns this freshly created directory.
    $resolvedTemp = (Resolve-Path -LiteralPath $temp.FullName).Path
    if ($resolvedTemp -cne $temp.FullName) {
        throw 'Smoke test directory resolved to an unexpected path.'
    }
    Remove-Item -LiteralPath $resolvedTemp -Recurse -Force
}
