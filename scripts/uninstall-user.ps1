<#
.SYNOPSIS
    Remove the per-user Scintilla installation and registration.

.DESCRIPTION
    Reverses install-user.ps1: removes the HKCU application, ProgID,
    capabilities and App Paths entries, drops the Scintilla.TextFile value
    from each OpenWithProgids key (the extension keys themselves are never
    deleted), removes the Start Menu shortcut and the installed binary.

    Settings and sessions in %APPDATA%\Scintilla are intentionally kept.

.EXAMPLE
    .\scripts\uninstall-user.ps1

.EXAMPLE
    .\scripts\uninstall-user.ps1 -WhatIf
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param()

$ErrorActionPreference = 'Stop'

$installDir = Join-Path $env:LOCALAPPDATA 'Programs\Scintilla'
$destExe = Join-Path $installDir 'scintilla-notepad.exe'
$shortcutPath = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Scintilla.lnk'

$progId = 'Scintilla.TextFile'
$appName = 'Scintilla'
$supportedExtensions = @(
    '.txt', '.log', '.md', '.ini', '.cfg', '.json', '.toml',
    '.csv', '.yml', '.yaml', '.xml', '.rs'
)

$running = Get-Process -Name 'scintilla-notepad' -ErrorAction SilentlyContinue | Where-Object {
    try { $_.Path -eq $destExe } catch { $false }
}
if ($running) {
    Write-Host "Scintilla is running from $destExe" -ForegroundColor Yellow
    Write-Host 'Close it and run this script again.' -ForegroundColor Yellow
    exit 1
}

function Remove-RegKey {
    param([string]$Path)
    if (Test-Path -LiteralPath $Path) {
        Remove-Item -LiteralPath $Path -Recurse -ErrorAction SilentlyContinue
    }
}

# Removing this key also drops NoOpenWith and the legacy
# SupportedTypes subkey the installer may have written.
$appKey = 'HKCU:\Software\Classes\Applications\scintilla-notepad.exe'
if ($PSCmdlet.ShouldProcess($appKey, 'Remove application registration')) {
    Remove-RegKey $appKey
}

$progIdKey = 'HKCU:\Software\Classes\' + $progId
if ($PSCmdlet.ShouldProcess($progIdKey, 'Remove text-file ProgID')) {
    Remove-RegKey $progIdKey
}

foreach ($ext in $supportedExtensions) {
    $openWithKey = 'HKCU:\Software\Classes\' + $ext + '\OpenWithProgids'
    if ((Test-Path -LiteralPath $openWithKey) -and
        $PSCmdlet.ShouldProcess($openWithKey, "Remove value '$progId'")) {
        Remove-ItemProperty -Path $openWithKey -Name $progId -ErrorAction SilentlyContinue
    }
}

# Legacy manual-browse handlers for our exe: <ext>_auto_file ProgIDs and
# OpenWithList MRU letters. Remove only Scintilla-owned ones that are not
# the user's current choice; other apps' keys and UserChoice stay.
foreach ($ext in $supportedExtensions) {
    $autoFile = $ext.TrimStart('.') + '_auto_file'
    $autoFileKey = 'HKCU:\Software\Classes\' + $autoFile
    $commandKey = $autoFileKey + '\shell\open\command'
    if (-not (Test-Path -LiteralPath $commandKey)) { continue }
    $command = [string](Get-ItemProperty -LiteralPath $commandKey -ErrorAction SilentlyContinue).'(default)'
    if ($command -notmatch '(?i)scintilla-notepad\.exe') { continue }
    $userChoice = (Get-ItemProperty -LiteralPath ('HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\' + $ext + '\UserChoice') -ErrorAction SilentlyContinue).ProgId
    if ($userChoice -eq $autoFile) { continue }
    $legacyProgids = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\' + $ext + '\OpenWithProgids'
    if (Test-Path -LiteralPath $legacyProgids) {
        if ($PSCmdlet.ShouldProcess($legacyProgids, "Remove legacy value '$autoFile'")) {
            Remove-ItemProperty -LiteralPath $legacyProgids -Name $autoFile -ErrorAction SilentlyContinue
        }
    }
    if ($PSCmdlet.ShouldProcess($autoFileKey, 'Remove legacy Scintilla file handler')) {
        Remove-Item -LiteralPath $autoFileKey -Recurse -ErrorAction SilentlyContinue
    }
}

foreach ($ext in $supportedExtensions) {
    $mruKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\' + $ext + '\OpenWithList'
    if (-not (Test-Path -LiteralPath $mruKey)) { continue }
    $mru = Get-ItemProperty -LiteralPath $mruKey
    $letters = @($mru.PSObject.Properties | Where-Object {
            $_.Name -match '^[A-Za-z]$' -and ([string]$_.Value) -ieq 'scintilla-notepad.exe'
        } | ForEach-Object { $_.Name })
    if ($letters.Count -eq 0) { continue }
    if ($PSCmdlet.ShouldProcess($mruKey, "Remove Scintilla MRU entries ($($letters -join ', '))")) {
        foreach ($letter in $letters) {
            Remove-ItemProperty -LiteralPath $mruKey -Name $letter -ErrorAction SilentlyContinue
        }
        $oldMru = [string](Get-ItemProperty -LiteralPath $mruKey -Name 'MRUList' -ErrorAction SilentlyContinue).MRUList
        if ($oldMru) {
            $newMru = -join ($oldMru.ToCharArray() | Where-Object { $letters -notcontains [string]$_ })
            Set-ItemProperty -LiteralPath $mruKey -Name 'MRUList' -Value $newMru
        }
    }
}

$capabilitiesRoot = 'HKCU:\Software\Scintilla'
if ($PSCmdlet.ShouldProcess($capabilitiesRoot, 'Remove default-app capabilities')) {
    Remove-RegKey $capabilitiesRoot
}

$registeredKey = 'HKCU:\Software\RegisteredApplications'
if ((Test-Path -LiteralPath $registeredKey) -and
    $PSCmdlet.ShouldProcess($registeredKey, "Remove value '$appName'")) {
    Remove-ItemProperty -Path $registeredKey -Name $appName -ErrorAction SilentlyContinue
}

$appPathKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\scintilla-notepad.exe'
if ($PSCmdlet.ShouldProcess($appPathKey, 'Remove App Paths entry')) {
    Remove-RegKey $appPathKey
}

$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Scintilla'
if ($PSCmdlet.ShouldProcess($uninstallKey, 'Remove Installed apps entry')) {
    Remove-RegKey $uninstallKey
}

if ($PSCmdlet.ShouldProcess($shortcutPath, 'Remove Start Menu shortcut')) {
    Remove-Item -LiteralPath $shortcutPath -ErrorAction SilentlyContinue
}

if ($PSCmdlet.ShouldProcess($installDir, 'Remove installed files')) {
    Remove-Item -LiteralPath $installDir -Recurse -ErrorAction SilentlyContinue
}

if (-not $WhatIfPreference) {
    if (-not ('ScintillaSetup.ShellNotify' -as [type])) {
        Add-Type -Namespace ScintillaSetup -Name ShellNotify -MemberDefinition @'
[DllImport("shell32.dll")]
public static extern void SHChangeNotify(uint wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);
'@
    }
    [ScintillaSetup.ShellNotify]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)
}

Write-Host ''
Write-Host 'Uninstalled. Settings and sessions in %APPDATA%\Scintilla were kept.'
