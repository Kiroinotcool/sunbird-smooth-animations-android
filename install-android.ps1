param(
    [string]$Url = "",
    [switch]$SkipBuild,
    [switch]$BuildOnly,
    [int]$ApiLevel = 24
)

$ErrorActionPreference = "Stop"

if ($BuildOnly -and $Url -ne "") {
    throw "Pass either -Url `"https://...`" or -BuildOnly, not both."
}
if (-not $BuildOnly -and $Url -eq "") {
    throw "Missing -Url. Upload dist\<sha256>.so to any HTTPS host (e.g. GitHub Release) and pass -Url `"https://<host>/<sha256>.so`", or run with -BuildOnly first to build the .so and print its SHA-256."
}
if ($Url -ne "") {
    $parsedUri = $null
    if (
        -not $Url.StartsWith("https://") -or
        $Url -match '["\\\r\n\s]' -or
        -not [System.Uri]::TryCreate($Url, [System.UriKind]::Absolute, [ref]$parsedUri) -or
        $parsedUri.Scheme -ne "https" -or
        [string]::IsNullOrWhiteSpace($parsedUri.Host)
    ) {
        throw "-Url must be a valid https:// URL with no spaces, quotes, backslashes, or newlines."
    }
}

$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$NativeDir = Join-Path $Root "native"
$PluginSrc = Join-Path $Root "plugin\smooth-animations-android.js"
$DistDir = Join-Path $Root "dist"
$SoPath = Join-Path $NativeDir "target\aarch64-linux-android\release\libsmooth_animations_android.so"

function Resolve-NdkBin {
    $candidates = @()
    if ($env:ANDROID_NDK_HOME) { $candidates += $env:ANDROID_NDK_HOME }
    if ($env:ANDROID_NDK_ROOT) { $candidates += $env:ANDROID_NDK_ROOT }
    $sdkNdk = Join-Path $env:LOCALAPPDATA "Android\Sdk\ndk"
    if (Test-Path $sdkNdk) {
        $candidates += (Get-ChildItem $sdkNdk -Directory | Sort-Object Name -Descending | ForEach-Object FullName)
    }
    foreach ($ndk in $candidates) {
        $bin = Join-Path $ndk "toolchains\llvm\prebuilt\windows-x86_64\bin"
        if (Test-Path (Join-Path $bin "aarch64-linux-android$ApiLevel-clang.cmd")) {
            return $bin
        }
    }
    throw "Android NDK with aarch64-linux-android$ApiLevel-clang.cmd not found. Set ANDROID_NDK_HOME or install NDK via Android Studio."
}

if (-not $SkipBuild) {
    $ndkBin = Resolve-NdkBin
    $clang = Join-Path $ndkBin "aarch64-linux-android$ApiLevel-clang.cmd"
    $ar = Join-Path $ndkBin "llvm-ar.exe"
    Write-Host "Building ARM64 Android .so with $clang ..." -ForegroundColor Cyan

    $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $clang
    $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_AR = $ar
    $env:CC_aarch64_linux_android = $clang

    Push-Location $NativeDir
    try {
        cargo build --target aarch64-linux-android --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit $LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
}

if (-not (Test-Path $SoPath)) {
    throw "Built library not found at $SoPath"
}

$sha = (Get-FileHash -Path $SoPath -Algorithm SHA256).Hash.ToLowerInvariant()

New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
$DistSo = Join-Path $DistDir "$sha.so"
$DistJs = Join-Path $DistDir "smooth-animations-android.js"
Copy-Item -Path $SoPath -Destination $DistSo -Force

$js = [System.IO.File]::ReadAllText($PluginSrc, [System.Text.UTF8Encoding]::new($false))
$js = $js.Replace("__SO_SHA256__", $sha).Replace("__SO_URL__", $Url)
[System.IO.File]::WriteAllText($DistJs, $js, [System.Text.UTF8Encoding]::new($false))

if ($BuildOnly) {
    Write-Host ""
    Write-Host "Built Android Sunbird plugin (URL unset - configurable in plugin settings):" -ForegroundColor Green
    Write-Host "  Native .so : $DistSo"
    Write-Host "  Plugin .js : $DistJs"
    Write-Host "  SHA-256    : $sha"
    Write-Host ""
    Write-Host "Next: upload $sha.so to an HTTPS URL, then either paste that URL in plugin settings or bake it in:" -ForegroundColor Cyan
    Write-Host "  .\install-android.ps1 -SkipBuild -Url `"https://<your-host>/$sha.so`""
    exit 0
}

Write-Host ""
Write-Host "Packaged Android Sunbird plugin:" -ForegroundColor Green
Write-Host "  Native .so : $DistSo"
Write-Host "  Plugin .js : $DistJs"
Write-Host "  SHA-256    : $sha"
Write-Host "  SO_URL     : $Url"
Write-Host ""
Write-Host "Import dist\smooth-animations-android.js in stock Android Sunbird and allow native code when prompted." -ForegroundColor Cyan
