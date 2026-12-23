# Run the same encoded command as the gateway, verify the private ACL and an
# inherited file ACL, then remove only the fixture created by this invocation.
$ErrorActionPreference = 'Stop'
$source = Join-Path $PSScriptRoot '../crates/lan-c0d3r/src/windows-drop-directory.ps1'
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes([IO.File]::ReadAllText($source)))
$result = & powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand $encoded
if ($LASTEXITCODE -ne 0) { throw 'Private directory creation failed' }
$dir = [IO.Path]::GetFullPath([string]$result)
$expectedBase = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\','/')
if ((Split-Path -Parent $dir) -ne $expectedBase -or (Split-Path -Leaf $dir) -notmatch '^lan-c0d3r-drop-[0-9a-f]{32}$') {
    throw 'Unexpected fixture path'
}
$file = Join-Path $dir 'sample.bin'
try {
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $dirAcl = Get-Acl -LiteralPath $dir
    if (-not $dirAcl.AreAccessRulesProtected) { throw 'Directory inherits external permissions' }
    [IO.File]::WriteAllBytes($file, [byte[]](0, 255, 17, 33))
    $fileAcl = Get-Acl -LiteralPath $file
    $rules = $fileAcl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
    if ($rules.Count -ne 1 -or $rules[0].IdentityReference -ne $sid) { throw 'File ACL is not private' }
    if ([IO.File]::ReadAllBytes($file).Length -ne 4) { throw 'Temporary file unavailable' }
    Write-Output 'Private native temporary directory passed.'
} finally {
    if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
    if (Test-Path -LiteralPath $dir) { [IO.Directory]::Delete($dir, $false) }
}
