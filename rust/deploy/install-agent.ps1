param(
    [string]$Version = "",
    [string]$HubUrl = "",
    [string]$EnrollTokenFile = "",
    [string]$CaCertPath = "",
    [string]$ChecksumUrl = "",
    [string]$ServiceName = "LabTetherAgent",
    [string]$InstallDir = "C:\Program Files\LabTether",
    [switch]$DryRun,
    [switch]$Uninstall
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ReleaseBaseUrl = "https://github.com/labtether/labtether/releases/download"
$ConfigDir = "C:\ProgramData\LabTether"
$TokenDest = Join-Path $ConfigDir "agent-token"
$CaDest = Join-Path $ConfigDir "ca.crt"
$BinaryName = "labtether-agent-rs.exe"
$DestBinary = Join-Path $InstallDir $BinaryName
$RegPath = "HKLM:\SYSTEM\CurrentControlSet\Services\$ServiceName"

function Test-SafeUrl([string]$Url, [string]$Label) {
    $uri = $null
    if (-not [Uri]::TryCreate($Url, [UriKind]::Absolute, [ref]$uri) -or [string]::IsNullOrEmpty($uri.Host)) {
        throw "$Label is not a valid absolute URL."
    }
    if (-not [string]::IsNullOrEmpty($uri.UserInfo)) { throw "$Label must not contain credentials." }
    if ($uri.Scheme -eq "https") { return $false }
    if ($uri.Scheme -eq "http" -and $uri.Host -in @("127.0.0.1", "localhost")) { return $true }
    throw "$Label must use https:// (or http://127.0.0.1 / http://localhost)."
}

function Set-LockedAcl([string]$Path, [bool]$IsDirectory) {
    $acl = if ($IsDirectory) { New-Object Security.AccessControl.DirectorySecurity } else { New-Object Security.AccessControl.FileSecurity }
    $acl.SetAccessRuleProtection($true, $false)
    $inherit = if ($IsDirectory) { [Security.AccessControl.InheritanceFlags]"ContainerInherit,ObjectInherit" } else { [Security.AccessControl.InheritanceFlags]"None" }
    foreach ($sidStr in @("S-1-5-18", "S-1-5-32-544")) {
        $sid = New-Object Security.Principal.SecurityIdentifier($sidStr)
        $acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($sid, "FullControl", $inherit, "None", "Allow")))
    }
    Set-Acl -LiteralPath $Path -AclObject $acl
}

function Assert-ScOk([string]$Step) {
    if ($LASTEXITCODE -ne 0) { throw "sc.exe failed during $Step (exit code $LASTEXITCODE)." }
}

if ($ServiceName -notmatch '^[A-Za-z0-9][A-Za-z0-9._-]{0,255}$') { throw "Invalid -ServiceName '$ServiceName'." }
if (-not [IO.Path]::IsPathRooted($InstallDir) -or $InstallDir -match '["\r\n]') { throw "Invalid -InstallDir '$InstallDir'." }

if ($Uninstall) {
    if ($DryRun) {
        Write-Host "[dry-run] Stop/delete service '$ServiceName', remove '$DestBinary'; keep '$ConfigDir'."
        return
    }
    $existing = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
    if ($null -ne $existing) {
        if ($existing.Status -eq "Running") { Stop-Service -Name $ServiceName -Force; Start-Sleep -Seconds 2 }
        sc.exe delete $ServiceName | Out-Null; Assert-ScOk "delete"
    }
    if (Test-Path -LiteralPath $DestBinary) { Remove-Item -LiteralPath $DestBinary -Force }
    Write-Host "Uninstalled $BinaryName. Configuration kept in $ConfigDir."
    return
}

if ($Version -notmatch '^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$') { throw "Invalid or missing -Version '$Version'." }
$allowInsecure = Test-SafeUrl -Url $HubUrl -Label "-HubUrl"
$hubUri = [Uri]$HubUrl
$wsScheme = if ($hubUri.Scheme -eq "https") { "wss" } else { "ws" }
$wsUrl = "$wsScheme`://$($hubUri.Authority)$($hubUri.AbsolutePath.TrimEnd('/'))"
if ($wsUrl -notmatch '/api/v2/agents/ws$') { $wsUrl = "$wsUrl/api/v2/agents/ws" }

$arch = switch ($env:PROCESSOR_ARCHITECTURE.ToUpperInvariant()) {
    "AMD64" { "amd64" }
    "ARM64" { "arm64" }
    default { throw "Unsupported architecture '$($env:PROCESSOR_ARCHITECTURE)'." }
}
$assetName = "labtether-agent-rs-windows-$arch.exe"
$assetUrl = "$ReleaseBaseUrl/$Version/$assetName"
if ([string]::IsNullOrEmpty($ChecksumUrl)) {
    $ChecksumUrl = "$ReleaseBaseUrl/$Version/SHA256SUMS.txt"
} else {
    [void](Test-SafeUrl -Url $ChecksumUrl -Label "-ChecksumUrl")
}

if ($EnrollTokenFile -ne "" -and -not (Test-Path -LiteralPath $EnrollTokenFile -PathType Leaf)) {
    throw "Enrollment token file not found: $EnrollTokenFile"
}
if ($CaCertPath -ne "") {
    if (-not (Test-Path -LiteralPath $CaCertPath -PathType Leaf)) { throw "CA certificate file not found: $CaCertPath" }
    if ((Get-Content -LiteralPath $CaCertPath -Raw) -notmatch '-----BEGIN CERTIFICATE-----') {
        throw "CA certificate file does not contain a PEM certificate."
    }
}

if ($DryRun) {
    Write-Host "[dry-run] arch=$arch service=$ServiceName download=$assetUrl checksum=$ChecksumUrl"
    Write-Host "[dry-run] install=$DestBinary config=$ConfigDir hub=$HubUrl ws=$wsUrl LABTETHER_TLS_STRICT_PQ=true"
    return
}

[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$tmpDir = Join-Path ([IO.Path]::GetTempPath()) ("labtether-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
try {
    $tmpSums = Join-Path $tmpDir "SHA256SUMS.txt"
    $tmpBin = Join-Path $tmpDir $assetName
    Invoke-WebRequest -Uri $ChecksumUrl -OutFile $tmpSums -UseBasicParsing
    Invoke-WebRequest -Uri $assetUrl -OutFile $tmpBin -UseBasicParsing

    $found = @()
    foreach ($line in Get-Content -LiteralPath $tmpSums) {
        if ($line -match '^\s*([0-9a-fA-F]{64})\s+\*?(\S+)\s*$' -and $Matches[2] -eq $assetName) {
            $found += $Matches[1].ToLowerInvariant()
        }
    }
    if ($found.Count -ne 1) { throw "Expected 1 SHA-256 entry for '$assetName'; found $($found.Count)." }
    $actualHash = (Get-FileHash -LiteralPath $tmpBin -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualHash -ne $found[0]) { throw "SHA-256 mismatch for '$assetName': expected $($found[0]), got $actualHash." }

    if (-not (Test-Path -LiteralPath $ConfigDir)) { New-Item -ItemType Directory -Path $ConfigDir -Force | Out-Null }
    Set-LockedAcl -Path $ConfigDir -IsDirectory $true
    if (-not (Test-Path -LiteralPath $InstallDir)) { New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null }

    $existing = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
    if ($null -ne $existing -and $existing.Status -eq "Running") { Stop-Service -Name $ServiceName -Force; Start-Sleep -Seconds 2 }
    Copy-Item -LiteralPath $tmpBin -Destination $DestBinary -Force

    if ($EnrollTokenFile -ne "") {
        $token = (Get-Content -LiteralPath $EnrollTokenFile -Raw).Trim()
        if ([string]::IsNullOrEmpty($token)) { throw "Enrollment token file is empty." }
        New-Item -ItemType File -Path $TokenDest -Force | Out-Null
        Set-LockedAcl -Path $TokenDest -IsDirectory $false
        Set-Content -LiteralPath $TokenDest -Value $token -NoNewline -Encoding ASCII
    }
    if ($CaCertPath -ne "") {
        Copy-Item -LiteralPath $CaCertPath -Destination $CaDest -Force
        Set-LockedAcl -Path $CaDest -IsDirectory $false
    }

    $binPathArg = "`"$DestBinary`""
    if ($null -eq $existing) {
        sc.exe create $ServiceName binPath= $binPathArg start= auto DisplayName= "LabTether Agent" | Out-Null; Assert-ScOk "create"
    } else {
        sc.exe config $ServiceName binPath= $binPathArg start= auto | Out-Null; Assert-ScOk "config"
    }
    sc.exe description $ServiceName "LabTether Agent (Rust)" | Out-Null; Assert-ScOk "description"
    sc.exe failure $ServiceName reset= 86400 actions= restart/60000/restart/60000/restart/60000 | Out-Null; Assert-ScOk "failure"

    $envMap = [ordered]@{
        "LABTETHER_API_BASE_URL" = $HubUrl
        "LABTETHER_WS_URL" = $wsUrl
        "LABTETHER_TLS_STRICT_PQ" = "true"
    }
    if ($allowInsecure) { $envMap["LABTETHER_ALLOW_INSECURE_TRANSPORT"] = "true" }
    if ($EnrollTokenFile -ne "") { $envMap["LABTETHER_ENROLLMENT_TOKEN_FILE"] = $TokenDest }
    if ($CaCertPath -ne "") { $envMap["LABTETHER_TLS_CA_FILE"] = $CaDest }

    $currentEnv = (Get-ItemProperty -Path $RegPath -Name "Environment" -ErrorAction SilentlyContinue).Environment
    $envList = [System.Collections.Generic.List[string]]@()
    if ($currentEnv) {
        foreach ($entry in $currentEnv) {
            if ($entry -match '^LABTETHER_ENROLLMENT_TOKEN=') { continue }
            $key = ($entry -split '=', 2)[0]
            if (-not $envMap.Contains($key)) { $envList.Add($entry) }
        }
    }
    foreach ($key in $envMap.Keys) { $envList.Add("$key=$($envMap[$key])") }
    Set-ItemProperty -Path $RegPath -Name "Environment" -Value $envList.ToArray() -Type MultiString

    sc.exe start $ServiceName | Out-Null; Assert-ScOk "start"
    Write-Host "Installed $BinaryName $Version as '$ServiceName' with LABTETHER_TLS_STRICT_PQ=true."
} finally {
    if (Test-Path -LiteralPath $tmpDir) { Remove-Item -LiteralPath $tmpDir -Recurse -Force }
}
