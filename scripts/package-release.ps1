param(
    [string]$Version = "0.1.0",
    [switch]$IncludeData
)

$ErrorActionPreference = "Stop"

$repo = Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")
$repoPath = $repo.Path
$releaseRoot = Join-Path $repoPath "dist"
$releaseDir = Join-Path $releaseRoot "MiraiCinema-$Version-windows-x64"

function Assert-UnderRepo([string]$Path) {
    $full = [System.IO.Path]::GetFullPath($Path)
    if (-not $full.StartsWith($repoPath, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to operate outside repository: $full"
    }
    return $full
}

function Find-LibMpv {
    if ($env:MIRAICINEMA_LIBMPV_PATH -and (Test-Path -LiteralPath $env:MIRAICINEMA_LIBMPV_PATH)) {
        return (Resolve-Path -LiteralPath $env:MIRAICINEMA_LIBMPV_PATH).Path
    }

    $candidate = Get-ChildItem -LiteralPath $repoPath -Directory -Filter "mpv-dev-*" |
        Sort-Object LastWriteTime -Descending |
        ForEach-Object { Join-Path $_.FullName "libmpv-2.dll" } |
        Where-Object { Test-Path -LiteralPath $_ } |
        Select-Object -First 1

    if (-not $candidate) {
        throw "libmpv-2.dll not found. Put mpv-dev-* under the repository root or set MIRAICINEMA_LIBMPV_PATH."
    }
    return (Resolve-Path -LiteralPath $candidate).Path
}

cargo tauri build --no-bundle

$targetDir = $env:CARGO_TARGET_DIR
if (-not $targetDir) {
    $targetDir = Join-Path $repoPath "src-tauri\target"
}
$exePath = Join-Path $targetDir "release\miraicinema.exe"
if (-not (Test-Path -LiteralPath $exePath)) {
    throw "Release executable not found: $exePath"
}

$releaseRoot = Assert-UnderRepo $releaseRoot
$releaseDir = Assert-UnderRepo $releaseDir
New-Item -ItemType Directory -Force -Path $releaseRoot | Out-Null
if (Test-Path -LiteralPath $releaseDir) {
    Remove-Item -LiteralPath $releaseDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null

Copy-Item -LiteralPath $exePath -Destination (Join-Path $releaseDir "MiraiCinema.exe")
Copy-Item -LiteralPath (Find-LibMpv) -Destination (Join-Path $releaseDir "libmpv-2.dll")
Copy-Item -LiteralPath (Join-Path $repoPath "LICENSE") -Destination $releaseDir
Copy-Item -LiteralPath (Join-Path $repoPath "README.md") -Destination $releaseDir
Copy-Item -LiteralPath (Join-Path $repoPath "docs\RELEASE.md") -Destination $releaseDir

if ($IncludeData) {
    $dbPath = Join-Path $repoPath "data\miraicinema.db"
    if (Test-Path -LiteralPath $dbPath) {
        $dataDir = Join-Path $releaseDir "data"
        New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
        Copy-Item -LiteralPath $dbPath -Destination (Join-Path $dataDir "miraicinema.db")
    }
}

Get-ChildItem -LiteralPath $releaseDir -Recurse | Select-Object FullName, Length
