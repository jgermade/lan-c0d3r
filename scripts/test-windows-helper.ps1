param([Parameter(Mandatory=$true)][string]$Helper)
$ErrorActionPreference = 'Stop'
$helperPath = (Resolve-Path -LiteralPath $Helper).Path
$installer = Join-Path $PSScriptRoot '../crates/lan-c0d3r/src/windows-install-helper.ps1'
# Match the gateway's Linux checkout and its UTF-16LE encoded command.
$script = [IO.File]::ReadAllText($installer).Replace("`r`n", "`n")
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script))
$root = Join-Path ([IO.Path]::GetTempPath()) ('c0d3r-install-test-' + [Guid]::NewGuid().ToString('N'))
$binary = [IO.File]::ReadAllBytes($helperPath)
$hash = (Get-FileHash -LiteralPath $helperPath -Algorithm SHA256).Hash.ToLowerInvariant()

function Install([byte[]]$bytes, [string]$digest) {
    $psi = New-Object Diagnostics.ProcessStartInfo
    # The installer runs through the stock Windows OpenSSH command shell.
    $psi.FileName = 'cmd.exe'
    $psi.Arguments = "/d /s /c powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand $encoded"
    if ($psi.FileName.Length + 1 + $psi.Arguments.Length -ge 8191) { throw 'Installer command exceeds cmd.exe limit' }
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.EnvironmentVariables['LOCALAPPDATA'] = $root
    $p = [Diagnostics.Process]::Start($psi)
    try {
        $stdout = $p.StandardOutput.ReadToEndAsync()
        $stderr = $p.StandardError.ReadToEndAsync()
        $header = [Text.Encoding]::ASCII.GetBytes($digest)
        $p.StandardInput.BaseStream.Write($header, 0, $header.Length)
        $p.StandardInput.BaseStream.Write($bytes, 0, $bytes.Length)
        $p.StandardInput.Close()
        if (!$p.WaitForExit(30000)) { $p.Kill(); throw 'Installer timed out' }
        return @{ Code = $p.ExitCode; Out = $stdout.Result; Error = $stderr.Result }
    } finally { $p.Dispose() }
}

try {
    $destination = Join-Path $root 'lan-c0d3r/bin/lan-c0d3r-session.exe'
    $r = Install $binary ('0' * 64)
    if ($r.Code -eq 0 -or (Test-Path -LiteralPath $destination)) { throw 'Accepted an invalid checksum' }
    $r = Install $binary $hash
    if ($r.Code -ne 0 -or $r.Out -notmatch 'installed=yes') { throw "Install failed (exit $($r.Code)): $($r.Error) $($r.Out)" }
    if ((Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash.ToLowerInvariant() -ne $hash) { throw 'Wrong installed bytes' }
    $r = Install $binary $hash
    if ($r.Code -ne 0) { throw "Idempotent install failed: $($r.Error)" }
    $r = Install ([byte[]](1,2,3,4)) $hash
    if ($r.Code -eq 0 -or (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash.ToLowerInvariant() -ne $hash) { throw 'Changed installed helper on bad upload' }
    # Verify an update replaces the exact managed file atomically. Appending
    # a byte is sufficient to create different fixture bytes without another build.
    [byte[]]$changed = $binary + [byte]0
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $changedHash = ([BitConverter]::ToString($sha.ComputeHash($changed))).Replace('-', '').ToLowerInvariant() } finally { $sha.Dispose() }
    $r = Install $changed $changedHash
    if ($r.Code -ne 0 -or (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash.ToLowerInvariant() -ne $changedHash) { throw "Verified upgrade failed: $($r.Error)" }
    $r = Install $binary $hash
    if ($r.Code -ne 0) { throw "Could not restore the signed fixture: $($r.Error)" }
    if (@(Get-ChildItem -LiteralPath (Split-Path $destination) -Filter '*.tmp' -Force).Count) { throw 'Temporary file left over' }

    # The stock OpenSSH command shell can execute the managed binary without
    # a PowerShell stream rewrite or a PATH change.
    $psi = New-Object Diagnostics.ProcessStartInfo
    $psi.FileName = 'cmd.exe'
    $psi.Arguments = '/d /s /c if exist "%LOCALAPPDATA%\lan-c0d3r\bin\lan-c0d3r-session.exe" ("%LOCALAPPDATA%\lan-c0d3r\bin\lan-c0d3r-session.exe" --supports-opencode) else (exit /b 1)'
    $psi.EnvironmentVariables['LOCALAPPDATA'] = $root
    $psi.UseShellExecute = $false
    $p = [Diagnostics.Process]::Start($psi)
    try {
        if (!$p.WaitForExit(10000)) { $p.Kill(); throw 'Managed helper launch timed out' }
        if ($p.ExitCode -ne 0) { throw 'Managed helper cannot be launched through cmd.exe' }
    } finally { $p.Dispose() }
    # Probe the same managed location without altering the real PATH.
    $previous = $env:LOCALAPPDATA
    try {
        $env:LOCALAPPDATA = $root
        $probe = Get-Content (Join-Path $PSScriptRoot '../crates/lan-c0d3r/src/windows-probe.ps1') | powershell.exe -NoLogo -NoProfile -NonInteractive -Command -
        if ($LASTEXITCODE -ne 0 -or $probe -notcontains 'win.managed_helper=yes' -or $probe -notcontains 'win.helper=yes' -or $probe -notcontains 'win.opencode_helper=yes' -or $probe -notcontains 'win.copilot_helper=yes' -or $probe -notcontains 'done=yes') {
            throw 'The installed helper was not detected'
        }
    } finally { $env:LOCALAPPDATA = $previous }
    'Windows helper install, checksum, rollback, cmd.exe launch and detection passed'
} finally {
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
}
