# Native Windows OpenSSH standard-account enrollment. The key line arrives
# on stdin, not a command line. Only the user's authorized_keys is changed.
$ErrorActionPreference = 'Stop'
function Add-LanKey([string]$HomePath, [string]$Line) {
    if ($Line -notmatch '^from="[0-9a-fA-F:.]+",restrict,pty,port-forwarding,permitopen="127\.0\.0\.1:5900" ssh-ed25519 [A-Za-z0-9+/=]+ lan-c0d3r:[a-f0-9]+:[0-9]+$') {
        throw 'Invalid restricted key'
    }
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $allowed = @($sid.Value, 'S-1-5-18', 'S-1-5-32-544')
    $dir = Join-Path $HomePath '.ssh'
    $file = Join-Path $dir 'authorized_keys'
    function Assert-Private($Item) {
        if (($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw 'Refusing reparse point' }
        $acl = Get-Acl -LiteralPath $Item.FullName
        if ($acl.GetOwner([Security.Principal.SecurityIdentifier]) -ne $sid) { throw 'Wrong owner' }
        foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
            if ($rule.AccessControlType -eq 'Allow' -and $rule.IdentityReference.Value -notin $allowed) { throw 'Unsafe SSH ACL' }
        }
    }
    if (-not (Test-Path -LiteralPath $dir)) {
        $acl = [Security.AccessControl.DirectorySecurity]::new()
        $acl.SetAccessRuleProtection($true, $false)
        $acl.SetOwner($sid)
        foreach ($value in $allowed) {
            $principal = [Security.Principal.SecurityIdentifier]::new($value)
            $rule = [Security.AccessControl.FileSystemAccessRule]::new($principal, [Security.AccessControl.FileSystemRights]::FullControl, [Security.AccessControl.InheritanceFlags]'ContainerInherit, ObjectInherit', [Security.AccessControl.PropagationFlags]::None, [Security.AccessControl.AccessControlType]::Allow)
            $acl.AddAccessRule($rule)
        }
        [void][IO.Directory]::CreateDirectory($dir, $acl)
    }
    $item = Get-Item -LiteralPath $dir -Force
    if (-not $item.PSIsContainer) { throw 'Not an SSH directory' }
    Assert-Private $item
    $encoding = [Text.UTF8Encoding]::new($false, $true)
    if (Test-Path -LiteralPath $file) {
        $item = Get-Item -LiteralPath $file -Force
        if ($item.PSIsContainer) { throw 'Not an authorized_keys file' }
        Assert-Private $item
        if ($item.Length -gt 1048576) { throw 'authorized_keys is too large' }
        $bytes = [IO.File]::ReadAllBytes($file)
        $text = $encoding.GetString($bytes)
        # A culture-sensitive StartsWith can ignore U+FEFF even when absent.
        if ($text.StartsWith([string][char]0xfeff, [StringComparison]::Ordinal) -or $text.IndexOf([char]0) -ge 0) { throw 'Unsupported authorized_keys encoding' }
        if (($text -split '\r?\n') -ccontains $Line) { return 'added=0' }
        if ($text.Length -gt 0 -and -not $text.EndsWith([string][char]10)) {
            $Line = [string][char]10 + $Line
        }
        [IO.File]::AppendAllText($file, $Line + [char]10, $encoding)
    } else {
        $acl = [Security.AccessControl.FileSecurity]::new()
        $acl.SetAccessRuleProtection($true, $false)
        $acl.SetOwner($sid)
        foreach ($value in $allowed) {
            $principal = [Security.Principal.SecurityIdentifier]::new($value)
            $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($principal, [Security.AccessControl.FileSystemRights]::FullControl, [Security.AccessControl.AccessControlType]::Allow))
        }
        $stream = [IO.FileStream]::new($file, [IO.FileMode]::CreateNew, [Security.AccessControl.FileSystemRights]::Write, [IO.FileShare]::None, 4096, [IO.FileOptions]::None, $acl)
        try {
            $bytes = $encoding.GetBytes($Line + [char]10)
            $stream.Write($bytes, 0, $bytes.Length)
        } finally { $stream.Dispose() }
    }
    return 'added=1'
}
