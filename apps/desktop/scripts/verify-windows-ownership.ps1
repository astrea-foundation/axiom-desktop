$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$temporary = Join-Path ([IO.Path]::GetTempPath()) ('astrea-links-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $temporary | Out-Null
try {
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
            # Create the fixture in the ordinary test directory. Copying it exercises
            # a Unicode link path independently of the fixture writer's code page.
            $name = if ($brand -eq 'Axiom') { 'Axiom.lnk' } else { 'AstreaAI.lnk' }
            $actions = if ($brand -eq 'Axiom') { 'Shortcut' } else { 'AstreaShortcut','AstreaAIShortcut' }
            $link = Join-Path $root $name
            $unicodeDirectory = Join-Path $root 'José 日本'
            New-Item -ItemType Directory -Path $unicodeDirectory | Out-Null
            $unicodeLink = Join-Path $unicodeDirectory $name
            $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
            foreach ($target in @($cli, $exe)) {
                $shortcut.TargetPath = $target
                $shortcut.Save()
                Copy-Item -LiteralPath $link -Destination $unicodeLink -Force
                foreach ($path in @($link, $unicodeLink)) {
                    foreach ($action in $actions) {
                        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $ownership -Action $action -Root $root -Link $path
                        if ($LASTEXITCODE -ne $(if ($target -eq $cli) { 0 } else { 10 })) { throw "$action ownership mismatch for $path" }
                    }
                }
            }
        } finally {
            foreach ($item in @($owned,$sibling)) { if (-not $item.HasExited) { $item.Kill(); $item.WaitForExit() } }
        }
    }
} finally {
    Remove-Item -LiteralPath $temporary -Recurse -Force
}
exit 0
