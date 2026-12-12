#Requires -Version 7.0
param(
    [Parameter(Mandatory)][string]$Iscc,
    [string]$OutputDir = 'target/installer',
    [string]$ReleaseTag
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)
$compiler = (Get-Command $Iscc -CommandType Application).Source
$target = 'x86_64-pc-windows-msvc'
$root = (Resolve-Path "$PSScriptRoot/../..").Path

Push-Location $root
try {
    $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    $app = $metadata.packages | Where-Object name -eq 'moiren-app'
    $version = (Get-Content version.txt -Raw).Trim()
    $manifestVersion = (Get-Content .release-please-manifest.json -Raw | ConvertFrom-Json).'.'
    if ($version -cnotmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$' -or
        $app.version -cne $version -or ($manifestVersion -and $manifestVersion -cne $version) -or
        ($ReleaseTag -and ($ReleaseTag -cne "v$version" -or $manifestVersion -cne $version))) {
        throw 'The Cargo package, release manifest, version file and requested tag must agree.'
    }

    $previousRustFlags = $env:RUSTFLAGS
    try {
        $env:RUSTFLAGS = "$previousRustFlags -C target-feature=+crt-static".Trim()
        $messages = cargo build --locked --release --target $target -p moiren-app --bin moiren-app --message-format json |
            ForEach-Object {
                $message = ConvertFrom-Json -InputObject $_
                if ($message.reason -eq 'compiler-message' -and $message.message.rendered) {
                    [Console]::Error.Write($message.message.rendered)
                }
                if ($message.package_id -ceq $app.id) { $message }
            }
    } finally {
        $env:RUSTFLAGS = $previousRustFlags
    }
    $exe = ($messages | Where-Object executable).executable
    # The multi-size icon is pre-rendered by tools/gen-icons and committed;
    # no need to dig it out of the build script's OUT_DIR.
    $icon = Join-Path $root 'assets/generated/app/moiren.ico'
    New-Item -ItemType Directory -Path $output -Force | Out-Null
    & $compiler "/DAppVersion=$version" "/DAppExe=$exe" "/DAppIcon=$icon" "/DPackageDir=$output" "$PSScriptRoot/moiren.iss"

    $name = "Moiren-$version-windows-x64-setup.exe"
    $hash = (Get-FileHash -LiteralPath (Join-Path $output $name) -Algorithm SHA256).Hash.ToLowerInvariant()
    # The publication job reads this file with GNU sha256sum on Linux.
    [IO.File]::WriteAllText((Join-Path $output "$name.sha256"), "$hash  $name`n")
    if ($env:GITHUB_OUTPUT) {
        "filename=$name" >> $env:GITHUB_OUTPUT
    }
} finally {
    Pop-Location
}
