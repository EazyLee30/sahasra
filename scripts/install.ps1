<#
.SYNOPSIS
    Install Sahasra binaries (sahasra.exe and sahasrad.exe) on Windows from GitHub Releases.

.DESCRIPTION
    Downloads the matching Windows zip archive (windows-x86_64 or windows-aarch64)
    from GitHub Releases, verifies its SHA-256 digest against checksums-sha256.txt
    (with fallback to SHA256SUMS), extracts sahasra.exe and sahasrad.exe into
    <Prefix>\bin, ensures the local-first state directory (~/.sahasra) exists,
    and checks whether <Prefix>\bin is present in your User PATH.

    Compatible with Windows PowerShell 5.1 and PowerShell 7+.

.PARAMETER Version
    Release version to install (default: 0.1.0, or 'latest').
    Both '0.1.0' and 'v0.1.0' normalize to tag 'v0.1.0'.
    Also honors the SAHASRA_VERSION environment variable when -Version is omitted.

.PARAMETER Prefix
    Installation prefix; binaries are installed into <Prefix>\bin.
    Default: Join-Path $env:LOCALAPPDATA "Sahasra".
    Also honors the SAHASRA_PREFIX environment variable when -Prefix is omitted.

.PARAMETER DryRun
    Print the resolved installation plan without performing any network calls
    or filesystem changes.

.PARAMETER VerifyChecksum
    Verify the downloaded zip archive SHA-256 digest using Get-FileHash against
    checksums-sha256.txt (enabled by default). Pass -VerifyChecksum:$false or
    -NoVerifyChecksum to skip verification.

.PARAMETER NoVerifyChecksum
    Disable SHA-256 checksum verification (alias for -VerifyChecksum:$false).

.PARAMETER Arch
    Override automatic Windows architecture detection (x86_64, amd64, x64,
    aarch64, or arm64). Also honors the SAHASRA_ARCH environment variable.

.PARAMETER Repo
    GitHub repository in '<owner>/<repo>' format (default: EazyLee30/sahasra).
    Also honors the SAHASRA_REPO environment variable when -Repo is omitted.

.EXAMPLE
    .\scripts\install.ps1 -DryRun -Version 0.1.0

.EXAMPLE
    .\scripts\install.ps1 -Version v0.1.0 -Prefix "$env:LOCALAPPDATA\Sahasra"

.EXAMPLE
    .\scripts\install.ps1 -Version latest -Arch x86_64 -VerifyChecksum:$false

.EXAMPLE
    .\scripts\install.ps1 -Version 0.1.0 -NoVerifyChecksum

.NOTES
    Project: Sahasra (https://github.com/EazyLee30/sahasra)
    License: Apache-2.0
    State:   Local-first runtime state is stored under %USERPROFILE%\.sahasra
             (override with SAHASRA_HOME). No public TCP port is opened by default.
#>

[CmdletBinding()]
param(
    [Parameter()]
    [string]$Version = '0.1.0',

    [Parameter()]
    [string]$Prefix = $(
        if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
            Join-Path $env:LOCALAPPDATA "Sahasra"
        } elseif (-not [string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
            Join-Path $env:USERPROFILE "AppData\Local\Sahasra"
        } else {
            Join-Path $HOME "AppData\Local\Sahasra"
        }
    ),

    [Parameter()]
    [switch]$DryRun,

    [Parameter()]
    [switch]$VerifyChecksum = $true,

    [Parameter()]
    [switch]$NoVerifyChecksum,

    [Parameter()]
    [string]$Arch = '',

    [Parameter()]
    [string]$Repo = 'EazyLee30/sahasra'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Assert-ValidRepo {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Repository
    )

    $trimmed = $Repository.Trim()
    if ($trimmed -notmatch '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$') {
        throw "Invalid -Repo '$Repository': expected '<owner>/<repo>'."
    }
    return $trimmed
}

function Normalize-PrefixPath {
    param(
        [Parameter(Mandatory = $true)]
        [string]$RawPrefix
    )

    if ([string]::IsNullOrWhiteSpace($RawPrefix)) {
        throw "-Prefix cannot be empty."
    }

    $trimmed = $RawPrefix.Trim().Trim('"')
    if ($trimmed.Length -gt 3) {
        $trimmed = $trimmed.TrimEnd('\', '/')
    }
    return $trimmed
}

function Resolve-UserHomeDir {
    if (-not [string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
        return $env:USERPROFILE
    }
    if (-not [string]::IsNullOrWhiteSpace($HOME)) {
        return $HOME
    }
    return [System.Environment]::GetFolderPath('UserProfile')
}

function Resolve-StateDir {
    if (-not [string]::IsNullOrWhiteSpace($env:SAHASRA_HOME)) {
        return $env:SAHASRA_HOME
    }
    return (Join-Path (Resolve-UserHomeDir) '.sahasra')
}

function Resolve-TargetArchitecture {
    param(
        [string]$OverrideArch
    )

    $rawArch = $OverrideArch
    if ([string]::IsNullOrWhiteSpace($rawArch)) {
        try {
            $osArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
            if ($null -ne $osArch) {
                $rawArch = $osArch.ToString()
            }
        } catch {
            $rawArch = $null
        }
    }

    if ([string]::IsNullOrWhiteSpace($rawArch)) {
        if (-not [string]::IsNullOrWhiteSpace($env:PROCESSOR_ARCHITEW6432)) {
            $rawArch = $env:PROCESSOR_ARCHITEW6432
        } elseif (-not [string]::IsNullOrWhiteSpace($env:PROCESSOR_ARCHITECTURE)) {
            $rawArch = $env:PROCESSOR_ARCHITECTURE
        }
    }

    if ([string]::IsNullOrWhiteSpace($rawArch)) {
        throw "Could not detect Windows architecture; specify -Arch x86_64 or -Arch aarch64."
    }

    switch ($rawArch.Trim().ToLowerInvariant()) {
        'x86_64'  { return 'x86_64' }
        'amd64'   { return 'x86_64' }
        'x64'     { return 'x86_64' }
        'aarch64' { return 'aarch64' }
        'arm64'   { return 'aarch64' }
        default   {
            throw "Unsupported Windows architecture '$rawArch' (supported: windows-x86_64, windows-aarch64)."
        }
    }
}

function Resolve-ReleaseSpec {
    param(
        [Parameter(Mandatory = $true)]
        [string]$RawVersion,

        [Parameter(Mandatory = $true)]
        [string]$TargetArch,

        [Parameter(Mandatory = $true)]
        [string]$Repository
    )

    if ([string]::IsNullOrWhiteSpace($RawVersion)) {
        throw "-Version cannot be empty."
    }

    $trimmed = $RawVersion.Trim()
    $target = "windows-$TargetArch"

    if ($trimmed.ToLowerInvariant() -eq 'latest') {
        $archiveName = "sahasra-latest-$target.zip"
        return [pscustomobject]@{
            IsLatest            = $true
            Version             = 'latest'
            Tag                 = 'latest'
            Target              = $target
            ArchiveName         = $archiveName
            ArchiveUrl          = "https://github.com/$Repository/releases/latest/download/$archiveName"
            ChecksumUrl         = "https://github.com/$Repository/releases/latest/download/checksums-sha256.txt"
            FallbackChecksumUrl = "https://github.com/$Repository/releases/latest/download/SHA256SUMS"
        }
    }

    $stripped = $trimmed -replace '^[vV]', ''
    if ([string]::IsNullOrWhiteSpace($stripped) -or ($stripped -match '[/\\\s]') -or $stripped.Contains('..')) {
        throw "Invalid -Version '$RawVersion'."
    }

    $tag = "v$stripped"
    $archiveName = "sahasra-$tag-$target.zip"

    return [pscustomobject]@{
        IsLatest            = $false
        Version             = $stripped
        Tag                 = $tag
        Target              = $target
        ArchiveName         = $archiveName
        ArchiveUrl          = "https://github.com/$Repository/releases/download/$tag/$archiveName"
        ChecksumUrl         = "https://github.com/$Repository/releases/download/$tag/checksums-sha256.txt"
        FallbackChecksumUrl = "https://github.com/$Repository/releases/download/$tag/SHA256SUMS"
    }
}

function Enable-Tls12 {
    try {
        $tls12 = [System.Net.SecurityProtocolType]::Tls12
        if (([System.Net.ServicePointManager]::SecurityProtocol -band $tls12) -ne $tls12) {
            [System.Net.ServicePointManager]::SecurityProtocol = [System.Net.ServicePointManager]::SecurityProtocol -bor $tls12
        }
    } catch {
        # Modern .NET / PowerShell 7+ negotiates TLS automatically via OS defaults.
    }
}

function Resolve-LatestTag {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Repository
    )

    $headers = @{ 'User-Agent' = 'sahasra-install-ps1' }
    $latestUrl = "https://github.com/$Repository/releases/latest"
    $resolvedTag = $null

    try {
        $iwrParams = @{
            Uri     = $latestUrl
            Headers = $headers
        }
        if ($PSVersionTable.PSVersion.Major -lt 6) {
            $iwrParams['UseBasicParsing'] = $true
        }

        $previousProgress = $ProgressPreference
        try {
            $ProgressPreference = 'SilentlyContinue'
            $response = Invoke-WebRequest @iwrParams
        } finally {
            $ProgressPreference = $previousProgress
        }

        $effectiveUri = $null
        if ($null -ne $response -and $null -ne $response.PSObject.Properties['BaseResponse'] -and $null -ne $response.BaseResponse) {
            $baseResp = $response.BaseResponse
            if ($null -ne $baseResp.PSObject.Properties['ResponseUri'] -and $null -ne $baseResp.ResponseUri) {
                $effectiveUri = $baseResp.ResponseUri.AbsoluteUri
            } elseif (
                $null -ne $baseResp.PSObject.Properties['RequestMessage'] -and
                $null -ne $baseResp.RequestMessage -and
                $null -ne $baseResp.RequestMessage.PSObject.Properties['RequestUri'] -and
                $null -ne $baseResp.RequestMessage.RequestUri
            ) {
                $effectiveUri = $baseResp.RequestMessage.RequestUri.AbsoluteUri
            }
        }

        if (-not [string]::IsNullOrWhiteSpace($effectiveUri)) {
            $candidate = ($effectiveUri.TrimEnd('/') -split '/')[-1]
            if (-not [string]::IsNullOrWhiteSpace($candidate) -and $candidate -ne 'latest' -and $candidate -ne 'releases') {
                $resolvedTag = $candidate
            }
        }
    } catch {
        $resolvedTag = $null
    }

    if ([string]::IsNullOrWhiteSpace($resolvedTag)) {
        $apiUrl = "https://api.github.com/repos/$Repository/releases/latest"
        $release = Invoke-RestMethod -Uri $apiUrl -Headers $headers
        if ($null -ne $release -and $null -ne $release.PSObject.Properties['tag_name']) {
            $resolvedTag = [string]$release.tag_name
        }
    }

    if ([string]::IsNullOrWhiteSpace($resolvedTag) -or $resolvedTag -eq 'latest' -or $resolvedTag -eq 'releases') {
        throw "Could not determine latest release tag for '$Repository'."
    }

    return $resolvedTag
}

function Invoke-DownloadFile {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Uri,

        [Parameter(Mandatory = $true)]
        [string]$OutFile
    )

    $headers = @{ 'User-Agent' = 'sahasra-install-ps1' }
    $params = @{
        Uri     = $Uri
        OutFile = $OutFile
        Headers = $headers
    }
    if ($PSVersionTable.PSVersion.Major -lt 6) {
        $params['UseBasicParsing'] = $true
    }

    $previousProgress = $ProgressPreference
    try {
        $ProgressPreference = 'SilentlyContinue'
        Invoke-WebRequest @params
    } finally {
        $ProgressPreference = $previousProgress
    }
}

function Assert-ArchiveChecksum {
    param(
        [Parameter(Mandatory = $true)]
        [string]$ArchivePath,

        [Parameter(Mandatory = $true)]
        [string]$SumsPath,

        [Parameter(Mandatory = $true)]
        [string]$ExpectedName,

        [Parameter(Mandatory = $true)]
        [string]$ChecksumFileName
    )

    $expectedHash = $null
    $lines = Get-Content -LiteralPath $SumsPath -Encoding UTF8

    foreach ($line in $lines) {
        if ([string]::IsNullOrWhiteSpace($line)) {
            continue
        }
        $trimmedLine = $line.Trim()
        if ($trimmedLine.StartsWith('#')) {
            continue
        }
        if ($trimmedLine -match '^([0-9a-fA-F]+)\s+(.+)$') {
            $hashCandidate = $Matches[1]
            $fileCandidate = $Matches[2].Trim()
            if ($fileCandidate.StartsWith('*')) {
                $fileCandidate = $fileCandidate.Substring(1)
            }
            if ($fileCandidate.StartsWith('./') -or $fileCandidate.StartsWith('.\')) {
                $fileCandidate = $fileCandidate.Substring(2)
            }
            if ($fileCandidate -eq $ExpectedName) {
                $expectedHash = $hashCandidate.ToLowerInvariant()
                break
            }
        }
    }

    if ([string]::IsNullOrWhiteSpace($expectedHash)) {
        throw "Checksum entry for '$ExpectedName' not found in $ChecksumFileName."
    }

    if ($expectedHash -notmatch '^[0-9a-f]{64}$') {
        throw "Malformed SHA-256 entry for '$ExpectedName' in $ChecksumFileName."
    }

    $actualHash = (Get-FileHash -LiteralPath $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualHash -ne $expectedHash) {
        throw "SHA-256 mismatch for ${ExpectedName}: expected $expectedHash, got $actualHash."
    }
}

function Find-ExtractedBinary {
    param(
        [Parameter(Mandatory = $true)]
        [string]$ExtractDir,

        [Parameter(Mandatory = $true)]
        [string]$BinaryName
    )

    $directPath = Join-Path $ExtractDir $BinaryName
    if (Test-Path -LiteralPath $directPath -PathType Leaf) {
        return $directPath
    }

    $found = Get-ChildItem -LiteralPath $ExtractDir -Recurse -File -Filter $BinaryName -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -ne $found) {
        return $found.FullName
    }

    return $null
}

function Normalize-PathEntry {
    param(
        [string]$PathEntry
    )

    if ([string]::IsNullOrWhiteSpace($PathEntry)) {
        return ''
    }
    $cleaned = $PathEntry.Trim().Trim('"')
    if ($cleaned.Length -gt 3) {
        $cleaned = $cleaned.TrimEnd('\', '/')
    }
    return $cleaned.ToLowerInvariant()
}

function Test-PathListContains {
    param(
        [string]$PathList,

        [Parameter(Mandatory = $true)]
        [string]$TargetDir
    )

    if ([string]::IsNullOrWhiteSpace($PathList)) {
        return $false
    }

    $normalizedTarget = Normalize-PathEntry -PathEntry $TargetDir
    foreach ($entry in ($PathList -split ';')) {
        if ((Normalize-PathEntry -PathEntry $entry) -eq $normalizedTarget) {
            return $true
        }
    }
    return $false
}

function Write-PathHint {
    param(
        [Parameter(Mandatory = $true)]
        [string]$BinDir
    )

    $userPath = ''
    try {
        $userPath = [System.Environment]::GetEnvironmentVariable('Path', 'User')
    } catch {
        $userPath = ''
    }

    $inUserPath = Test-PathListContains -PathList $userPath -TargetDir $BinDir
    $inProcessPath = Test-PathListContains -PathList $env:Path -TargetDir $BinDir

    if ($inUserPath) {
        Write-Output ""
        Write-Output "PATH check: $BinDir is already in your User PATH."
        if (-not $inProcessPath) {
            Write-Output "Restart your terminal or update the current session PATH:"
            Write-Output "  `$env:Path = `"$BinDir;`$env:Path`""
        }
    } else {
        Write-Output ""
        Write-Output "PATH check: $BinDir is not yet in your User PATH."
        Write-Output "Run the following in PowerShell to add it permanently for your user account:"
        Write-Output "  `$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')"
        Write-Output "  `$newPath = if (`$userPath) { `"`$userPath;$BinDir`" } else { `"$BinDir`" }"
        Write-Output "  [Environment]::SetEnvironmentVariable('Path', `$newPath, 'User')"
        Write-Output "  `$env:Path = `"$BinDir;`$env:Path`""
    }
}

function Write-InstallPlan {
    param(
        [Parameter(Mandatory = $true)]
        [pscustomobject]$Spec,

        [Parameter(Mandatory = $true)]
        [string]$Repository,

        [Parameter(Mandatory = $true)]
        [string]$PrefixDir,

        [Parameter(Mandatory = $true)]
        [string]$BinDir,

        [Parameter(Mandatory = $true)]
        [string]$StateDir,

        [Parameter(Mandatory = $true)]
        [bool]$ShouldVerifyChecksum
    )

    $checksumState = if ($ShouldVerifyChecksum) {
        'enabled (SHA-256 via Get-FileHash)'
    } else {
        'disabled (-VerifyChecksum:$false / -NoVerifyChecksum)'
    }

    $versionDisplay = if ($Spec.IsLatest) {
        'latest (resolved via GitHub Releases on live install)'
    } else {
        "$($Spec.Version) (tag: $($Spec.Tag))"
    }

    $sahasraDest = Join-Path $BinDir 'sahasra.exe'
    $sahasradDest = Join-Path $BinDir 'sahasrad.exe'

    Write-Output "Sahasra Windows Installer (dry-run - no network calls or filesystem changes)"
    Write-Output "  Repository:    $Repository"
    Write-Output "  Target:        $($Spec.Target)"
    Write-Output "  Version:       $versionDisplay"
    Write-Output "  Archive:       $($Spec.ArchiveName)"
    Write-Output "  Archive URL:   $($Spec.ArchiveUrl)"
    Write-Output "  Checksum URL:  $($Spec.ChecksumUrl)"
    Write-Output "  Fallback URL:  $($Spec.FallbackChecksumUrl)"
    Write-Output "  Checksum:      $checksumState"
    Write-Output "  Prefix:        $PrefixDir"
    Write-Output "  Destinations:  $sahasraDest"
    Write-Output "                 $sahasradDest"
    Write-Output "  State dir:     $StateDir (local-first; keep ACLs restricted to current user)"
    Write-PathHint -BinDir $BinDir
}

# Apply environment variable overrides only when the matching CLI parameter was not bound.
if (-not $PSBoundParameters.ContainsKey('Version') -and -not [string]::IsNullOrWhiteSpace($env:SAHASRA_VERSION)) {
    $Version = $env:SAHASRA_VERSION
}
if (-not $PSBoundParameters.ContainsKey('Prefix') -and -not [string]::IsNullOrWhiteSpace($env:SAHASRA_PREFIX)) {
    $Prefix = $env:SAHASRA_PREFIX
}
if (-not $PSBoundParameters.ContainsKey('Arch') -and -not [string]::IsNullOrWhiteSpace($env:SAHASRA_ARCH)) {
    $Arch = $env:SAHASRA_ARCH
}
if (-not $PSBoundParameters.ContainsKey('Repo') -and -not [string]::IsNullOrWhiteSpace($env:SAHASRA_REPO)) {
    $Repo = $env:SAHASRA_REPO
}

if ($PSBoundParameters.ContainsKey('VerifyChecksum') -and $VerifyChecksum.IsPresent -and $NoVerifyChecksum.IsPresent) {
    throw "Cannot specify both -VerifyChecksum and -NoVerifyChecksum."
}

$shouldVerifyChecksum = (-not $NoVerifyChecksum.IsPresent) -and [bool]$VerifyChecksum
$validatedRepo = Assert-ValidRepo -Repository $Repo
$normalizedPrefix = Normalize-PrefixPath -RawPrefix $Prefix
$binDir = Join-Path $normalizedPrefix 'bin'
$stateDir = Resolve-StateDir
$targetArch = Resolve-TargetArchitecture -OverrideArch $Arch
$spec = Resolve-ReleaseSpec -RawVersion $Version -TargetArch $targetArch -Repository $validatedRepo

if ($DryRun.IsPresent) {
    Write-InstallPlan `
        -Spec $spec `
        -Repository $validatedRepo `
        -PrefixDir $normalizedPrefix `
        -BinDir $binDir `
        -StateDir $stateDir `
        -ShouldVerifyChecksum $shouldVerifyChecksum
    return
}

Enable-Tls12

if ($spec.IsLatest) {
    $resolvedTag = Resolve-LatestTag -Repository $validatedRepo
    $spec = Resolve-ReleaseSpec -RawVersion $resolvedTag -TargetArch $targetArch -Repository $validatedRepo
}

$workDir = Join-Path ([System.IO.Path]::GetTempPath()) ("sahasra-install-" + [System.Guid]::NewGuid().ToString('N'))

try {
    New-Item -ItemType Directory -Path $workDir -Force | Out-Null

    $archivePath = Join-Path $workDir $spec.ArchiveName
    $sumsPath = Join-Path $workDir 'checksums-sha256.txt'
    $extractDir = Join-Path $workDir 'extract'

    Write-Output "Downloading $($spec.ArchiveName) ($($spec.Tag))..."
    try {
        Invoke-DownloadFile -Uri $spec.ArchiveUrl -OutFile $archivePath
    } catch {
        throw "Failed to download $($spec.ArchiveUrl): $($_.Exception.Message)"
    }

    if ($shouldVerifyChecksum) {
        $checksumFileName = 'checksums-sha256.txt'
        Write-Output "Verifying SHA-256 checksum from $($spec.ChecksumUrl)..."
        try {
            Invoke-DownloadFile -Uri $spec.ChecksumUrl -OutFile $sumsPath
        } catch {
            Write-Warning "Primary checksum manifest ($($spec.ChecksumUrl)) unavailable; trying fallback $($spec.FallbackChecksumUrl)..."
            $checksumFileName = 'SHA256SUMS'
            $sumsPath = Join-Path $workDir 'SHA256SUMS'
            try {
                Invoke-DownloadFile -Uri $spec.FallbackChecksumUrl -OutFile $sumsPath
            } catch {
                throw "Failed to download checksum manifest from $($spec.ChecksumUrl) and $($spec.FallbackChecksumUrl). Pass -VerifyChecksum:`$false or -NoVerifyChecksum only if you intentionally skip verification."
            }
        }

        Assert-ArchiveChecksum `
            -ArchivePath $archivePath `
            -SumsPath $sumsPath `
            -ExpectedName $spec.ArchiveName `
            -ChecksumFileName $checksumFileName
        Write-Output "Checksum verified: $($spec.ArchiveName)"
    } else {
        Write-Warning "SHA-256 checksum verification disabled (-VerifyChecksum:`$false / -NoVerifyChecksum)."
    }

    New-Item -ItemType Directory -Path $extractDir -Force | Out-Null
    Expand-Archive -LiteralPath $archivePath -DestinationPath $extractDir -Force

    $sahasraSrc = Find-ExtractedBinary -ExtractDir $extractDir -BinaryName 'sahasra.exe'
    if ([string]::IsNullOrWhiteSpace($sahasraSrc)) {
        throw "Binary 'sahasra.exe' not found in $($spec.ArchiveName)."
    }

    $sahasradSrc = Find-ExtractedBinary -ExtractDir $extractDir -BinaryName 'sahasrad.exe'
    if ([string]::IsNullOrWhiteSpace($sahasradSrc)) {
        throw "Binary 'sahasrad.exe' not found in $($spec.ArchiveName)."
    }

    New-Item -ItemType Directory -Path $binDir -Force | Out-Null
    $sahasraDest = Join-Path $binDir 'sahasra.exe'
    $sahasradDest = Join-Path $binDir 'sahasrad.exe'
    Copy-Item -LiteralPath $sahasraSrc -Destination $sahasraDest -Force
    Copy-Item -LiteralPath $sahasradSrc -Destination $sahasradDest -Force

    if (-not (Test-Path -LiteralPath $stateDir -PathType Container)) {
        New-Item -ItemType Directory -Path $stateDir -Force | Out-Null
    }

    Write-Output ""
    Write-Output "Installed Sahasra $($spec.Tag) ($($spec.Target)):"
    Write-Output "  $sahasraDest"
    Write-Output "  $sahasradDest"
    Write-Output ""
    Write-Output "State directory hygiene:"
    Write-Output "  Ensured $stateDir exists (local-first; no public TCP port is opened by default; keep folder ACLs restricted to your Windows user account)."

    Write-PathHint -BinDir $binDir
} finally {
    if (Test-Path -LiteralPath $workDir) {
        Remove-Item -LiteralPath $workDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
