$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
foreach ($file in Get-ChildItem "$PSScriptRoot/../scripts/*windows*.ps1") {
    $tokens = $null
    $parseErrors = $null
    $null = [Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref]$tokens, [ref]$parseErrors)
    if ($parseErrors.Count) { throw ($parseErrors | Out-String) }
}
. "$PSScriptRoot/../scripts/windows-signature.ps1"
$script:signer = [pscustomobject]@{ Name = 'Astrea Labs, Inc.' }
$script:signer | Add-Member ScriptMethod GetNameInfo { param($type, $issuer) $this.Name }
$script:result = [pscustomobject]@{ Status = 'Valid'; SignerCertificate = $script:signer; TimeStamperCertificate = 'timestamp' }
function Get-AuthenticodeSignature { param($LiteralPath, $ErrorAction) return $script:result }
function Assert-Rejected {
    $rejected = $false
    try { Assert-AxiomSignature -FilePath 'fixture.exe' -Publisher 'Astrea Labs, Inc.' } catch { $rejected = $true }
    if (-not $rejected) { throw 'An invalid signature was accepted' }
}
Assert-AxiomSignature -FilePath 'fixture.exe' -Publisher 'Astrea Labs, Inc.'
foreach ($status in 'NotSigned', 'HashMismatch', 'NotTrusted', 'UnknownError') {
    $script:result.Status = $status
    Assert-Rejected
}
$script:result.Status = 'Valid'
$script:signer.Name = 'Different Publisher'
Assert-Rejected
$script:signer.Name = 'Astrea Labs, Inc.'
$script:result.TimeStamperCertificate = $null
Assert-Rejected
if ($IsWindows -and [Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture -eq 'X64') {
    $signScript = Join-Path $PSScriptRoot '../scripts/sign-windows.ps1'
    $savedEnv = @{}
    $testEnv = @{
        AXIOM_SIGNING_ENDPOINT = 'https://eus.codesigning.azure.net/'
        AXIOM_SIGNING_ACCOUNT = 'astrealabssigning'
        AXIOM_SIGNING_PROFILE = 'axiom-production'
        AXIOM_SIGNING_PUBLISHER = 'Astrea Labs, Inc.'
    }
    $tempDir = Join-Path ([IO.Path]::GetTempPath()) ("axiom-sign-check-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tempDir -Force | Out-Null
    try {
        foreach ($key in $testEnv.Keys) {
            $savedEnv[$key] = [Environment]::GetEnvironmentVariable($key)
            [Environment]::SetEnvironmentVariable($key, $testEnv[$key])
        }
        $missingFile = Join-Path $tempDir 'missing.exe'
        $singleErr = $null
        try { & $signScript -FilePath $missingFile } catch { $singleErr = $_.Exception.Message }
        if ($null -eq $singleErr -or $singleErr -match "property 'Count'") {
            throw "Single-file signing path handling regressed: $singleErr"
        }
        $singleList = Join-Path $tempDir 'single.txt'
        Set-Content -LiteralPath $singleList -Value $missingFile -Encoding UTF8
        $listErr = $null
        try { & $signScript -FileListPath $singleList } catch { $listErr = $_.Exception.Message }
        if ($null -eq $listErr -or $listErr -match "property 'Count'") {
            throw "Single-entry FileListPath handling regressed: $listErr"
        }
        $emptyList = Join-Path $tempDir 'empty.txt'
        Set-Content -LiteralPath $emptyList -Value "   `n" -Encoding UTF8
        $emptyErr = $null
        try { & $signScript -FileListPath $emptyList } catch { $emptyErr = $_.Exception.Message }
        if ($emptyErr -notmatch 'At least one file path is required') {
            throw "Empty FileListPath should fail closed: $emptyErr"
        }
    } finally {
        foreach ($key in $savedEnv.Keys) {
            [Environment]::SetEnvironmentVariable($key, $savedEnv[$key])
        }
        Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
