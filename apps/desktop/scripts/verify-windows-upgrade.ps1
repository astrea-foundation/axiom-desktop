param([Parameter(Mandatory)][string] $Installer, [Parameter(Mandatory)][string] $Version)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# Only run on disposable hosted machines. The existing Desktop is left installed.
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:AXIOM_RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'Disposable runner required' }
$next = (Resolve-Path -LiteralPath $Installer).Path
$old = Join-Path $env:RUNNER_TEMP 'astrea-previous.exe'
& node "$PSScriptRoot/../../../scripts/windows-upgrade-source.mjs" $old
if ($LASTEXITCODE -ne 0) { throw 'Could not authenticate the live installer' }
if ((Get-AuthenticodeSignature $old).Status -ne 'Valid') { throw 'Invalid live Authenticode signature' }
if (Test-Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\2fdd6a83-7dae-5442-aa32-e7c956c0a096') { throw 'Expected a clean runner' }

$root = Join-Path $env:RUNNER_TEMP ('Astrea Jos' + [char]0xe9 + ' ' + [char]0x65e5 + [char]0x672c)
$marker = Join-Path $root 'resources\axiom-first-launch.json'
$link = Join-Path ([Environment]::GetFolderPath('Programs')) 'AstreaAI.lnk'
foreach ($file in @($old, $next)) {
    $process = Start-Process $file -ArgumentList @('/S','/currentuser',"/D=$root") -PassThru
    if (-not $process.WaitForExit(180000) -or $process.ExitCode -ne 0) { throw "Install failed for $file" }
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$PSScriptRoot/../build/windows-desktop-ownership.ps1" -Action AstreaAIShortcut -Root $root -Link $link
    if ($LASTEXITCODE -ne 10) { throw 'Start menu shortcut lost during upgrade' }
    if ($file -eq $old) { Remove-Item -LiteralPath $marker }
}
if (Test-Path -LiteralPath $marker) { throw 'Upgrade was misidentified as a fresh install' }
& "$PSScriptRoot/verify-windows-package.ps1" -Unpacked $root -Arch x64 -Version $Version
exit 0
