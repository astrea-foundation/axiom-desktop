param(
    [Parameter(Mandatory)][ValidateSet('Check','Stop','Upgrade','Shortcut','AxiomShortcut','AstreaShortcut','AstreaAIShortcut')][string]$Action,
    [Parameter(Mandatory)][string]$Root,
    [string]$Payload,
    [string]$Inventory,
    [string]$InventorySHA256,
    [string]$Link
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
# Exit 10 is a positive match. A PowerShell startup error must never grant ownership.
$rootPath = [IO.Path]::GetFullPath($Root)
$legacy = [IO.Path]::Combine($rootPath, 'Axiom.exe')
$desktop = [IO.Path]::Combine($rootPath, 'Astrea.exe')
if ($Action -eq 'Upgrade') {
    # Replace only files supplied by the new installer. Save overwritten
    # files on their own volume until every copy has succeeded.
    $source = [IO.Path]::GetFullPath($Payload)
    # Read once so we parse exactly the bytes pinned by the installer.
    $bytes = [IO.File]::ReadAllBytes($Inventory)
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $digest = [BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-', '') }
    finally { $sha.Dispose() }
    if ($digest -ne $InventorySHA256) { throw 'Invalid Windows payload inventory' }
    $manifest = [Text.Encoding]::UTF8.GetString($bytes) | ConvertFrom-Json
    $brand = $manifest.brand
    if ($brand -notin 'Axiom','Astrea') { throw 'Invalid Desktop product' }
    $expected = @{}
    foreach ($file in $manifest.files) {
        $expected.Add($file.name, $file)
    }
    function Get-Sha256Hex([string]$path) {
        $sha = [Security.Cryptography.SHA256]::Create()
        $stream = [IO.File]::OpenRead($path)
        try { [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') }
        finally {
            $stream.Dispose()
            $sha.Dispose()
        }
    }
    function Assert-PayloadFile([string]$path, $file) {
        $item = Get-Item -LiteralPath $path -Force
        if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            $item.Length -ne $file.bytes -or
            (Get-Sha256Hex $path) -ne $file.sha256) {
            throw "Windows payload mismatch for $path"
        }
    }
    function Test-PayloadDirectory([string]$directory, [string]$prefix) {
        foreach ($entry in Get-ChildItem -LiteralPath $directory -Force) {
            if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Unexpected link in payload' }
            $name = $prefix + $entry.Name
            if ($entry.PSIsContainer) {
                Test-PayloadDirectory $entry.FullName "$name/"
            } else {
                if (-not $expected.ContainsKey($name)) { throw "Unexpected payload file $name" }
                Assert-PayloadFile $entry.FullName $expected[$name]
                $expected.Remove($name)
            }
        }
    }
    Test-PayloadDirectory $source ''
    if ($expected.Count) { throw "Missing payload files $($expected.Keys -join ', ')" }
    $undo = [Collections.Stack]::new()
    $suffix = '.previous-' + [guid]::NewGuid().ToString('N')
    function Save-ProgramFile([string]$path) {
        $saved = $null
        if (Test-Path -LiteralPath $path) {
            $item = Get-Item -LiteralPath $path -Force
            if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "Invalid file $path" }
            $saved = $path + $suffix
            [IO.File]::Move($path, $saved)
        }
        $undo.Push(@{Path=$path; Saved=$saved})
    }
    function Ensure-Directory([string]$path) {
        $directory = [IO.Directory]::CreateDirectory($path)
        if ($directory.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Invalid directory $path" }
    }
    try {
        Ensure-Directory $rootPath
        foreach ($file in $manifest.files) {
            $parent = $rootPath
            $parts = $file.name.Split('/')
            for ($i = 0; $i -lt $parts.Length - 1; $i++) {
                $parent = Join-Path $parent $parts[$i]
                Ensure-Directory $parent
            }
            $target = Join-Path $parent $parts[-1]
            Save-ProgramFile $target
            [IO.File]::Copy((Join-Path $source $file.name), $target)
            Assert-PayloadFile $target $file
        }
        if ($brand -eq 'Astrea') {
            Save-ProgramFile $legacy
            Save-ProgramFile (Join-Path $rootPath 'resources/bin/axiomcli.exe')
            Save-ProgramFile (Join-Path $rootPath 'Uninstall Axiom.exe')
            # Through 0.2.2 these were on PATH, where PowerShell chooses them first and
            # Windows' default execution policy then blocks them.
            foreach ($name in 'astreaai','astrea','axiomcli') {
                Save-ProgramFile (Join-Path $rootPath "resources/launchers/$name.ps1")
            }
        }
    } catch {
        $failure = $_
        foreach ($entry in $undo) {
            try {
                [IO.File]::Delete($entry.Path)
                if ($entry.Saved) { [IO.File]::Move($entry.Saved, $entry.Path) }
            } catch { Write-Warning "Recovery required for $($entry.Saved)" }
        }
        throw $failure
    }
    foreach ($entry in $undo) {
        if ($entry.Saved) { Remove-Item -LiteralPath $entry.Saved -Force -ErrorAction Continue }
    }
    # The launcher that started a terminal update is still running, so Windows keeps
    # its old file. Clear the ones that earlier upgrades had to leave.
    foreach ($folder in 'bin','launchers') {
        Get-ChildItem -LiteralPath (Join-Path $rootPath "resources/$folder") -File -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '\.previous-[0-9a-f]{32}$' } |
            Remove-Item -Force -ErrorAction SilentlyContinue
    }
    exit 0
}

if ($Action -like '*Shortcut') {
    if (-not (Test-Path -LiteralPath $Link -PathType Leaf)) { exit 0 }
    $file = Get-Item -LiteralPath $Link -Force
    if ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) { exit 0 }
    # WScript.Shell can return an empty target when the .lnk path contains
    # characters outside the system code page. Read the existing link through
    # Windows Shell and verify the parsed item before trusting its target.
    $folder = (New-Object -ComObject Shell.Application).Namespace($file.DirectoryName)
    if ($null -eq $folder) { exit 0 }
    $item = $folder.ParseName($file.Name)
    if ($null -eq $item -or -not $item.IsLink -or
        -not [string]::Equals($item.Path, $file.FullName, [StringComparison]::OrdinalIgnoreCase)) { exit 0 }
    $shortcut = $item.GetLink
    if ($Action -eq 'AstreaShortcut' -or $Action -eq 'AstreaAIShortcut') {
        if ([string]::Equals($shortcut.Path, $desktop, [StringComparison]::OrdinalIgnoreCase)) { exit 10 }
        exit 0
    }
    if ([string]::Equals($shortcut.Path, $legacy, [StringComparison]::OrdinalIgnoreCase)) { exit 10 }
    exit 0
}

function Get-DesktopProcesses {
    foreach ($process in Get-Process -Name 'Axiom','Astrea' -ErrorAction SilentlyContinue) {
        $image = $process.Path
        if ([string]::Equals($image, $legacy, [StringComparison]::OrdinalIgnoreCase) -or
            [string]::Equals($image, $desktop, [StringComparison]::OrdinalIgnoreCase)) {
            $process
        }
    }
}

$running = @(Get-DesktopProcesses)
if ($running.Count -eq 0) { exit 0 }
if ($Action -eq 'Check') { exit 10 }
foreach ($process in $running) {
    if (-not $process.HasExited) { $null = $process.CloseMainWindow() }
}
foreach ($process in $running) {
    if (-not $process.WaitForExit(5000)) {
        $process.Kill()
        if (-not $process.WaitForExit(5000)) { throw 'Desktop did not exit' }
    }
}
if (@(Get-DesktopProcesses).Count) { throw 'Desktop is still running' }
exit 0
