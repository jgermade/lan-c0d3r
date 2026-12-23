# Exercise the exact Windows enrollment writer on an isolated temporary home,
# not the runner account's SSH files. The SSH entry point separately refuses
# administrator accounts.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '../crates/lan-c0d3r/src/windows-enroll-key.ps1')
$homePath = Join-Path ([IO.Path]::GetTempPath()) ('lan-c0d3r-enroll-' + [Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($homePath)
$dir = Join-Path $homePath '.ssh'
$file = Join-Path $dir 'authorized_keys'
$key = 'from="127.0.0.1",restrict,pty,port-forwarding,permitopen="127.0.0.1:5900" ssh-ed25519 AAAATEST lan-c0d3r:aabbccddeeff:1'
$second = 'from="127.0.0.1",restrict,pty,port-forwarding,permitopen="127.0.0.1:5900" ssh-ed25519 AAAASECOND lan-c0d3r:aabbccddeeff:2'
try {
    if ((Add-LanKey $homePath $key) -ne 'added=1') { throw 'New key not installed' }
    if ((Add-LanKey $homePath $key) -ne 'added=0') { throw 'Not idempotent' }
    # Preserve preexisting content even without a terminal newline.
    [IO.File]::AppendAllText($file, 'ssh-ed25519 AAAAOTHER other', [Text.UTF8Encoding]::new($false))
    if ((Add-LanKey $homePath $second) -ne 'added=1') { throw 'Second key not installed' }
    $actual = [IO.File]::ReadAllLines($file)
    if ($actual.Count -ne 3 -or $actual[0] -cne $key -or $actual[1] -cne 'ssh-ed25519 AAAAOTHER other' -or $actual[2] -cne $second) { throw 'Existing lines modified' }
    $allowed = @([Security.Principal.WindowsIdentity]::GetCurrent().User.Value,'S-1-5-18','S-1-5-32-544')
    foreach ($path in @($dir,$file)) {
        $acl = Get-Acl -LiteralPath $path
        if (-not $acl.AreAccessRulesProtected) { throw 'ACL inherits outside permissions' }
        $rules = $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])
        foreach ($rule in $rules) {
            if ($rule.IdentityReference.Value -notin $allowed) { throw 'Unexpected SSH ACL' }
        }
    }
    $encoding = [Text.UTF8Encoding]::new($false)
    if ([IO.File]::ReadAllText($file,$encoding) -cne ($key + [char]10 + 'ssh-ed25519 AAAAOTHER other' + [char]10 + $second + [char]10)) { throw 'Encoding mismatch' }
    # Reject actual BOM, NUL and malformed UTF-8 bytes without modifying them.
    $invalid = @{
        bom = [byte[]]@(239,187,191,65)
        nul = [byte[]]@(65,0,66)
        invalidUtf8 = [byte[]]@(255,254,65)
    }
    foreach ($case in $invalid.Keys) {
        $bytes = $invalid[$case]
        [IO.File]::WriteAllBytes($file,$bytes)
        $rejected = $false
        try { [void](Add-LanKey $homePath $key) } catch { $rejected = $true }
        if (-not $rejected) { throw "Accepted invalid encoding: $case" }
        if ([Convert]::ToBase64String([IO.File]::ReadAllBytes($file)) -cne [Convert]::ToBase64String($bytes)) { throw "Modified invalid encoding: $case" }
    }
    Write-Output 'Native SSH setup key writer passed.'
} finally {
    if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
    if (Test-Path -LiteralPath $dir) { [IO.Directory]::Delete($dir,$false) }
    [IO.Directory]::Delete($homePath,$false)
}
