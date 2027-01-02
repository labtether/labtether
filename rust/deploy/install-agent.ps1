<#
.SYNOPSIS
Installs the LabTether agent on Windows and connects it to a Hub.

.DESCRIPTION
Run it in PowerShell as an administrator. The agent runs as the Windows service
"LabTetherAgent" from the next start of Windows on, and right away. To update by hand,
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
.PARAMETER From
Take the programs and SHA256SUMS from this folder instead of a download.
.PARAMETER WithApp
Install the LabTether Agent app too, which shows the agent in the tray. This is the
default when the release has it.
.PARAMETER NoApp
Install only the agent without its app.
.PARAMETER DryRun
Show what would be done, change nothing.
.PARAMETER Uninstall
Remove the program, its app and its service, keep the settings.
#>
param(
    [string]$HubUrl = "",
    [string]$Token = "",
    [Alias("EnrollTokenFile")][string]$TokenFile = "",
    [string]$CaFingerprint = "",
    [string]$CaCertPath = "",
    [string]$Version = "v3.0.0-rc.1",
    [string]$DownloadUrl = "",
    [string]$InstallDir = "$env:ProgramFiles\LabTether",
    [string]$From = "",
    [switch]$NoRemoteView,
    [switch]$WithApp,
    [switch]$NoApp,
    [switch]$DryRun,
    [switch]$Uninstall
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$ServiceName = "LabTetherAgent"
# The helper for Remote View starts with the session of each person who signs in.
$ScreenTaskName = "LabTetherScreen"
# So does the app, which shows the agent in the tray. Its own installer writes the same value.
$RunKey = "HKLM:\Software\Microsoft\Windows\CurrentVersion\Run"
$AppName = "LabTether Agent"
$WaitSeconds = 30
$ConfigDir = "$env:ProgramData\LabTether"
$TokenDest = "$ConfigDir\agent-token"
$CaDest = "$ConfigDir\ca.crt"
$EnvFile = "$ConfigDir\agent.env"
# Every account may read the status in this folder, which the agent makes. An agent of
# 3.0.0-rc.1 had it in the folder above.
$PublicDir = "$ConfigDir\public"
$StatusFiles = @("$PublicDir\agent-status.json", "$ConfigDir\agent-status.json")
# The Hub gives each device its own credential when it joins with a token.
$Credential = "$ConfigDir\device-credential.json"
# The access of this device while a new token is tried. It is complete when it exists.
$OldAccess = "$ConfigDir\previous-access"
$AccessFiles = @("agent.env", "agent-token", "ca.crt", "device-credential.json")
$LogFile = "$ConfigDir\agent.log"
$BinaryName = "labtether-agent-rs.exe"
$DestBinary = "$InstallDir\$BinaryName"
$HelperName = "labtether-screen-helper.exe"
$DestHelper = "$InstallDir\$HelperName"
$DestApp = "$InstallDir\labtether-agent-app.exe"
# The files of an update that the agent did itself.
$UpdateDir = "$InstallDir\.labtether-update"
$LogCommand = "Get-Content -Tail 50 '$LogFile'"
$System = "S-1-5-18"
$Administrators = "S-1-5-32-544"
$Users = "S-1-5-32-545"
$TrustedInstaller = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
$CreatorOwner = "S-1-3-0"
# The rights to write, delete, change access and take ownership, also in their generic form.
$ChangeRights = 0x500D0156
# The rights to put another folder in the place of one inside: delete inside it, change its
# access, take ownership. With $DeleteRight also to move the folder itself away.
$ReplaceRights = 0x100C0040
$DeleteRight = 0x10000

function Assert-Url([string]$Url, [string]$Label) {
    $uri = $null
    if (-not [Uri]::TryCreate($Url, [UriKind]::Absolute, [ref]$uri) -or -not $uri.Host -or $Url -match '\s') {
        throw "$Label must be an address like https://192.0.2.10:8443."
    }
    if ($uri.UserInfo) { throw "$Label must not contain a user name or password." }
    $local = $uri.Scheme -eq "http" -and $uri.Host -in @("127.0.0.1", "localhost")
    if ($uri.Scheme -ne "https" -and -not $local) { throw "$Label must start with https://." }
}

function Set-AdminOnlyAccess([string]$Path, [switch]$UsersMayRead) {
    $isDirectory = Test-Path -LiteralPath $Path -PathType Container
    $acl = if ($isDirectory) { New-Object Security.AccessControl.DirectorySecurity } else { New-Object Security.AccessControl.FileSecurity }
    $acl.SetAccessRuleProtection($true, $false)
    $inherit = if ($isDirectory) { "ContainerInherit,ObjectInherit" } else { "None" }
    foreach ($sidText in @($System, $Administrators)) {
        $sid = New-Object Security.Principal.SecurityIdentifier($sidText)
        $acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($sid, "FullControl", $inherit, "None", "Allow")))
    }
    if ($UsersMayRead) {
        $sid = New-Object Security.Principal.SecurityIdentifier($Users)
        $acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($sid, "ReadAndExecute", $inherit, "None", "Allow")))
    }
    $acl.SetOwner((New-Object Security.Principal.SecurityIdentifier($Administrators)))
    Set-Acl -LiteralPath $Path -AclObject $acl
}

# Returns SYSTEM, BUILTIN\Administrators, and local administrator account SIDs.
# Folders made by an administrator in OpenSSH or older installs carry that account's SID.
function Get-AdminSids {
    $sids = New-Object "System.Collections.Generic.HashSet[string]" ([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($sid in @($System, $Administrators)) { [void]$sids.Add($sid) }
    $current = [Security.Principal.WindowsIdentity]::GetCurrent()
    if ((New-Object Security.Principal.WindowsPrincipal($current)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) -and $current.User) {
        [void]$sids.Add($current.User.Value)
    }
    try {
        $groupName = (New-Object Security.Principal.SecurityIdentifier($Administrators)).Translate([Security.Principal.NTAccount]).Value.Split("\")[-1]
        $group = [ADSI]"WinNT://./$groupName,group"
        foreach ($member in @($group.Invoke("Members"))) {
            try {
                $raw = $member.GetType().InvokeMember("objectSid", "GetProperty", $null, $member, $null)
                if ($raw) { [void]$sids.Add((New-Object Security.Principal.SecurityIdentifier($raw, 0)).Value) }
            } catch {}
        }
    } catch {}
    return [string[]]@($sids)
}

# Every account may make folders in ProgramData. Settings from a folder that another
# account made would tell the agent, which runs as SYSTEM, what to do.
function Assert-AdminOwned([string]$Path, [string[]]$Owners) {
    $item = Get-Item -LiteralPath $Path -Force
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "$Path is a link. Delete it and run this script again. Nothing was installed."
    }
    $owner = (Get-Acl -LiteralPath $Path).GetOwner([Security.Principal.SecurityIdentifier]).Value
    if ($owner -notin $Owners) {
        throw "$Path was made by an account that is not an administrator. Delete it and run this script again. Nothing was installed."
    }
}

function Assert-AdminOwnedTree([string]$Path) {
    Assert-AdminOwned $Path $AdminOwners
    if (Test-Path -LiteralPath $Path -PathType Container) {
        foreach ($child in @(Get-ChildItem -LiteralPath $Path -Force)) { Assert-AdminOwnedTree $child.FullName }
    }
}

# The program runs as SYSTEM, so no other account may be able to swap it.
function Assert-OnlyAdminsCanChange([string]$Path) {
    $trusted = @($AdminOwners) + @($TrustedInstaller, $CreatorOwner)
    Assert-AdminOwned $Path $trusted
    $rules = (Get-Acl -LiteralPath $Path).GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
    foreach ($rule in $rules) {
        if ("$($rule.AccessControlType)" -eq "Allow" -and $rule.IdentityReference.Value -notin $trusted -and
            ([int]$rule.FileSystemRights -band $ChangeRights)) {
            throw "Other accounts can change $Path. Choose another folder with -InstallDir. Nothing was installed."
        }
    }
}

# Checks every folder above the one of the program that exists. Whoever can move one of them
# away can put another program there. Making new folders beside it is harmless, and Windows
# lets every account do that on drive C. A drive itself cannot be moved away.
function Assert-OnlyAdminsCanMove([string]$Path) {
    $trusted = @($AdminOwners) + @($TrustedInstaller, $CreatorOwner)
    $folder = ([IO.DirectoryInfo]$Path).Parent
    while ($folder) {
        $name = $folder.FullName
        $rights = $ReplaceRights
        if ($folder.Parent) { $rights = $rights -bor $DeleteRight }
        $folder = $folder.Parent
        if (-not (Test-Path -LiteralPath $name)) { continue }
        if ((Get-Item -LiteralPath $name -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "$name is a link. Give -InstallDir the path without links. Nothing was installed."
        }
        $acl = Get-Acl -LiteralPath $name
        $open = $acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted
        foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
            # A rule that is only passed on says nothing about this folder.
            if ("$($rule.AccessControlType)" -eq "Allow" -and "$($rule.PropagationFlags)" -notmatch "InheritOnly" -and
                $rule.IdentityReference.Value -notin $trusted -and ([int]$rule.FileSystemRights -band $rights)) { $open = $true }
        }
        if ($open) {
            throw "Other accounts can change $name, which holds the program's folder. Choose another folder with -InstallDir. Nothing was installed."
        }
    }
}

# Makes the folder and those above it that are missing. Everybody may write to a new folder
# directly on a drive, so they are closed to other accounts.
function New-InstallDir([string]$Path) {
    if (Test-Path -LiteralPath $Path) { return }
    $parent = Split-Path -Parent $Path
    if ($parent) { New-InstallDir $parent }
    New-Item -ItemType Directory -Path $Path | Out-Null
    if ($Path -ne "$env:ProgramFiles\LabTether") { Set-AdminOnlyAccess $Path -UsersMayRead }
}

function Assert-Administrator {
    $identity = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $identity.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw "Run this script in PowerShell as an administrator."
    }
}

# Stopping the task ends only its first program. The loop below it stays, and would start
# the helper again every 10 seconds, also while its file is replaced or after an uninstall.
function Stop-ScreenHelperLoops {
    Get-CimInstance -ClassName Win32_Process -Filter "Name='conhost.exe' OR Name='cmd.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -and $_.CommandLine.Contains("\$HelperName") } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
}

function Remove-AgentService {
    # Remove any legacy LabTetherAgent scheduled task and the screen helper logon task.
    foreach ($name in @($ServiceName, $ScreenTaskName)) {
        if (Get-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue) {
            Stop-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue
            Unregister-ScheduledTask -TaskName $name -Confirm:$false
        }
    }
    Stop-ScreenHelperLoops
    $hadService = $false
    if (Get-Service -Name $ServiceName -ErrorAction SilentlyContinue) {
        $hadService = $true
        Stop-Service -Name $ServiceName -Force -ErrorAction SilentlyContinue
        $stopDeadline = (Get-Date).AddSeconds(15)
        while ((Get-Date) -lt $stopDeadline) {
            $svc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
            if (-not $svc -or $svc.Status -eq "Stopped") { break }
            Start-Sleep -Milliseconds 250
        }
        & "$env:SystemRoot\System32\sc.exe" delete $ServiceName | Out-Null
        if ($LASTEXITCODE -notin @(0, 1060, 1072)) {
            throw "Could not remove the existing $ServiceName service (sc.exe exit $LASTEXITCODE)."
        }
    }
    # Terminate any lingering binaries (including aside-*.exe from self-updates and legacy 2.0 agents)
    # after sc.exe delete so SCM recovery does not restart them and DELETE_PENDING completes promptly.
    $updatePrefix = "$UpdateDir\"
    Get-Process -ErrorAction SilentlyContinue |
        Where-Object {
            $_.Path -and (
                $_.Path -in @($DestBinary, $DestHelper, "$InstallDir\labtether-agent.exe") -or
                $_.Path.StartsWith($updatePrefix, [StringComparison]::OrdinalIgnoreCase)
            )
        } |
        ForEach-Object { Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue; $_.WaitForExit(5000) | Out-Null }
    if ($hadService) {
        $delDeadline = (Get-Date).AddSeconds(15)
        while ((Get-Date) -lt $delDeadline -and (Get-Service -Name $ServiceName -ErrorAction SilentlyContinue)) {
            Start-Sleep -Milliseconds 250
        }
        if (Get-Service -Name $ServiceName -ErrorAction SilentlyContinue) {
            throw "Timed out waiting for Windows to finish deleting the existing $ServiceName service."
        }
    }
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

function Copy-IfThere([string]$Name, [string]$From, [string]$To) {
    $source = Join-Path $From $Name
    if (Test-Path -LiteralPath $source) { Copy-Item -LiteralPath $source -Destination (Join-Path $To $Name) -Force }
}

# Puts the access of this device aside before a new token is tried.
function Save-OldAccess {
    $draft = "$OldAccess.new"
    if (Test-Path -LiteralPath $draft) { Remove-Item -LiteralPath $draft -Recurse -Force }
    New-Item -ItemType Directory -Path $draft | Out-Null
    foreach ($name in $AccessFiles) { Copy-IfThere $name $ConfigDir $draft }
    Rename-Item -LiteralPath $draft -NewName (Split-Path -Leaf $OldAccess)
    Remove-Item -LiteralPath $Credential -Force
}

# Renamed first, so that a stop halfway leaves no incomplete copy to put back.
function Remove-OldAccess {
    $draft = "$OldAccess.new"
    if (Test-Path -LiteralPath $draft) { Remove-Item -LiteralPath $draft -Recurse -Force }
    Rename-Item -LiteralPath $OldAccess -NewName (Split-Path -Leaf $draft)
    Remove-Item -LiteralPath $draft -Recurse -Force
}

# Returns $false when the Hub already gave this device a new credential for the new token.
function Restore-OldAccess {
    $saved = Join-Path $OldAccess (Split-Path -Leaf $Credential)
    if ((Test-Path -LiteralPath $Credential) -and
        (Get-Content -LiteralPath $Credential -Raw) -ne (Get-Content -LiteralPath $saved -Raw)) {
        Remove-OldAccess
        return $false
    }
    foreach ($name in $AccessFiles) {
        $path = Join-Path $ConfigDir $name
        if (-not (Test-Path -LiteralPath (Join-Path $OldAccess $name)) -and (Test-Path -LiteralPath $path)) {
            Remove-Item -LiteralPath $path -Force
        }
        Copy-IfThere $name $OldAccess $ConfigDir
    }
    Remove-OldAccess
    return $true
}

function Register-AgentService {
    $binPath = "`"$DestBinary`" service run"
    New-Service -Name $ServiceName -BinaryPathName $binPath -DisplayName "LabTether Agent" `
        -Description "LabTether host monitoring and management agent" -StartupType Automatic | Out-Null
    & "$env:SystemRoot\System32\sc.exe" failure $ServiceName reset= 86400 actions= restart/2000/restart/5000/restart/10000 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Could not configure recovery for $ServiceName." }
    & "$env:SystemRoot\System32\sc.exe" failureflag $ServiceName 1 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Could not enable failure recovery flag for $ServiceName." }
    Start-Service -Name $ServiceName

    if (-not $NoRemoteView -and (Test-Path -LiteralPath $DestHelper)) {
        # Runs in the interactive session of each signed-in user (Session 0 services cannot capture screens).
        $loop = "for /l %i in (1,0,2) do (`"$DestHelper`" & ping -n 11 127.0.0.1 >nul)"
        $screen = @{
            TaskName  = $ScreenTaskName
            Action    = New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\conhost.exe" -Argument "--headless `"$env:SystemRoot\System32\cmd.exe`" /d /q /s /c `"$loop`""
            Trigger   = New-ScheduledTaskTrigger -AtLogOn
            Principal = New-ScheduledTaskPrincipal -GroupId $Users -RunLevel Limited
            Settings  = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
                -MultipleInstances Parallel -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1) -ExecutionTimeLimit ([TimeSpan]::Zero)
        }
        Register-ScheduledTask @screen -Force | Out-Null
        Start-ScheduledTask -TaskName $ScreenTaskName
    }
}

function Stop-AgentApp {
    Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $DestApp } |
        ForEach-Object { Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue; $_.WaitForExit(5000) | Out-Null }
}

# Also removes the folder from which the app sets up a device, when nothing keeps it open.
function Remove-AgentApp {
    Remove-ItemProperty -Path $RunKey -Name $AppName -ErrorAction SilentlyContinue
    Stop-AgentApp
    Remove-IfThere $DestApp
    Remove-Item -LiteralPath "$InstallDir\setup" -Recurse -Force -ErrorAction SilentlyContinue
}

# Puts a downloaded app in its place, and lets the one that is there start with each session.
function Install-AgentApp([string]$NewApp) {
    if ($NewApp) {
        Stop-AgentApp
        Copy-Item -LiteralPath $NewApp -Destination $DestApp -Force
    }
    if (-not (Test-Path -LiteralPath $DestApp)) { return }
    Set-ItemProperty -Path $RunKey -Name $AppName -Value "`"$DestApp`" --background"
    if ($NewApp -and (Get-Process -Id $PID).SessionId -ne 0) {
        # Explorer starts it with the rights of the person, and not with the ones of this script.
        & "$env:SystemRoot\explorer.exe" $DestApp
    }
}

# Whether the first version is higher. 3.0.0-rc.1 comes before 3.0.0.
function Test-Newer([string]$One, [string]$Other) {
    $keys = foreach ($version in @($One, $Other)) {
        if ($version -notmatch '-') { $version += "~" }
        [regex]::Replace($version, '\d+', { param($number) $number.Value.PadLeft(8, "0") })
    }
    return [string]::CompareOrdinal($keys[0], $keys[1]) -gt 0
}

function Get-ProgramVersion([string]$Path) { return "v" + ("$(& $Path --version)" -split " ")[-1] }

function Remove-IfThere([string[]]$Paths) {
    foreach ($path in $Paths) {
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
    }
}

# Brings one file of the release to the temporary folder and checks it there.
function Get-ReleaseFile([string]$Name) {
    $path = "$tmpDir\$Name"
    if ($Name -ne "SHA256SUMS") { $expected = Get-ExpectedHash "$tmpDir\SHA256SUMS" $Name }
    if ($From) {
        Copy-Item -LiteralPath (Join-Path $From $Name) -Destination $path
    } else {
        Invoke-WebRequest -Uri "$DownloadUrl/$Name" -OutFile $path -UseBasicParsing
    }
    if ($Name -ne "SHA256SUMS" -and (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $expected) {
        throw "The checksum of $Name does not match. Nothing was installed."
    }
    return $path
}

if (-not [IO.Path]::IsPathRooted($InstallDir) -or $InstallDir -match '["%&|<>^\r\n]') { throw "-InstallDir must be a full path." }

if ($Uninstall) {
    if ($DryRun) {
        Write-Output "Would remove $DestBinary, the app $DestApp, the $ServiceName service and the $ScreenTaskName task, and keep $ConfigDir."
        return
    }
    Assert-Administrator
    Remove-AgentService
    Remove-AgentApp
    Remove-IfThere (@($DestBinary, $DestHelper, $UpdateDir, $PublicDir) + $StatusFiles + ($StatusFiles | ForEach-Object { "$_.lock" }))
    if ((Test-Path -LiteralPath $InstallDir) -and -not (Get-ChildItem -LiteralPath $InstallDir -Force)) {
        Remove-Item -LiteralPath $InstallDir -Force
    }
    Write-Output "The agent is removed. Its settings are still in $ConfigDir."
    return
}

if ($Version -notmatch '^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$') { throw "-Version must look like v3.0.0-rc.1." }
$Version = "v" + $Version.TrimStart("v")
if (-not $HubUrl) { throw "Give the Hub's address with -HubUrl, like https://192.0.2.10:8443." }
$HubUrl = $HubUrl.TrimEnd("/")
Assert-Url $HubUrl "-HubUrl"
if (-not $DownloadUrl) { $DownloadUrl = "https://github.com/labtether/labtether/releases/download/$Version" }
$DownloadUrl = $DownloadUrl.TrimEnd("/")
Assert-Url $DownloadUrl "-DownloadUrl"
if ($env:PROCESSOR_ARCHITECTURE -ne "AMD64") { throw "There is no agent for Windows on $env:PROCESSOR_ARCHITECTURE." }
# The same file that an agent downloads when it updates itself.
$program = "labtether-agent-rs-$($Version.Substring(1))-windows-amd64.exe"
$helperProgram = "labtether-screen-helper-$($Version.Substring(1))-windows-amd64.exe"
$appProgram = "labtether-agent-app-$($Version.Substring(1))-windows-amd64.exe"
$source = $DownloadUrl
$get = "download"
if ($From) {
    if (-not (Test-Path -LiteralPath $From -PathType Container)) { throw "There is no folder $From." }
    $source = $From
    $get = "check"
    $program = $BinaryName
    $helperProgram = $HelperName
    if (-not (Test-Path -LiteralPath (Join-Path $From $HelperName))) { $NoRemoteView = $true }
}
if ($CaCertPath -and $CaFingerprint) { throw "Use -CaCertPath or -CaFingerprint, not both." }
if ($CaCertPath -and (Get-Content -LiteralPath $CaCertPath -Raw) -notmatch '-----BEGIN CERTIFICATE-----') {
    throw "$CaCertPath is not a PEM certificate."
}

if ($DryRun) {
    Write-Output "Would $get $source/$program, install it as $DestBinary and connect it to $HubUrl."
    if (-not $NoRemoteView) {
        Write-Output "Would also $get $source/$helperProgram and install it as $DestHelper."
    }
    if (-not $From -and -not $NoApp) {
        Write-Output "Would also download $source/$appProgram, install it as $DestApp and start it with each session."
    }
    return
}

Assert-Administrator
$AdminOwners = Get-AdminSids
if ($TokenFile) { $Token = (Get-Content -LiteralPath $TokenFile -Raw) }
if (-not $Token -and -not (Test-Path -LiteralPath $TokenDest) -and -not (Test-Path -LiteralPath $Credential) -and
    -not (Test-Path -LiteralPath $OldAccess)) {
    $secure = Read-Host -Prompt "Token for this device" -AsSecureString
    $Token = (New-Object Net.NetworkCredential("", $secure)).Password
    if (-not $Token) { throw "A token is needed. Nothing was installed." }
}
$Token = "$Token".Trim()
if ($Token -match '\s') { throw "The token must not contain spaces." }

[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$tmpDir = Join-Path ([IO.Path]::GetTempPath()) ("labtether-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tmpDir | Out-Null
$switching = $false
try {
    Set-AdminOnlyAccess $tmpDir
    $sums = Get-ReleaseFile "SHA256SUMS"
    $newBinary = Get-ReleaseFile $program
    if (-not $NoRemoteView) { $newHelper = Get-ReleaseFile $helperProgram }
    $newApp = ""
    if (-not $From -and -not $NoApp -and ($WithApp -or (Select-String -LiteralPath $sums -SimpleMatch $appProgram -Quiet))) {
        $newApp = Get-ReleaseFile $appProgram
    }
    if ($From) { $Version = Get-ProgramVersion $newBinary }
    & $newBinary help status | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Agent $Version is too old for this script. Give a newer -Version." }

    $newCa = "$tmpDir\ca.crt"
    if ($CaCertPath) {
        Copy-Item -LiteralPath $CaCertPath -Destination $newCa
    } elseif ($CaFingerprint) {
        & $newBinary trust-hub --hub-url $HubUrl --fingerprint $CaFingerprint --out $newCa
        if ($LASTEXITCODE -ne 0) { throw "Nothing was installed." }
    }

    Assert-OnlyAdminsCanMove $InstallDir
    New-InstallDir $InstallDir
    Assert-OnlyAdminsCanChange $InstallDir
    # Once more, because another account could make a missing folder in the meantime.
    Assert-OnlyAdminsCanMove $InstallDir
    if ($From -and (Test-Path -LiteralPath $DestBinary) -and (Test-Newer (Get-ProgramVersion $DestBinary) $Version)) {
        # The agent updated itself since the folder came, so its programs stay.
        $Version = Get-ProgramVersion $DestBinary
        Copy-Item -LiteralPath $DestBinary -Destination $newBinary -Force
        if (-not $NoRemoteView -and (Test-Path -LiteralPath $DestHelper)) { Copy-Item -LiteralPath $DestHelper -Destination $newHelper -Force }
    }
    if (Test-Path -LiteralPath $ConfigDir) {
        Assert-AdminOwned $ConfigDir $AdminOwners
    } else {
        New-Item -ItemType Directory -Path $ConfigDir | Out-Null
    }
    # Closed to other accounts first, so that nothing can be added after the check.
    Set-AdminOnlyAccess $ConfigDir
    Assert-AdminOwnedTree $ConfigDir
    Remove-AgentService
    # An earlier run was cut off, for example by a power failure.
    if (Test-Path -LiteralPath $OldAccess) { Restore-OldAccess | Out-Null }
    if ($Token -and (Test-Path -LiteralPath $Credential)) {
        $switching = $true
        Save-OldAccess
    }
    if ($Token) {
        [IO.File]::WriteAllText($TokenDest, $Token)
        Set-AdminOnlyAccess $TokenDest
    }
    $hasCa = Test-Path -LiteralPath $newCa
    if ($hasCa) { [IO.File]::WriteAllText($CaDest, [IO.File]::ReadAllText($newCa)) }
    Write-EnvFile $hasCa

    Remove-IfThere $StatusFiles
    # An update that was still open is over: its earlier program must not come back.
    Remove-IfThere $UpdateDir
    Copy-Item -LiteralPath $newBinary -Destination $DestBinary -Force
    if (-not $NoRemoteView) {
        Copy-Item -LiteralPath $newHelper -Destination $DestHelper -Force
    } else {
        Remove-IfThere $DestHelper
    }
    Register-AgentService
    if ($NoApp) { Remove-AgentApp } else { Install-AgentApp $newApp }

    Write-Output "Installed agent $Version. Connecting to $HubUrl"
    & $DestBinary status --wait $WaitSeconds
    if ($LASTEXITCODE -eq 0) {
        if ($switching) { Remove-OldAccess }
        $switching = $false
        return
    }
    if ($switching) { throw "The agent did not connect with the new token." }
    throw "The agent is installed but not connected. It keeps trying. Log: $LogCommand"
} finally {
    # Whatever stopped this script before the new token worked, the device keeps its access.
    if ($switching -and (Test-Path -LiteralPath $OldAccess)) {
        Remove-AgentService
        if (Restore-OldAccess) {
            Write-Output "This device keeps the access it had."
        } else {
            Write-Output "This device has its new access. The agent keeps trying. Log: $LogCommand"
        }
        Remove-IfThere $StatusFiles
        if (Test-Path -LiteralPath $DestBinary) { Register-AgentService }
    }
    Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
