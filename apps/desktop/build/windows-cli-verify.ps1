param(
  [Parameter(Mandatory=$true)][string]$InstallDir,
  [Parameter(Mandatory=$true)][string]$CliSha256,
  [Parameter(Mandatory=$true)][string]$ProxySha256
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Get-Sha256Hex([string]$Path) {
  $item = Get-Item -LiteralPath $Path -Force
  if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw "Unexpected non-file payload entry: $Path"
  }
  $sha = [Security.Cryptography.SHA256]::Create()
  $stream = [IO.File]::OpenRead($item.FullName)
  try {
    return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '')
  } finally {
    $stream.Dispose()
    $sha.Dispose()
  }
}

$checks = @(
  @{ File = ([IO.Path]::Combine($InstallDir, 'bin', 'astrea.exe')); Expected = $CliSha256 },
  @{ File = ([IO.Path]::Combine($InstallDir, 'bin', 'astrea-proxy.exe')); Expected = $ProxySha256 }
)
foreach ($check in $checks) {
  if ($check.Expected -notmatch '^[0-9a-fA-F]{64}$') {
    throw 'Invalid expected SHA256 digest.'
  }
  $actual = Get-Sha256Hex $check.File
  if ($actual -ine $check.Expected) {
    throw "Payload SHA256 mismatch for $($check.File)."
  }
}
