# The rules of install-agent.ps1: Assert-OnlyAdminsCanChange and Assert-OnlyAdminsCanMove.
# Prints "closed", or the first path that another account can change.
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$sidType = [Security.Principal.SecurityIdentifier]
$trustedSet = New-Object "System.Collections.Generic.HashSet[string]" ([System.StringComparer]::OrdinalIgnoreCase)
foreach ($sid in @("S-1-5-18", "S-1-5-32-544", "S-1-3-0",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464")) { [void]$trustedSet.Add($sid) }
try {
    $groupName = (New-Object $sidType("S-1-5-32-544")).Translate([Security.Principal.NTAccount]).Value.Split("\")[-1]
    $group = [ADSI]"WinNT://./$groupName,group"
    foreach ($member in @($group.Invoke("Members"))) {
        try {
            $raw = $member.GetType().InvokeMember("objectSid", "GetProperty", $null, $member, $null)
            if ($raw) { [void]$trustedSet.Add((New-Object $sidType($raw, 0)).Value) }
        } catch {}
    }
} catch {}
$trusted = [string[]]@($trustedSet)

function Test-Open([string]$Path, [int]$Rights, [bool]$OnlyHere) {
    if ((Get-Item -LiteralPath $Path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { return $true }
    $acl = Get-Acl -LiteralPath $Path
    if ($acl.GetOwner($sidType).Value -notin $trusted) { return $true }
    foreach ($rule in $acl.GetAccessRules($true, $true, $sidType)) {
        # A rule that is only passed on says nothing about this folder.
        if ($OnlyHere -and "$($rule.PropagationFlags)" -match "InheritOnly") { continue }
        if ("$($rule.AccessControlType)" -eq "Allow" -and $rule.IdentityReference.Value -notin $trusted -and
            ([int]$rule.FileSystemRights -band $Rights)) { return $true }
    }
    return $false
}

$program = $env:LABTETHER_CHECK_PROGRAM
$folder = [IO.DirectoryInfo](Split-Path -Parent $program)
foreach ($path in @($program, $folder.FullName)) {
    if (Test-Open $path 0x500D0156 $false) { Write-Output $path; exit 0 }
}
$own = Join-Path $folder.FullName ".labtether-update"
if ((Test-Path -LiteralPath $own) -and (Test-Open $own 0x500D0156 $false)) { Write-Output $own; exit 0 }
$folder = $folder.Parent
while ($folder) {
    $rights = 0x100C0040
    if ($folder.Parent) { $rights = $rights -bor 0x10000 }
    if (Test-Open $folder.FullName $rights $true) { Write-Output $folder.FullName; exit 0 }
    $folder = $folder.Parent
}
Write-Output "closed"
