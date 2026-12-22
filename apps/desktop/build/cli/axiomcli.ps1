$ErrorActionPreference = 'Stop'
# Windows PowerShell 5's native invocation loses embedded quotes. Pass the
# Windows argv encoding directly, preserving empty arguments and backslashes.
function Invoke-AxiomNative([string]$File, [string[]]$Values) {
    $quoted = foreach ($value in $Values) {
        $escaped = [regex]::Replace($value, '(\\*)"', '$1$1\"')
        $escaped = [regex]::Replace($escaped, '(\\+)$', '$1$1')
        '"' + $escaped + '"'
    }
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $File
    $start.Arguments = $quoted -join ' '
    $start.UseShellExecute = $false
    $start.WorkingDirectory = (Get-Location).Path
    $child = [Diagnostics.Process]::Start($start)
    try { $child.WaitForExit(); return $child.ExitCode } finally { $child.Dispose() }
}
function Resolve-AxiomCliBinary([string]$LaunchersDir) {
    foreach ($name in @('astrea.exe', 'axiomcli.exe')) {
        $candidate = [IO.Path]::GetFullPath((Join-Path $LaunchersDir ("../bin/" + $name)))
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return $candidate
        }
    }
    return [IO.Path]::GetFullPath((Join-Path $LaunchersDir '../bin/axiomcli.exe'))
}
# Check the prepared update before anything is replaced. .NET reads both files as
# UTF-8 and joins the path: Windows PowerShell 5 assumes the legacy code page for
# files without a byte order mark, and its path provider rejects some path forms.
function Read-AxiomUpdate([string]$Handoff) {
    $utf8 = [Text.UTF8Encoding]::new($false, $true)
    $jobPath = [IO.File]::ReadAllText($Handoff, $utf8).Trim()
    $job = [IO.File]::ReadAllText($jobPath, $utf8) | ConvertFrom-Json
    $helper = [IO.Path]::Combine([IO.Path]::GetDirectoryName($jobPath), 'update-helper.exe')
    if (-not [IO.File]::Exists($helper)) { throw 'The update helper is missing.' }
    if (-not $job.restart.cwd) { throw 'The update does not name the folder to reopen.' }
    $restart = @('tui', '--cwd', [string]$job.restart.cwd)
    if ($job.restart.resume) { $restart += @('--resume', [string]$job.restart.resume) }
    return @{ Job = $jobPath; Helper = $helper; Restart = $restart }
}
$arguments = @($args)
$directory = Join-Path ([IO.Path]::GetTempPath()) ('axiom-console-' + [Guid]::NewGuid().ToString('N'))
[IO.Directory]::CreateDirectory($directory) | Out-Null
$oldHandoff = $env:AXIOM_UPDATE_HANDOFF
$env:AXIOM_UPDATE_HANDOFF = Join-Path $directory 'handoff'
try {
    while ($true) {
        $runtime = Resolve-AxiomCliBinary $PSScriptRoot
        $result = Invoke-AxiomNative $runtime $arguments
        if ($result -ne 85) { exit $result }
        try {
            $update = Read-AxiomUpdate $env:AXIOM_UPDATE_HANDOFF
        } catch {
            # The installer has not started, so the version that just closed still
            # works. Reopen it unless this was a plain update command.
            [Console]::Error.WriteLine('AstreaAI could not start the update. Nothing was changed. ' + $_.Exception.Message)
            if ($arguments -contains 'update') { exit 1 }
            [void](Read-Host 'Press Enter to reopen the installed version')
            continue
        } finally {
            Remove-Item -LiteralPath $env:AXIOM_UPDATE_HANDOFF -ErrorAction SilentlyContinue
        }
        # No shell evaluation: the native installer revalidates the job and its
        # signed manifest. The launcher keeps this console alive during replacement.
        $result = Invoke-AxiomNative $update.Helper @('update','--apply-job',$update.Job)
        if ($result -ne 0) { exit $result }
        $arguments = $update.Restart
    }
} finally {
    $env:AXIOM_UPDATE_HANDOFF = $oldHandoff
    Remove-Item -LiteralPath $directory -Recurse -Force -ErrorAction SilentlyContinue
}
