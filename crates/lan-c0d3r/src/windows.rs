//! Native OpenSSH targets. Only static commands cross the remote shell.
use crate::{detect::Capabilities, remote::RemoteCommand};

pub fn probe() -> RemoteCommand {
    RemoteCommand::program("powershell.exe")
        .flag("-NoLogo")
        .flag("-NoProfile")
        .flag("-NonInteractive")
        .flag("-Command")
        .flag("-")
}

// One complete statement per line for Windows PowerShell's stdin mode.
pub const PROBE: &str = r#"
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
if ($env:OS -ne 'Windows_NT') { exit 1 }
'os=windows'
'os_name=Windows'
'os_version=' + [Environment]::OSVersion.Version.ToString()
'arch=' + $env:PROCESSOR_ARCHITECTURE
'hostname=' + $env:COMPUTERNAME
'user=' + $env:USERNAME
foreach ($tool in 'agy','claude','codex') { if (Get-Command -Name $tool -CommandType Application -ErrorAction SilentlyContinue) { 'win.' + $tool + '=yes' } }
if (Get-Command -Name lan-c0d3r-session.exe -CommandType Application -ErrorAction SilentlyContinue) { 'win.helper=yes' }
$ports = [Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners()
'screen.checked=yes'
if ($ports | Where-Object { $_.Port -eq 5900 -and $_.Address.ToString() -in '0.0.0.0','127.0.0.1' }) { 'screen.vnc_5900=yes' }
if ($ports.Port -contains 3389) { 'screen.rdp_3389=yes' }
'done=yes'
"#;

pub fn launcher(caps: &Capabilities, name: &str) -> Option<RemoteCommand> {
    if caps.os != "windows" {
        return None;
    }
    let (base, saved) = name
        .strip_suffix("-saved")
        .map_or((name, false), |n| (n, true));
    let program = match base {
        "sh-powershell" => "powershell.exe",
        "ag-antigravity" if caps.tools.agy.is_some() => "agy",
        "cc-claude" if caps.tools.claude.is_some() => "claude",
        "cx-codex" if caps.tools.codex.is_some() => "codex",
        _ => return None,
    };
    if saved {
        return caps.windows_helper.then(|| {
            RemoteCommand::program("lan-c0d3r-session.exe")
                .flag("attach")
                .flag(base_program(program))
        });
    }
    let cmd = RemoteCommand::program("powershell.exe")
        .flag("-NoLogo")
        .flag("-NoProfile");
    Some(if program == "powershell.exe" {
        cmd
    } else {
        cmd.flag("-Command").flag(program)
    })
}

fn base_program(program: &'static str) -> &'static str {
    if program == "powershell.exe" {
        "shell"
    } else {
        program
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_detected_windows_runners_can_launch() {
        let c = crate::detect::parse(
            "os=windows\r\narch=AMD64\r\nwin.codex=yes\r\nwin.helper=yes\r\ndone=yes\r\n",
        )
        .unwrap();
        assert_eq!(
            launcher(&c, "sh-powershell").unwrap().as_str(),
            "powershell.exe -NoLogo -NoProfile"
        );
        assert_eq!(
            launcher(&c, "cx-codex-saved").unwrap().as_str(),
            "lan-c0d3r-session.exe attach codex"
        );
        for name in [
            "cx-codex;dir",
            "cc-claude",
            "host",
            "sh-powershell-saved-saved",
        ] {
            assert!(launcher(&c, name).is_none());
        }
        let linux = crate::detect::parse("os=Linux\narch=x86_64\ndone=yes").unwrap();
        assert!(launcher(&linux, "sh-powershell").is_none());
    }
}
