[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
if ($env:OS -ne 'Windows_NT') { exit 1 }
'os=windows'
'os_name=Windows'
'os_version=' + [Environment]::OSVersion.Version.ToString()
'arch=' + $env:PROCESSOR_ARCHITECTURE
'hostname=' + $env:COMPUTERNAME
'user=' + $env:USERNAME
foreach ($tool in 'agy','claude','codex','opencode') { if (Get-Command -Name $tool -CommandType Application -ErrorAction SilentlyContinue) { 'win.' + $tool + '=yes' } }
$helper = Get-Command -Name lan-c0d3r-session.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
if ($helper) { 'win.helper=yes'; & $helper.Source --supports-opencode 2>$null | Out-Null; if ($LASTEXITCODE -eq 0) { 'win.opencode_helper=yes' } }
$ports = [Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners()
'screen.checked=yes'
if ($ports | Where-Object { $_.Port -eq 5900 -and $_.Address.ToString() -in '0.0.0.0','127.0.0.1' }) { 'screen.vnc_5900=yes' }
if ($ports.Port -contains 3389) { 'screen.rdp_3389=yes' }
'done=yes'
