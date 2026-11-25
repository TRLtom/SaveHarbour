# SaveHarbour installer for Windows.
#
# Downloads one release zip, checks it against the release's SHA256SUMS and only
# then installs. No admin rights: the app goes to %LOCALAPPDATA%\Programs and the
# user PATH is updated.
#
#   powershell -ExecutionPolicy Bypass -File install.ps1
#   powershell -ExecutionPolicy Bypass -File install.ps1 -Version 1.2.0
#   powershell -ExecutionPolicy Bypass -File install.ps1 -NoPath
#
# Environment: SAVEHARBOUR_REPO (default TRLtom/SaveHarbour).

#Requires -Version 5.1
[CmdletBinding()]
param(
    [string]$Version = "",
    [string]$Prefix = (Join-Path $env:LOCALAPPDATA "Programs\SaveHarbour"),
    [string]$From = "",
    [switch]$NoPath
)

$ErrorActionPreference = "Stop"
$repo = if ($env:SAVEHARBOUR_REPO) { $env:SAVEHARBOUR_REPO } else { "TRLtom/SaveHarbour" }

function Fail([string]$message) {
    Write-Error "install.ps1: $message" -ErrorAction Continue
    exit 1
}

function Info([string]$message) {
    Write-Host $message
}

if ($Version) {
    $pin = $Version.TrimStart("v")
    $base = "https://github.com/$repo/releases/download/v$pin"
    $asset = "saveharbour-$pin-x86_64-pc-windows-msvc.zip"
}
else {
    $base = "https://github.com/$repo/releases/latest/download"
    $asset = "saveharbour-x86_64-pc-windows-msvc.zip"
}

if (-not [Environment]::Is64BitOperatingSystem) { Fail "SaveHarbour needs 64-bit Windows" }

# TLS 1.2 for Windows PowerShell 5.1, which still defaults to older protocols on
# some machines.
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("saveharbour-" + [Guid]::NewGuid().ToString("n"))
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    function Get-ReleaseFile([string]$url, [string]$dest) {
        $name = Split-Path $url -Leaf
        if ($From) {
            $src = Join-Path $From $name
            if (-not (Test-Path $src)) { Fail "not in -From directory: $src" }
            Copy-Item $src $dest
            return
        }
        Invoke-WebRequest -Uri $url -OutFile $dest -UseBasicParsing
    }

    Info "downloading $asset"
    $zip = Join-Path $tmp $asset
    Get-ReleaseFile "$base/$asset" $zip
    $sums = Join-Path $tmp "SHA256SUMS"
    Get-ReleaseFile "$base/SHA256SUMS" $sums

    # The release's own checksum file is the only place the hash comes from.
    $line = Get-Content $sums | Where-Object { $_ -match "\s$([regex]::Escape($asset))$" } | Select-Object -First 1
    if (-not $line) { Fail "$asset is not listed in SHA256SUMS" }
    $expected = ($line -split "\s+")[0].ToLowerInvariant()
    $actual = (Get-FileHash -Path $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        Fail "checksum mismatch for ${asset}: expected $expected, got $actual. Nothing was installed."
    }
    Info "checksum ok: $asset"

    $unpacked = Join-Path $tmp "unpacked"
    Expand-Archive -Path $zip -DestinationPath $unpacked -Force
    $exe = Get-ChildItem -Path $unpacked -Filter "saveharbour.exe" -Recurse -File | Select-Object -First 1
    if (-not $exe) { Fail "the archive does not contain saveharbour.exe" }

    New-Item -ItemType Directory -Path $Prefix -Force | Out-Null
    $target = Join-Path $Prefix "saveharbour.exe"
    Copy-Item $exe.FullName $target -Force
    foreach ($doc in @("LICENSE", "README.md")) {
        $found = Get-ChildItem -Path $unpacked -Filter $doc -Recurse -File | Select-Object -First 1
        if ($found) { Copy-Item $found.FullName (Join-Path $Prefix $doc) -Force }
    }

    $reported = & $target --version
    if ($LASTEXITCODE -ne 0) { Fail "the installed binary does not run: $target" }
    Info "installed: $target ($reported)"

    if (-not $NoPath) {
        $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
        $entries = @($userPath -split ";" | Where-Object { $_ })
        if ($entries -notcontains $Prefix) {
            $newPath = (@($entries) + $Prefix) -join ";"
            [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
            Info "added to your user PATH: $Prefix"
            Info "(open a new terminal for it to take effect)"
        }
    }

    Info ""
    Info "Next:"
    Info "  saveharbour scan"
    Info "  saveharbour watch        # back up games when they close"
}
finally {
    Remove-Item -Path $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
