$ErrorActionPreference = "Stop"

$repo = Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")
$repoPath = $repo.Path
$bridgeDir = Join-Path $repoPath "native\rclone-bridge"
$buildDir = Join-Path $bridgeDir "build"
$dllPath = Join-Path $buildDir "rclone_bridge.dll"

function Add-MingwPath {
    if (Get-Command gcc -ErrorAction SilentlyContinue) {
        return
    }

    $candidates = @(
        $env:MinGW_HOME,
        [Environment]::GetEnvironmentVariable("MinGW_HOME", "User"),
        [Environment]::GetEnvironmentVariable("MinGW_HOME", "Machine"),
        "D:\Software\mingw64",
        "C:\msys64\ucrt64",
        "D:\msys64\ucrt64",
        "D:\Software\msys64\ucrt64"
    )

    foreach ($candidate in $candidates | Where-Object { $_ }) {
        $bin = Join-Path $candidate "bin"
        if (Test-Path -LiteralPath (Join-Path $bin "gcc.exe")) {
            $env:Path = "$bin;$env:Path"
            return
        }
    }
}

Add-MingwPath
if (-not (Get-Command gcc -ErrorAction SilentlyContinue)) {
    throw "gcc was not found. Install MinGW and ensure gcc.exe is available."
}

New-Item -ItemType Directory -Force -Path $buildDir | Out-Null
$env:CGO_ENABLED = "1"

Push-Location $bridgeDir
try {
    go mod tidy
    go build -buildmode=c-shared -o $dllPath .
} finally {
    Pop-Location
}

Get-Item -LiteralPath $dllPath | Select-Object FullName, Length
