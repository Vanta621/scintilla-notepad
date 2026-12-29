<#
.SYNOPSIS
    Per-user (no elevation) installation of Scintilla.

.DESCRIPTION
    Copies the release binary to %LOCALAPPDATA%\Programs\Scintilla and
    registers it under HKCU only: an Applications entry, a
    Scintilla.TextFile ProgID, OpenWithProgids for the supported
    extensions, RegisteredApplications capabilities and an App Paths
    entry, plus a Start Menu shortcut. When the setup program has been
    built, it is copied in as uninstall.exe and Scintilla is listed under
    Settings -> Apps -> Installed apps.

    The application itself never writes the registry; everything here is
    user-scoped and reversible with uninstall-user.ps1. The same
    registrations are written by scintilla-setup.exe
    (setup\src\install.rs): change both together.

.PARAMETER Build
    Run "cargo build --release --workspace" before installing.

.PARAMETER BinaryOnly
    Update an existing install: build, keep the installed exe as
    scintilla-notepad.previous.exe, and put the new one in its place.
    The registry and the shortcut are not touched.

.EXAMPLE
    .\scripts\install-user.ps1 -Build

.EXAMPLE
    .\scripts\install-user.ps1 -BinaryOnly

.EXAMPLE
    .\scripts\install-user.ps1 -WhatIf
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [switch]$Build,
    [switch]$BinaryOnly
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$sourceExe = Join-Path $repoRoot 'target\release\scintilla-notepad.exe'
$installDir = Join-Path $env:LOCALAPPDATA 'Programs\Scintilla'
$destExe = Join-Path $installDir 'scintilla-notepad.exe'
$previousExe = Join-Path $installDir 'scintilla-notepad.previous.exe'
$shortcutPath = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Scintilla.lnk'

$appName = 'Scintilla'
$progId = 'Scintilla.TextFile'
$supportedExtensions = @(
    '.txt', '.log', '.md', '.ini', '.cfg', '.json', '.toml',
    '.csv', '.yml', '.yaml', '.xml', '.rs'
)
$openCommand = '"' + $destExe + '" -- "%1"'

if (-not $env:LOCALAPPDATA -or -not $env:APPDATA) {
    Write-Host 'LOCALAPPDATA/APPDATA are not set; cannot place the per-user install.' -ForegroundColor Yellow
    exit 1
}

if ($BinaryOnly -and -not (Test-Path -LiteralPath $destExe -PathType Leaf)) {
    Write-Host "Scintilla is not installed at $destExe" -ForegroundColor Yellow
    Write-Host 'Run this script with -Build for a full install.' -ForegroundColor Yellow
    exit 1
}

# --- Build or verify the release binary -----------------------------------
if (($Build -or $BinaryOnly) -and $PSCmdlet.ShouldProcess($repoRoot, 'cargo build --release --workspace')) {
    Write-Host 'Building the release binaries...'
    Push-Location $repoRoot
    try {
        & cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release --workspace failed (exit $LASTEXITCODE)."
        }
    }
    finally {
        Pop-Location
    }
}
if (-not (Test-Path -LiteralPath $sourceExe -PathType Leaf)) {
    Write-Host "No release binary at $sourceExe" -ForegroundColor Yellow
    Write-Host 'Run this script with -Build, or build first: cargo build --release' -ForegroundColor Yellow
    exit 1
}

# --- Never replace a running copy -----------------------------------------
$running = Get-Process -Name 'scintilla-notepad' -ErrorAction SilentlyContinue | Where-Object {
    try { $_.Path -eq $destExe } catch { $false }
}
if ($running) {
    Write-Host "Scintilla is running from $destExe" -ForegroundColor Yellow
    Write-Host 'Close it and run this script again: Windows cannot replace a running executable.' -ForegroundColor Yellow
    exit 1
}

# --- Update only the binary -----------------------------------------------
if ($BinaryOnly) {
    if ((Get-FileHash -LiteralPath $sourceExe).Hash -eq (Get-FileHash -LiteralPath $destExe).Hash) {
        Write-Host 'Already up to date.'
        exit 0
    }
    if ($PSCmdlet.ShouldProcess($destExe, 'Replace the installed exe, keeping the old one')) {
        # Copy beside the target first, so a failed copy leaves the
        # installed exe alone.
        $stagedExe = $destExe + '.new'
        Copy-Item -LiteralPath $sourceExe -Destination $stagedExe -Force
        Move-Item -LiteralPath $destExe -Destination $previousExe -Force
        try {
            Move-Item -LiteralPath $stagedExe -Destination $destExe
        }
        catch {
            Move-Item -LiteralPath $previousExe -Destination $destExe
            throw
        }
        Write-Host "Updated. The previous version is $previousExe"
    }
    exit 0
}

# --- Helpers --------------------------------------------------------------
function Set-RegValue {
    param(
        [Parameter(Mandatory)][string]$Path,
        [string]$Name,
        [string]$Value = ''
    )
    if (-not (Test-Path -LiteralPath $Path)) {
        New-Item -Path $Path -Force | Out-Null
    }
    if ($Name) {
        New-ItemProperty -Path $Path -Name $Name -Value $Value -PropertyType String -Force | Out-Null
    } else {
        Set-Item -Path $Path -Value $Value
    }
}

# Explorer reads the icon from a DefaultIcon subkey. Earlier installs wrote
# a value of that name on the key itself, which it ignores.
function Set-RegIcon {
    param([Parameter(Mandatory)][string]$Key)
    Set-RegValue ($Key + '\DefaultIcon') '' ($destExe + ',0')
    Remove-ItemProperty -LiteralPath $Key -Name 'DefaultIcon' -ErrorAction SilentlyContinue
}

# --- Install the binary ---------------------------------------------------
if ($PSCmdlet.ShouldProcess($installDir, 'Install scintilla-notepad.exe')) {
    New-Item -ItemType Directory -Path $installDir -Force | Out-Null
    Copy-Item -LiteralPath $sourceExe -Destination $destExe -Force
}

# --- HKCU registration (never UserChoice hash keys) -----------------------
$appKey = 'HKCU:\Software\Classes\Applications\scintilla-notepad.exe'
if ($PSCmdlet.ShouldProcess($appKey, 'Register application')) {
    Set-RegValue $appKey 'FriendlyAppName' $appName
    Set-RegIcon $appKey
    Set-RegValue ($appKey + '\shell\open\command') '' $openCommand
}

# The Scintilla.TextFile ProgID below is this app's Open-with handler. A
# SupportedTypes registration adds a second handler for the same exe, so
# earlier installs that wrote it are cleaned up on every run.
$supportedTypesKey = $appKey + '\SupportedTypes'
if ((Test-Path -LiteralPath $supportedTypesKey) -and
    $PSCmdlet.ShouldProcess($supportedTypesKey, 'Remove duplicate SupportedTypes registration')) {
    Remove-Item -LiteralPath $supportedTypesKey -Recurse -ErrorAction SilentlyContinue
}

# Manually browsing to the exe used to create <ext>_auto_file ProgIDs
# and OpenWithList MRU letters. Both add a second "Scintilla" handler
# next to Scintilla.TextFile. Remove only entries that point at our exe
# and are not the user's current choice; other apps' auto_file keys and
# UserChoice are never touched.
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

# The exe-based handler is fully gone now (SupportedTypes and the MRU
# letters above), so NoOpenWith written by an earlier installer version
# is no longer needed. Scintilla.TextFile stays the single Open-with
# handler and Default apps keeps using Capabilities.
if ($null -ne (Get-Item -LiteralPath $appKey).GetValue('NoOpenWith')) {
    if ($PSCmdlet.ShouldProcess($appKey, 'Clear NoOpenWith')) {
        Remove-ItemProperty -LiteralPath $appKey -Name 'NoOpenWith' -ErrorAction SilentlyContinue
    }
}

$progIdKey = 'HKCU:\Software\Classes\' + $progId
if ($PSCmdlet.ShouldProcess($progIdKey, 'Register text-file ProgID')) {
    Set-RegValue $progIdKey '' 'Text Document'
    Set-RegIcon $progIdKey
    Set-RegValue ($progIdKey + '\shell\open\command') '' $openCommand
}

foreach ($ext in $supportedExtensions) {
    $openWithKey = 'HKCU:\Software\Classes\' + $ext + '\OpenWithProgids'
    if ($PSCmdlet.ShouldProcess($openWithKey, "Offer $progId for $ext")) {
        Set-RegValue $openWithKey $progId ''
    }
}

$capabilitiesKey = 'HKCU:\Software\Scintilla\Capabilities'
if ($PSCmdlet.ShouldProcess($capabilitiesKey, 'Register default-app capabilities')) {
    Set-RegValue $capabilitiesKey 'ApplicationName' $appName
    Set-RegValue $capabilitiesKey 'ApplicationDescription' 'Plain-text Windows Notepad replacement'
    foreach ($ext in $supportedExtensions) {
        Set-RegValue ($capabilitiesKey + '\FileAssociations') $ext $progId
    }
}

$registeredKey = 'HKCU:\Software\RegisteredApplications'
if ($PSCmdlet.ShouldProcess($registeredKey, "Register '$appName' capabilities")) {
    Set-RegValue $registeredKey $appName 'Software\Scintilla\Capabilities'
}

$appPathKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\scintilla-notepad.exe'
if ($PSCmdlet.ShouldProcess($appPathKey, 'Register App Paths entry')) {
    Set-RegValue $appPathKey '' $destExe
    Set-RegValue $appPathKey 'Path' $installDir
}

# --- Settings -> Apps entry -----------------------------------------------
# It needs an uninstaller: the setup program is one under this name.
$setupExe = Join-Path $repoRoot 'target\release\scintilla-setup.exe'
$uninstallExe = Join-Path $installDir 'uninstall.exe'
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Scintilla'
if (-not (Test-Path -LiteralPath $setupExe -PathType Leaf)) {
    Write-Host 'No setup program built; not listing Scintilla under Installed apps.' -ForegroundColor Yellow
    Write-Host 'Run with -Build to include it.' -ForegroundColor Yellow
}
elseif ($PSCmdlet.ShouldProcess($uninstallKey, 'Register uninstaller')) {
    Copy-Item -LiteralPath $setupExe -Destination $uninstallExe -Force
    $uninstallCommand = '"' + $uninstallExe + '" --uninstall'
    Set-RegValue $uninstallKey 'DisplayName' $appName
    Set-RegValue $uninstallKey 'DisplayVersion' (Get-Item -LiteralPath $sourceExe).VersionInfo.ProductVersion
    Set-RegValue $uninstallKey 'Publisher' 'Vanta621'
    Set-RegValue $uninstallKey 'DisplayIcon' ($destExe + ',0')
    Set-RegValue $uninstallKey 'InstallLocation' $installDir
    Set-RegValue $uninstallKey 'UninstallString' $uninstallCommand
    Set-RegValue $uninstallKey 'QuietUninstallString' ($uninstallCommand + ' /S')
    $sizeKib = [int][math]::Ceiling(((Get-Item -LiteralPath $destExe).Length + (Get-Item -LiteralPath $uninstallExe).Length) / 1KB)
    foreach ($entry in @{ EstimatedSize = $sizeKib; NoModify = 1; NoRepair = 1 }.GetEnumerator()) {
        New-ItemProperty -Path $uninstallKey -Name $entry.Key -Value $entry.Value -PropertyType DWord -Force | Out-Null
    }
}

# --- Start Menu shortcut --------------------------------------------------
if ($PSCmdlet.ShouldProcess($shortcutPath, 'Create Start Menu shortcut')) {
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($shortcutPath)
    $shortcut.TargetPath = $destExe
    $shortcut.WorkingDirectory = $installDir
    $shortcut.IconLocation = $destExe + ',0'
    $shortcut.Description = 'Scintilla - plain-text notepad'
    $shortcut.Save()
}

# --- Tell Explorer to refresh Open with / Default apps --------------------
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
Write-Host 'Installed. Choose Scintilla in Settings -> Apps -> Default apps -> Scintilla'
Write-Host '(or right-click a file -> Open with -> Always).'
