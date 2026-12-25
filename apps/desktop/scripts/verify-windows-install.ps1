param(
    [Parameter(Mandatory)][string] $Installers,
    [Parameter(Mandatory)][string] $Version,
    [Parameter(Mandatory)][ValidateSet('x64','arm64')][string] $Arch,
    [string] $HistoricalInstaller,
    [switch] $AllUsers,
    [string] $Publisher
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -eq 'true' -and -not $Publisher) { throw 'Production installation verification requires the expected publisher' }
$Installers = (Resolve-Path $Installers).Path
# Keep this short. An upgrade adds 42 characters to each file name while it replaces
# the file, and Windows allows 259 in a path unless long paths are turned on.
$temporary = Join-Path ([IO.Path]::GetTempPath()) ('axiom-check-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $temporary | Out-Null
. "$PSScriptRoot/windows-signature.ps1"

# Use disposable Windows processes with the real conflicting executable names.
$ownership = Join-Path $PSScriptRoot '../build/windows-desktop-ownership.ps1'
foreach ($brand in @('Axiom','Astrea')) {
    $root = Join-Path $temporary $brand
    $bin = Join-Path $temporary ($brand + 'CLI\bin')
    New-Item -ItemType Directory -Path $root,$bin -Force | Out-Null
    $exe = Join-Path $root "$brand.exe"
    $cli = Join-Path $bin "$brand.exe"
    Copy-Item "$env:SystemRoot\System32\ping.exe" $exe
    Copy-Item $exe $cli
    $owned = Start-Process $exe -ArgumentList '-t 127.0.0.1' -WindowStyle Hidden -PassThru
    $sibling = Start-Process $cli -ArgumentList '-t 127.0.0.1' -WindowStyle Hidden -PassThru
    try {
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $ownership -Action Check -Root $root
        if ($LASTEXITCODE -ne 10) { throw 'Desktop was not detected' }
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $ownership -Action Stop -Root $root
        if ($LASTEXITCODE -ne 0 -or -not $owned.HasExited -or $sibling.HasExited) { throw 'Desktop process ownership mismatch' }
        if ($brand -eq 'Axiom') {
            $link = Join-Path $root 'Axiom.lnk'
            $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
            foreach ($target in @($cli, (Join-Path $root 'Axiom.exe'))) {
                $shortcut.TargetPath = $target
                $shortcut.Save()
                & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $ownership -Action Shortcut -Root $root -Link $link
                if ($LASTEXITCODE -ne $(if ($target -eq $cli) { 0 } else { 10 })) { throw 'Legacy shortcut ownership mismatch' }
            }
        } else {
            $astreaLink = Join-Path $root 'AstreaAI.lnk'
            $astreaShortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($astreaLink)
            foreach ($target in @($cli, (Join-Path $root 'Astrea.exe'))) {
                $astreaShortcut.TargetPath = $target
                $astreaShortcut.Save()
                foreach ($action in @('AstreaShortcut', 'AstreaAIShortcut')) {
                    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $ownership -Action $action -Root $root -Link $astreaLink
                    if ($LASTEXITCODE -ne $(if ($target -eq $cli) { 0 } else { 10 })) { throw "$action ownership mismatch" }
                }
            }
        }
    } finally {
        foreach ($item in @($owned,$sibling)) { if (-not $item.HasExited) { $item.Kill() } }
    }
}

function Invoke-Installer([string] $file, [string[]] $arguments) {
    $process = Start-Process -FilePath $file -ArgumentList $arguments -PassThru
    $null = $process.Handle
    if (-not $process.WaitForExit(180000)) { throw "Installer timed out: $file" }
    $process.Refresh()
    if ($process.ExitCode -ne 0) { throw "Installer failed ($($process.ExitCode)): $file" }
}
function Assert-Cli([string] $file) {
    $reported = & $file --version
    if ($LASTEXITCODE -ne 0 -or $reported -cne "astrea $Version") { throw 'Installed CLI version mismatch' }
    $keys = & $file update --trust-keys
    if ($LASTEXITCODE -ne 0 -or -not $env:AXIOM_UPDATE_PUBLIC_KEYS -or $keys -cne $env:AXIOM_UPDATE_PUBLIC_KEYS) { throw 'Installed update trust mismatch' }
}
function Assert-CliLauncher([string] $launchersDir, [string] $name) {
    # Type the bare command as a customer does, from PATH and under the execution
    # policy of a new Windows installation. Running a launcher file directly with
    # Bypass passed while the installed commands failed in PowerShell.
    if (@(Get-ChildItem -LiteralPath $launchersDir -Filter '*.ps1').Count) { throw "PowerShell scripts on PATH hide the CLI commands: $launchersDir" }
    $launcher = Join-Path $launchersDir "$name.exe"
    & node -e "require(process.argv[1])(process.argv[2], 'win', process.argv[3])" "$PSScriptRoot/../../../scripts/native-binary.cjs" $launcher $Arch
    if ($LASTEXITCODE -ne 0) { throw 'Installer selected the wrong launcher' }
    if ($Publisher) { Assert-AxiomSignature -FilePath $launcher -Publisher $Publisher }
    $savedPath = $env:PATH
    $env:PATH = "$launchersDir;$savedPath"
    try {
        $reported = @{
            PowerShell = & powershell.exe -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Restricted -Command "$name --version; exit `$LASTEXITCODE"
            'Command Prompt' = & cmd.exe /d /c "$name --version"
            'Command Prompt, by its old file name' = & cmd.exe /d /c "$name.cmd --version"
        }
    } finally { $env:PATH = $savedPath }
    foreach ($shell in $reported.Keys) {
        if ($reported[$shell] -cne "astrea $Version") { throw "The $name command failed in ${shell}: $($reported[$shell])" }
    }
}

# Update from an open launcher, as /update does. A stand-in for the CLI hands over the
# update and exits, and a second copy, as the update helper, runs the real installer
# while the launcher that it has to replace is still open.
function Assert-TerminalUpdate([string] $programs, [string] $installer, [string] $arguments) {
    $launchers = Join-Path $programs 'launchers'
    $pending = Join-Path $temporary ('pending-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $pending | Out-Null
    $source = Join-Path $pending 'stand-in.cs'
    $helper = Join-Path $pending 'update-helper.exe'
    $job = Join-Path $pending 'job.json'
    Set-Content -LiteralPath $source @'
using System;
using System.Diagnostics;
using System.IO;
static class StandIn {
    static string Setting(string name) { return Environment.GetEnvironmentVariable("AXIOM_TEST_" + name); }
    static int Main(string[] arguments) {
        if (arguments.Length == 0) {
            File.WriteAllText(Environment.GetEnvironmentVariable("AXIOM_UPDATE_HANDOFF"), Setting("JOB"));
            return 85;
        }
        var installer = Process.Start(new ProcessStartInfo(Setting("INSTALLER"), Setting("ARGUMENTS")) { UseShellExecute = false });
        installer.WaitForExit();
        return installer.ExitCode;
    }
}
'@
    & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "`$ErrorActionPreference='Stop'; Add-Type -TypeDefinition ([IO.File]::ReadAllText('$source')) -OutputAssembly '$helper' -OutputType ConsoleApplication"
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the update stand-in' }
    # The updated CLI reports that this folder is missing instead of opening its interface.
    $missing = Join-Path $pending 'missing folder'
    Set-Content -LiteralPath $job (@{restart=@{frontend='tui';cwd=$missing}} | ConvertTo-Json -Compress)
    Copy-Item -LiteralPath $helper (Join-Path $programs 'bin/astrea.exe') -Force
    # Installations through 0.2.2 left these where PowerShell finds them first.
    foreach ($name in 'astreaai','astrea','axiomcli') { Set-Content -LiteralPath (Join-Path $launchers "$name.ps1") 'throw' }
    $settings = @{AXIOM_TEST_JOB=$job; AXIOM_TEST_INSTALLER=$installer; AXIOM_TEST_ARGUMENTS=$arguments}
    foreach ($name in $settings.Keys) { Set-Item "env:$name" $settings[$name] }
    try {
        $output = & cmd.exe /d /c "`"$(Join-Path $launchers 'astrea.exe')`" 2>&1" | Out-String
        $code = $LASTEXITCODE
    } finally { foreach ($name in $settings.Keys) { Remove-Item "env:$name" } }
    if ($output -notmatch 'working directory is unavailable') { throw "The launcher did not reopen the updated CLI ($code): $output" }
    $left = @(Get-ChildItem -LiteralPath $launchers -File | Where-Object { $_.Extension -notin '.exe','.cmd' })
    if ($left.Count -ne 1) { throw "Expected only the open launcher's old file: $($left.Name -join ', ')" }
}
function Assert-NoOldLauncher([string] $launchers) {
    $left = @(Get-ChildItem -LiteralPath $launchers -File | Where-Object { $_.Extension -notin '.exe','.cmd' })
    if ($left.Count) { throw "An upgrade left old launchers behind: $($left.Name -join ', ')" }
}

# Run on a disposable VM, once per scope. Use the actual 0.1.38 installer,
# whose old uninstaller kills sibling CLI processes by path prefix.
if ($HistoricalInstaller) {
    if ($Publisher) { Assert-AxiomSignature -FilePath $HistoricalInstaller -Publisher $Publisher }
    $scope = if ($AllUsers) { '/allusers' } else { '/currentuser' }
    $hive = if ($AllUsers) { 'HKLM:' } else { 'HKCU:' }
    $programs = if ($AllUsers) { 'CommonPrograms' } else { 'Programs' }
    $menu = [Environment]::GetFolderPath($programs)
    $key = "$hive\Software\2fdd6a83-7dae-5442-aa32-e7c956c0a096"
    $root = Join-Path $temporary 'Programs\Axiom'
    $legacyLink = Join-Path $menu 'Axiom.lnk'
    if ((Test-Path $key) -or (Test-Path $legacyLink)) { throw 'Historical upgrade requires a clean VM' }
    Invoke-Installer $HistoricalInstaller @('/S',$scope,"/D=$root")
    if ((Get-ItemProperty $key).InstallLocation -ine $root) { throw 'Wrong historical install scope' }
    $product = 'Astrea'
    $shortcutName = 'AstreaAI'
    $next = Join-Path $Installers "$product-$Version-win-universal.exe"
    if ($Publisher) { Assert-AxiomSignature -FilePath $next -Publisher $Publisher }
    $cli = Join-Path $temporary 'Programs\AxiomCLI\bin\axiomcli.exe'
    New-Item -ItemType Directory -Path (Split-Path $cli) -Force | Out-Null
    Copy-Item "$env:SystemRoot\System32\ping.exe" $cli
    $sibling = Start-Process $cli -ArgumentList '-t 127.0.0.1' -WindowStyle Hidden -PassThru
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($legacyLink)
    $shortcut.TargetPath = $cli
    $shortcut.Save()
    $legacyAstreaLink = Join-Path $menu 'Astrea.lnk'
    $astreaShortcut = $shell.CreateShortcut($legacyAstreaLink)
    $astreaShortcut.TargetPath = $cli
    $astreaShortcut.Save()
    try {
        if ($product -eq 'Axiom') {
            $attempt = Start-Process $next -ArgumentList @('/S',$scope) -PassThru -Wait
            if ($attempt.ExitCode -eq 0 -or $shell.CreateShortcut($legacyLink).TargetPath -ine $cli) { throw 'Foreign link was overwritten' }
            if (-not (Test-Path "$root\Uninstall Axiom.exe")) { throw 'Abort damaged old install' }
            $shortcut.TargetPath = Join-Path $root 'Axiom.exe'
            $shortcut.Save()
        }
        Invoke-Installer $next @('/S',$scope)
        foreach ($file in @("$product.exe", 'resources/bin/vcruntime140.dll', 'resources/app.asar', 'icudtl.dat', 'resources.pak')) {
            if ((Get-Item -LiteralPath (Join-Path $root $file)).Length -eq 0) { throw "Empty runtime file $file" }
        }
        if ($sibling.HasExited) { throw 'Upgrade killed the sibling CLI' }
        if ($product -eq 'Astrea' -and $shell.CreateShortcut($legacyLink).TargetPath -ine $cli) { throw 'Lost foreign link' }
        if ($shell.CreateShortcut($legacyAstreaLink).TargetPath -ine $cli) { throw 'Lost foreign Astrea link' }
        if ($shell.CreateShortcut((Join-Path $menu "$shortcutName.lnk")).TargetPath -ine "$root\$product.exe") { throw 'Wrong shortcut scope' }
        $uninstaller = "$root\Uninstall $product.exe"
        if ((Get-ItemProperty $key).OwnershipUninstallerSHA256 -ine (Get-FileHash $uninstaller).Hash) { throw 'Upgrade did not record the patched uninstaller' }
        # A second upgrade uses the hash-matched branch. Hold the live
        # uninstaller open so replacement fails after staging.
        $before = (Get-FileHash $uninstaller).Hash
        $busy = [IO.File]::Open($uninstaller,'Open','Read','Read')
        try {
            $failed = Start-Process $next -ArgumentList @('/S',$scope,"/D=$root") -PassThru -Wait
            if ($failed.ExitCode -eq 0) { throw 'Busy upgrade reported success' }
        } finally { $busy.Dispose() }
        if ((Get-FileHash $uninstaller).Hash -ine $before -or
            (Get-ItemProperty $key).InstallLocation -ine $root -or
            (Get-ItemProperty $key).OwnershipUninstallerSHA256 -ine $before -or
            -not (Test-Path "$root\$product.exe") -or
            $shell.CreateShortcut((Join-Path $menu "$shortcutName.lnk")).TargetPath -ine "$root\$product.exe") {
            throw 'Busy upgrade damaged the installed copy'
        }
        Invoke-Installer $next @('/S',$scope,"/D=$root")
        if ($AllUsers) {
            # Reproduce an in-app /S /D update from each of two live scopes.
            $userRoot = Join-Path $temporary 'Current User\Axiom'
            $userKey = 'HKCU:\Software\2fdd6a83-7dae-5442-aa32-e7c956c0a096'
            if (Test-Path $userKey) { throw 'Expected a clean current-user scope' }
            Invoke-Installer $next @('/S','/currentuser',"/D=$userRoot")
            $userLink = Join-Path ([Environment]::GetFolderPath('Programs')) "$shortcutName.lnk"
            foreach ($destination in @($userRoot,$root)) {
                Invoke-Installer $next @('/S',"/D=$destination")
                if ((Get-ItemProperty $userKey).InstallLocation -ine $userRoot -or
                    (Get-ItemProperty $key).InstallLocation -ine $root -or
                    $shell.CreateShortcut($userLink).TargetPath -ine "$userRoot\$product.exe" -or
                    $shell.CreateShortcut((Join-Path $menu "$shortcutName.lnk")).TargetPath -ine "$root\$product.exe") {
                    throw 'In-app update crossed installation scopes'
                }
            }
            Invoke-Installer "$userRoot\Uninstall $product.exe" @('/S','/currentuser',"_?=$userRoot")
            if (-not (Test-Path $uninstaller)) { throw 'User uninstall damaged machine scope' }
        }
        Invoke-Installer $uninstaller @('/S',$scope,"_?=$root")
        if ($sibling.HasExited) { throw 'Uninstall killed the sibling CLI' }
    } finally {
        if (-not $sibling.HasExited) { $sibling.Kill() }
        if ((Test-Path -LiteralPath $legacyLink) -and $shell.CreateShortcut($legacyLink).TargetPath -ieq $cli) { Remove-Item -LiteralPath $legacyLink }
        if ((Test-Path -LiteralPath $legacyAstreaLink) -and $shell.CreateShortcut($legacyAstreaLink).TargetPath -ieq $cli) { Remove-Item -LiteralPath $legacyAstreaLink }
    }
}

foreach ($product in @('Astrea','AstreaCLI')) {
    $destination = Join-Path $temporary "$product espace-é"
    $installer = Join-Path $Installers "$product-$Version-win-universal.exe"
    if ($Publisher) { Assert-AxiomSignature -FilePath $installer -Publisher $Publisher }
    # NSIS requires /D last and unquoted, even when the destination has spaces.
    Invoke-Installer $installer @('/S',"/D=$destination")
    if ($product -eq 'Astrea') {
        & "$PSScriptRoot/verify-windows-package.ps1" -Unpacked $destination -Arch $Arch -Version $Version -Publisher $Publisher
        Assert-Cli (Join-Path $destination 'resources/bin/astrea.exe')
        Assert-CliLauncher (Join-Path $destination 'resources/launchers') 'astreaai'
        Assert-CliLauncher (Join-Path $destination 'resources/launchers') 'astrea'
        $marker = Join-Path $destination 'resources/axiom-first-launch.json'
        if ((Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json).schemaVersion -ne 1) { throw 'Fresh install did not mark the first launch' }
        if (@(Get-Process -Name Astrea -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path -ieq (Join-Path $destination 'Astrea.exe') }).Count -ne 0) { throw 'Silent installation launched AstreaAI' }
        Assert-TerminalUpdate (Join-Path $destination 'resources') $installer "/S /D=$destination"
        # Upgrading an existing install must not opt an existing user into startup installation.
        Remove-Item -LiteralPath $marker
        # Verify an owned 0.2.0 Astrea.lnk Start menu shortcut is retired on upgrade to AstreaAI.lnk.
        $legacyStartShortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Astrea.lnk'
        $legacyLinkObj = (New-Object -ComObject WScript.Shell).CreateShortcut($legacyStartShortcut)
        $legacyLinkObj.TargetPath = Join-Path $destination 'Astrea.exe'
        $legacyLinkObj.Save()
        # Reproduce older clients' canonical path and automatic argument quotes.
        Invoke-Installer $installer @('/S',"`"/D=\\?\$destination`"")
        if (Test-Path -LiteralPath $marker) { throw 'Upgrade incorrectly marked an existing installation as fresh' }
        if (Test-Path -LiteralPath $legacyStartShortcut) { throw 'Upgrade left owned Astrea.lnk behind' }
        Assert-Cli (Join-Path $destination 'resources/bin/astrea.exe')
        Assert-CliLauncher (Join-Path $destination 'resources/launchers') 'astreaai'
        Assert-CliLauncher (Join-Path $destination 'resources/launchers') 'astrea'
        Assert-NoOldLauncher (Join-Path $destination 'resources/launchers')
        $shortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\AstreaAI.lnk'
        if (-not (Test-Path -LiteralPath $shortcut)) { throw 'Upgrade removed the Start menu shortcut' }
        $link = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut)
        if ($link.TargetPath -ine (Join-Path $destination 'Astrea.exe')) { throw 'Upgrade created a broken Start menu target' }
        $uninstaller = Join-Path $destination 'Uninstall Astrea.exe'
        # Earlier clients persisted canonical paths too. A default-path upgrade
        # must replace the registration only after the payload is installed.
        $installKey = 'HKCU:\Software\2fdd6a83-7dae-5442-aa32-e7c956c0a096'
        $uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\2fdd6a83-7dae-5442-aa32-e7c956c0a096'
        if ((Get-ItemProperty $installKey).InstallLocation -ine $destination) { throw 'Installation registration mismatch before regression check' }
        $legacyUninstaller = Join-Path $destination 'Uninstall Axiom.exe'
        Move-Item -LiteralPath $uninstaller -Destination $legacyUninstaller
        Set-ItemProperty $installKey InstallLocation "\\?\$destination"
        Set-ItemProperty $uninstallKey UninstallString "`"\\?\$legacyUninstaller`" /currentuser"
        $registered = & "$PSScriptRoot/../../axiom-setup/src/windows.ps1" -Action Inspect | ConvertFrom-Json
        if ($registered.root -ine $destination -or $registered.machine) { throw 'Setup could not inspect the legacy registered path' }
        Invoke-Installer $installer @('/S')
        if ((Test-Path -LiteralPath $legacyUninstaller) -or -not (Test-Path -LiteralPath $uninstaller)) { throw 'Cross-brand uninstaller replacement failed' }
        if ((Get-ItemProperty $uninstallKey).UninstallString -notlike "*$uninstaller*") { throw 'Replacement uninstaller registration mismatch' }
        if ((Get-ItemProperty $installKey).InstallLocation -ine $destination) { throw 'Upgrade retained the legacy registered path' }
        if ((New-Object -ComObject WScript.Shell).CreateShortcut($shortcut).TargetPath -ine (Join-Path $destination 'Astrea.exe')) { throw 'Registered-path upgrade broke the Start menu target' }
        Assert-Cli (Join-Path $destination 'resources/bin/astrea.exe')
    } else {
        foreach ($name in @('astrea.exe','astrea-proxy.exe')) {
            $binary = Join-Path $destination "bin/$name"
            & node -e "require(process.argv[1])(process.argv[2], 'win', process.argv[3])" "$PSScriptRoot/../../../scripts/native-binary.cjs" $binary $Arch
            if ($LASTEXITCODE -ne 0) { throw 'Installer selected the wrong native payload' }
            if ($Publisher) { Assert-AxiomSignature -FilePath $binary -Publisher $Publisher }
            $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($binary)
            if ($info.CompanyName -cne 'Astrea Labs, Inc.' -or $info.ProductName -cne 'AstreaAI') { throw "Missing publisher information: $binary" }
        }
        Assert-Cli (Join-Path $destination 'bin/astrea.exe')
        Assert-CliLauncher (Join-Path $destination 'launchers') 'astreaai'
        Assert-CliLauncher (Join-Path $destination 'launchers') 'astrea'
        Copy-Item (Join-Path $destination 'bin/astrea.exe') (Join-Path $destination 'bin/axiomcli.exe')
        Copy-Item (Join-Path $destination 'bin/astrea-proxy.exe') (Join-Path $destination 'bin/axiom-proxy.exe')
        Assert-TerminalUpdate $destination $installer "/S /D=$destination"
        Invoke-Installer $installer @('/S',"/D=$destination")
        Assert-Cli (Join-Path $destination 'bin/astrea.exe')
        Assert-CliLauncher (Join-Path $destination 'launchers') 'astreaai'
        Assert-CliLauncher (Join-Path $destination 'launchers') 'astrea'
        Assert-NoOldLauncher (Join-Path $destination 'launchers')
        foreach ($old in @('axiomcli.exe','axiom-proxy.exe')) {
            if (Test-Path (Join-Path $destination "bin/$old")) { throw "Stale executable left behind: $old" }
        }
        $uninstaller = Join-Path $destination 'Uninstall.exe'
        $registered = (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\AxiomCLI').UninstallString
        if ($registered -cne "`"$uninstaller`"") { throw 'Registered CLI uninstall command is not correctly quoted' }
    }
    # _?= runs the uninstaller in place so completion is observable by this process.
    Invoke-Installer $uninstaller @('/S',"_?=$destination")
    if (Test-Path (Join-Path $destination 'bin/astrea.exe')) { throw 'CLI uninstall left its executable behind' }
    if (Test-Path (Join-Path $destination 'Astrea.exe')) { throw 'Desktop uninstall left its executable behind' }
    if (Test-Path (Join-Path $destination 'launchers')) { throw 'Uninstall left launchers behind' }
    if (Test-Path (Join-Path $destination 'direct')) { throw 'Standalone uninstall left Direct runtime behind' }
    Write-Host "PASS installed native $product $Version on $Arch and uninstalled it"
}
# The ARM64 emulation host can briefly retain the uninstaller's image mapping
# after process exit. Keep cleanup bounded without weakening installation checks.
for ($attempt = 0; $attempt -lt 40; $attempt++) {
    if (-not (Test-Path -LiteralPath $temporary)) { break }
    try {
        Remove-Item -LiteralPath $temporary -Recurse -Force
        break
    } catch {
        if ($attempt -eq 39) {
            Write-Warning "Verified installers; temporary cleanup remains locked: $($_.Exception.Message)"
            break
        }
        Start-Sleep -Milliseconds 250
    }
}
