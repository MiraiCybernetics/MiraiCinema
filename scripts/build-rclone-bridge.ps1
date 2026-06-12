$ErrorActionPreference = "Stop"

$repo = Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")
$repoPath = $repo.Path
$bridgeDir = Join-Path $repoPath "native\rclone-bridge"
$buildDir = Join-Path $bridgeDir "build"
$dllPath = Join-Path $buildDir "rclone_bridge.dll"
$cacheRoot = Join-Path $repoPath "data\build-cache"
$goCache = Join-Path $cacheRoot "go-build"
$goModCache = Join-Path $cacheRoot "go-mod"
$goPath = Join-Path $cacheRoot "go"
$tempDir = Join-Path $cacheRoot "temp"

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

New-Item -ItemType Directory -Force -Path $buildDir, $goCache, $goModCache, $goPath, $tempDir | Out-Null
$env:CGO_ENABLED = "1"
$env:GOCACHE = $goCache
$env:GOMODCACHE = $goModCache
$env:GOPATH = $goPath
$env:GOPROXY = "https://goproxy.cn,direct"
$env:GOTMPDIR = $tempDir
$env:TEMP = $tempDir
$env:TMP = $tempDir

Push-Location $bridgeDir
try {
    go mod tidy
    if ($LASTEXITCODE -ne 0) {
        throw "go mod tidy failed with exit code $LASTEXITCODE"
    }
    # Needed for the bridge to reset net/http's cached ProxyFromEnvironment state.
    go build -buildmode=c-shared -ldflags="-checklinkname=0" -o $dllPath .
    if ($LASTEXITCODE -ne 0) {
        throw "go build failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}

Get-Item -LiteralPath $dllPath | Select-Object FullName, Length
