param(
    [string]$Version = "",
    [string]$ReleaseDir = "",
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
if (-not $ReleaseDir) {
    $ReleaseDir = Join-Path $repoRoot "target\release"
}
if (-not $OutDir) {
    $OutDir = Join-Path $repoRoot "dist"
}
if (-not $Version) {
    $cargoToml = Get-Content (Join-Path $repoRoot "Cargo.toml") -Raw
    if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Could not determine workspace version from Cargo.toml"
    }
}
$Version = $Version.TrimStart('v', 'V')

$guiExe = Join-Path $ReleaseDir "TokTally.exe"
$cliExe = Join-Path $ReleaseDir "toktally-cli.exe"
if (-not (Test-Path $guiExe)) {
    throw "Missing release binary: $guiExe (run 'cargo build --release --workspace' first)"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$stageName = "TokTally-v$Version-windows-x64-portable"
$stageDir = Join-Path $OutDir $stageName
if (Test-Path $stageDir) {
    Remove-Item -Path $stageDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null

Copy-Item $guiExe (Join-Path $stageDir "TokTally.exe")
if (Test-Path $cliExe) {
    Copy-Item $cliExe (Join-Path $stageDir "toktally-cli.exe")
}
foreach ($doc in @("LICENSE", "README.md", "README.zh-CN.md")) {
    $p = Join-Path $repoRoot $doc
    if (Test-Path $p) {
        Copy-Item $p (Join-Path $stageDir $doc)
    }
}

$zipPath = Join-Path $OutDir "$stageName.zip"
if (Test-Path $zipPath) {
    Remove-Item $zipPath -Force
}
Compress-Archive -Path "$stageDir\*" -DestinationPath $zipPath -CompressionLevel Optimal
Remove-Item -Path $stageDir -Recurse -Force

$hash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Output "Created: $zipPath"
Write-Output "SHA256 : $hash"
