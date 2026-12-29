<#
.SYNOPSIS
    Build target\dist\scintilla-setup.exe, the one-click per-user installer.

.DESCRIPTION
    Builds the application and the setup program in release mode, then has
    the setup program append the application to a copy of itself. No other
    installer toolchain is needed.

.EXAMPLE
    .\scripts\build-setup.ps1
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$release = Join-Path $repoRoot 'target\release'
$output = Join-Path $repoRoot 'target\dist\scintilla-setup.exe'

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

# A GUI-subsystem program: PowerShell only waits for it through Start-Process.
$packArguments = @(
    '--pack'
    '"' + (Join-Path $release 'scintilla-notepad.exe') + '"'
    '"' + $output + '"'
)
$pack = Start-Process -FilePath (Join-Path $release 'scintilla-setup.exe') `
    -ArgumentList $packArguments -Wait -PassThru -NoNewWindow
if ($pack.ExitCode -ne 0) {
    throw "Packing the installer failed (exit $($pack.ExitCode))."
}
Write-Host "Built $output"
