<#
.SYNOPSIS
Installs the LabTether agent on Windows and connects it to a Hub.

.DESCRIPTION
Run it in PowerShell as an administrator. The agent runs as the scheduled task
"LabTetherAgent" from the next start of Windows on, and right away. To update,
run the script again with -HubUrl.

.PARAMETER HubUrl
Hub address, like https://192.0.2.10:8443.
.PARAMETER Token
Token for this device. Without it you are asked for one.
.PARAMETER TokenFile
Read the token from a file.
.PARAMETER CaFingerprint
SHA-256 of the Hub's CA, from the Hub's log. The CA is downloaded from the Hub
and checked against it.
.PARAMETER CaCertPath
Use this CA certificate file instead.
.PARAMETER Version
Release to install.
.PARAMETER DownloadUrl
Folder with the release files. The default is GitHub.
.PARAMETER DryRun
Show what would be done, change nothing.
.PARAMETER Uninstall
Remove the program and its task, keep the settings.
#>
param(
    [string]$HubUrl = "",
    [string]$Token = "",
    [Alias("EnrollTokenFile")][string]$TokenFile = "",
    [string]$CaFingerprint = "",
    [string]$CaCertPath = "",
    [string]$Version = "v3.0.0-alpha.1",
    [string]$DownloadUrl = "",
    [string]$InstallDir = "$env:ProgramFiles\LabTether",
    [switch]$DryRun,
    [switch]$Uninstall
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$TaskName = "LabTetherAgent"
$WaitSeconds = 30
$ConfigDir = "$env:ProgramData\LabTether"
$TokenDest = "$ConfigDir\agent-token"
$CaDest = "$ConfigDir\ca.crt"
$EnvFile = "$ConfigDir\agent.env"
$StatusFile = "$ConfigDir\agent-status.json"
# The Hub gives each device its own credential when it joins with a token.
$Credential = "$ConfigDir\device-credential.json"
$LogFile = "$ConfigDir\agent.log"
$BinaryName = "labtether-agent-rs.exe"
$DestBinary = "$InstallDir\$BinaryName"
$LogCommand = "Get-Content -Tail 50 '$LogFile'"

function Assert-Url([string]$Url, [string]$Label) {
    $uri = $null
    if (-not [Uri]::TryCreate($Url, [UriKind]::Absolute, [ref]$uri) -or -not $uri.Host -or $Url -match '\s') {
        throw "$Label must be an address like https://192.0.2.10:8443."
    }
    if ($uri.UserInfo) { throw "$Label must not contain a user name or password." }
    $local = $uri.Scheme -eq "http" -and $uri.Host -in @("127.0.0.1", "localhost")
    if ($uri.Scheme -ne "https" -and -not $local) { throw "$Label must start with https://." }
}

function Set-AdminOnlyAccess([string]$Path) {
    $isDirectory = Test-Path -LiteralPath $Path -PathType Container
    $acl = if ($isDirectory) { New-Object Security.AccessControl.DirectorySecurity } else { New-Object Security.AccessControl.FileSecurity }
    $acl.SetAccessRuleProtection($true, $false)
    $inherit = if ($isDirectory) { "ContainerInherit,ObjectInherit" } else { "None" }
    foreach ($sidText in @("S-1-5-18", "S-1-5-32-544")) {
        $sid = New-Object Security.Principal.SecurityIdentifier($sidText)
        $acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($sid, "FullControl", $inherit, "None", "Allow")))
    }
    Set-Acl -LiteralPath $Path -AclObject $acl
}

function Assert-Administrator {
    $identity = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $identity.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw "Run this script in PowerShell as an administrator."
    }
}

function Remove-AgentTask {
    if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
        Stop-ScheduledTask -TaskName $TaskName
        Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
    }
    # Earlier versions of this script made a service with the same name.
    if (Get-Service -Name $TaskName -ErrorAction SilentlyContinue) {
        Stop-Service -Name $TaskName -Force -ErrorAction SilentlyContinue
        sc.exe delete $TaskName | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "Could not remove the old $TaskName service." }
    }
    Get-Process -Name "labtether-agent-rs" -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq $DestBinary } |
        ForEach-Object { Stop-Process -Id $_.Id -Force; $_.WaitForExit(5000) | Out-Null }
}

function Get-ExpectedHash([string]$SumsPath, [string]$Name) {
    $found = @(Get-Content -LiteralPath $SumsPath | ForEach-Object {
            if ($_ -match '^\s*([0-9a-fA-F]{64})\s+\*?(\S+)\s*$' -and $Matches[2] -eq $Name) { $Matches[1] }
        })
    if ($found.Count -ne 1) { throw "SHA256SUMS has no single entry for $Name. Nothing was installed." }
    return $found[0]
}

# Keeps other settings in agent.env and replaces the ones this script sets.
function Write-EnvFile([bool]$HasCa) {
    $managed = @("LABTETHER_HUB_URL", "LABTETHER_WS_URL", "LABTETHER_API_BASE_URL", "LABTETHER_AGENT_TOKEN",
        "LABTETHER_AGENT_TOKEN_FILE", "LABTETHER_ENROLLMENT_TOKEN_FILE", "LABTETHER_CA_CERT")
    $new = @("LABTETHER_HUB_URL=$HubUrl", "LABTETHER_AGENT_TOKEN_FILE=$TokenDest")
    if ($HasCa) {
        $managed += "LABTETHER_TLS_CA_FILE"
        $new += "LABTETHER_TLS_CA_FILE=$CaDest"
    }
    $kept = @()
    if (Test-Path -LiteralPath $EnvFile) {
        $kept = @(Get-Content -LiteralPath $EnvFile | Where-Object { ($_ -split '=', 2)[0].Trim() -notin $managed })
    }
    [IO.File]::WriteAllLines($EnvFile, [string[]]($kept + $new))
}

# While a new token is tried, the access this device has is only set aside.
function Save-OldAccess([string]$BackupDir) {
    New-Item -ItemType Directory -Path $BackupDir | Out-Null
    foreach ($path in @($EnvFile, $TokenDest, $CaDest)) {
        if (Test-Path -LiteralPath $path) { Copy-Item -LiteralPath $path -Destination $BackupDir }
    }
    Move-Item -LiteralPath $Credential -Destination "$Credential.old" -Force
}

function Restore-OldAccess([string]$BackupDir) {
    Remove-AgentTask
    foreach ($path in @($EnvFile, $TokenDest, $CaDest)) {
        $saved = Join-Path $BackupDir (Split-Path -Leaf $path)
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Force }
        if (Test-Path -LiteralPath $saved) { [IO.File]::WriteAllBytes($path, [IO.File]::ReadAllBytes($saved)) }
    }
    if (Test-Path -LiteralPath $TokenDest) { Set-AdminOnlyAccess $TokenDest }
    Move-Item -LiteralPath "$Credential.old" -Destination $Credential -Force
    if (Test-Path -LiteralPath $StatusFile) { Remove-Item -LiteralPath $StatusFile -Force }
    Register-AgentTask
}

function Register-AgentTask {
    # Each start begins a new log.
    $command = "/d /s /c `"`"$DestBinary`" > `"$LogFile`" 2>&1`""
    $task = @{
        TaskName  = $TaskName
        Action    = New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\cmd.exe" -Argument $command
        Trigger   = New-ScheduledTaskTrigger -AtStartup
        Principal = New-ScheduledTaskPrincipal -UserId "S-1-5-18" -LogonType ServiceAccount -RunLevel Highest
        Settings  = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
            -StartWhenAvailable -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1) -ExecutionTimeLimit ([TimeSpan]::Zero)
    }
    Register-ScheduledTask @task -Force | Out-Null
    Start-ScheduledTask -TaskName $TaskName
}

if (-not [IO.Path]::IsPathRooted($InstallDir) -or $InstallDir -match '["%&|<>^\r\n]') { throw "-InstallDir must be a full path." }

if ($Uninstall) {
    if ($DryRun) {
        Write-Output "Would remove $DestBinary and the task $TaskName, and keep $ConfigDir."
        return
    }
    Assert-Administrator
    Remove-AgentTask
    foreach ($path in @($DestBinary, $StatusFile)) {
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Force }
    }
    Write-Output "The agent is removed. Its settings are still in $ConfigDir."
    return
}

if ($Version -notmatch '^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$') { throw "-Version must look like v3.0.0-alpha.1." }
$Version = "v" + $Version.TrimStart("v")
if (-not $HubUrl) { throw "Give the Hub's address with -HubUrl, like https://192.0.2.10:8443." }
$HubUrl = $HubUrl.TrimEnd("/")
Assert-Url $HubUrl "-HubUrl"
if (-not $DownloadUrl) { $DownloadUrl = "https://github.com/labtether/labtether/releases/download/$Version" }
$DownloadUrl = $DownloadUrl.TrimEnd("/")
Assert-Url $DownloadUrl "-DownloadUrl"
if ($env:PROCESSOR_ARCHITECTURE -ne "AMD64") { throw "There is no agent for Windows on $env:PROCESSOR_ARCHITECTURE." }
$archive = "rust-windows-xwin-amd64-$Version.tar.gz"
if ($CaCertPath -and $CaFingerprint) { throw "Use -CaCertPath or -CaFingerprint, not both." }
if ($CaCertPath -and (Get-Content -LiteralPath $CaCertPath -Raw) -notmatch '-----BEGIN CERTIFICATE-----') {
    throw "$CaCertPath is not a PEM certificate."
}

if ($DryRun) {
    Write-Output "Would download $DownloadUrl/$archive, install it as $DestBinary and connect it to $HubUrl."
    return
}

Assert-Administrator
if ($TokenFile) { $Token = (Get-Content -LiteralPath $TokenFile -Raw) }
if (-not $Token -and -not (Test-Path -LiteralPath $TokenDest) -and -not (Test-Path -LiteralPath $Credential)) {
    $secure = Read-Host -Prompt "Token for this device" -AsSecureString
    $Token = (New-Object Net.NetworkCredential("", $secure)).Password
    if (-not $Token) { throw "A token is needed. Nothing was installed." }
}
$Token = "$Token".Trim()
if ($Token -match '\s') { throw "The token must not contain spaces." }

[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$tmpDir = Join-Path ([IO.Path]::GetTempPath()) ("labtether-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tmpDir | Out-Null
try {
    Set-AdminOnlyAccess $tmpDir
    Invoke-WebRequest -Uri "$DownloadUrl/SHA256SUMS" -OutFile "$tmpDir\SHA256SUMS" -UseBasicParsing
    Invoke-WebRequest -Uri "$DownloadUrl/$archive" -OutFile "$tmpDir\$archive" -UseBasicParsing
    $expected = Get-ExpectedHash "$tmpDir\SHA256SUMS" $archive
    if ((Get-FileHash -LiteralPath "$tmpDir\$archive" -Algorithm SHA256).Hash -ne $expected) {
        throw "The checksum of $archive does not match. Nothing was installed."
    }
    & "$env:SystemRoot\System32\tar.exe" -xzf "$tmpDir\$archive" -C $tmpDir "./$BinaryName"
    if ($LASTEXITCODE -ne 0) { throw "$archive does not contain the agent." }
    $newBinary = "$tmpDir\$BinaryName"
    & $newBinary help status | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Agent $Version is too old for this script. Give a newer -Version." }

    $newCa = "$tmpDir\ca.crt"
    if ($CaCertPath) {
        Copy-Item -LiteralPath $CaCertPath -Destination $newCa
    } elseif ($CaFingerprint) {
        & $newBinary trust-hub --hub-url $HubUrl --fingerprint $CaFingerprint --out $newCa
        if ($LASTEXITCODE -ne 0) { throw "Nothing was installed." }
    }

    foreach ($dir in @($ConfigDir, $InstallDir)) {
        if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir | Out-Null }
    }
    Set-AdminOnlyAccess $ConfigDir
    Remove-AgentTask
    if ($Token -and (Test-Path -LiteralPath $Credential)) { Save-OldAccess "$tmpDir\old" }
    if ($Token) {
        [IO.File]::WriteAllText($TokenDest, $Token)
        Set-AdminOnlyAccess $TokenDest
    }
    $hasCa = Test-Path -LiteralPath $newCa
    if ($hasCa) { [IO.File]::WriteAllText($CaDest, [IO.File]::ReadAllText($newCa)) }
    Write-EnvFile $hasCa

    if (Test-Path -LiteralPath $StatusFile) { Remove-Item -LiteralPath $StatusFile -Force }
    Copy-Item -LiteralPath $newBinary -Destination $DestBinary -Force
    Register-AgentTask

    Write-Output "Installed agent $Version. Connecting to $HubUrl"
    & $DestBinary status --wait $WaitSeconds
    if ($LASTEXITCODE -eq 0) {
        if (Test-Path -LiteralPath "$Credential.old") { Remove-Item -LiteralPath "$Credential.old" -Force }
        return
    }
    # 3: the Hub does not accept the new token.
    if ($LASTEXITCODE -eq 3 -and (Test-Path -LiteralPath "$tmpDir\old")) {
        Restore-OldAccess "$tmpDir\old"
        throw "This device keeps the access it had."
    }
    throw "The agent is installed but not connected. It keeps trying. Log: $LogCommand"
} finally {
    Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
