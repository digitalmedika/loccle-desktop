$ErrorActionPreference = 'Stop'

if ($env:OS -ne 'Windows_NT') {
    throw 'Build this bundle on Windows with the Rust MSVC toolchain.'
}

$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$target = 'x86_64-pc-windows-msvc'
Push-Location $root
$stage = $null
try {
    $metadataJson = cargo metadata --locked --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed.' }
    $metadata = $metadataJson | ConvertFrom-Json
    $package = $metadata.packages | Where-Object { $_.name -eq 'loccle-desktop' }
    $bundleName = "loccle-desktop-$($package.version)-windows-x86_64"

    Write-Host "Building $bundleName..."
    cargo build --release --locked --target $target
    if ($LASTEXITCODE -ne 0) { throw 'Release build failed.' }

    $binary = Join-Path $metadata.target_directory "$target/release/loccle-desktop.exe"
    # Archive a copy so Windows file locks from the smoke checks do not affect compression.
    $stage = (New-Item -ItemType Directory -Path (Join-Path ([System.IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString()))).FullName
    Copy-Item -LiteralPath @($binary, (Join-Path $root 'README.md')) -Destination $stage
    foreach ($flag in '--version', '--check-deps') {
        & $binary $flag
        if ($LASTEXITCODE -ne 0) { throw "loccle-desktop.exe $flag failed." }
    }

    $dist = Join-Path $root 'dist'
    New-Item -ItemType Directory -Path $dist -Force | Out-Null
    $archive = Join-Path $dist "$bundleName.zip"
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $archive -Force
    $hash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath "$archive.sha256" -Encoding Ascii -Value "$hash  $bundleName.zip"
    Write-Host "Created $archive and its SHA-256 checksum."
} finally {
    Pop-Location
    if ($stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
}