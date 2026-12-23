$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$base = [IO.Path]::GetTempPath()
$dir = [IO.Path]::Combine($base, 'lan-c0d3r-drop-' + [Guid]::NewGuid().ToString('N'))
if ([IO.Directory]::Exists($dir) -or [IO.File]::Exists($dir)) { throw 'Temporary name already exists' }
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetAccessRuleProtection($true, $false)
$acl.SetOwner($sid)
$rule = [Security.AccessControl.FileSystemAccessRule]::new($sid, [Security.AccessControl.FileSystemRights]::FullControl, [Security.AccessControl.InheritanceFlags]'ContainerInherit, ObjectInherit', [Security.AccessControl.PropagationFlags]::None, [Security.AccessControl.AccessControlType]::Allow)
$acl.AddAccessRule($rule)
$created = [IO.Directory]::CreateDirectory($dir, $acl)
if (($created.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw 'Refusing a reparse point' }
$actual = $created.GetAccessControl()
if (-not $actual.AreAccessRulesProtected) { throw 'Temporary ACL not private' }
$actualOwner = $actual.GetOwner([Security.Principal.SecurityIdentifier])
if ($actualOwner -ne $sid) { throw 'Temporary directory not owned by SSH user' }
$rules = $actual.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
if ($rules.Count -ne 1 -or $rules[0].IdentityReference -ne $sid -or $rules[0].AccessControlType -ne [Security.AccessControl.AccessControlType]::Allow) { throw 'Temporary ACL not private' }
[Console]::Write($created.FullName)
