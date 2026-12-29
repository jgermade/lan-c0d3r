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
pub const PROBE: &str = include_str!("windows-probe.ps1");

pub fn install_helper() -> RemoteCommand {
    RemoteCommand::windows_powershell(include_str!("windows-install-helper.ps1"))
}

/// Keep the encoded launcher below cmd.exe's command-line limit. The
/// first stdin line is the restricted public key (data), the remaining
/// stdin is the fixed gateway-owned script, never request content.
pub fn enroll_key() -> RemoteCommand {
    RemoteCommand::windows_powershell(concat!(
        "$ErrorActionPreference = 'Stop'; ",
        "if ($env:OS -ne 'Windows_NT') { exit 1 }; ",
        "$identity = [Security.Principal.WindowsIdentity]::GetCurrent(); ",
        "if ($identity.Groups.Value -contains 'S-1-5-32-544') { exit 3 }; ",
        "$line = [Console]::In.ReadLine(); ",
        "$body = [Console]::In.ReadToEnd(); ",
        ". ([ScriptBlock]::Create($body)); Add-LanKey $env:USERPROFILE $line",
    ))
}

pub fn enrollment_input(line: &str) -> Vec<u8> {
    let mut input = line.as_bytes().to_vec();
    input.push(b'\n');
    input.extend_from_slice(include_bytes!("windows-enroll-key.ps1"));
    input
}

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
        "oc-opencode" if caps.tools.opencode.is_some() => "opencode",
        "cp-copilot" if caps.tools.copilot.is_some() => "copilot",
        _ => return None,
    };
    if saved {
        // Runners added after the first helper: an older one rejects them.
        let available = caps.windows_helper
            && match program {
                "opencode" => caps.windows_opencode_helper,
                "copilot" => caps.windows_copilot_helper,
                _ => true,
            };
        return available.then(|| {
            if caps.windows_managed_helper {
                RemoteCommand::windows_managed_helper(base_program(program))
            } else {
                RemoteCommand::program("lan-c0d3r-session.exe")
                    .flag("attach")
                    .flag(base_program(program))
            }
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
    fn enrollment_launcher_fits_windows_command_limit() {
        let line = "fixture restricted public key";
        assert!(enroll_key().as_str().len() < 8191);
        let input = enrollment_input(line);
        assert!(input.starts_with(b"fixture restricted public key\n"));
        assert_eq!(
            &input[line.len() + 1..],
            include_bytes!("windows-enroll-key.ps1")
        );
        assert!(!enroll_key().as_str().contains(line));
    }

    #[test]
    fn managed_helper_uses_fixed_windows_path() {
        let c = crate::detect::parse(
            "os=windows\r\narch=AMD64\r\nwin.codex=yes\r\nwin.helper=yes\r\nwin.managed_helper=yes\r\nwin.opencode_helper=yes\r\ndone=yes\r\n",
        ).unwrap();
        assert!(c.windows_managed_helper);
        let saved = launcher(&c, "cx-codex-saved").unwrap();
        assert!(
            saved
                .as_str()
                .contains(r#"%LOCALAPPDATA%\lan-c0d3r\bin\lan-c0d3r-session.exe"#)
        );
        assert!(saved.as_str().contains("attach codex"));
        assert_eq!(
            launcher(&c, "cx-codex").unwrap().as_str(),
            "powershell.exe -NoLogo -NoProfile -Command codex"
        );
        // Stock cmd.exe has an 8191-character command line limit.
        assert!(install_helper().as_str().len() < 8000);
    }

    #[test]
    fn copilot_persistence_needs_a_helper_that_supports_it() {
        let mut c = crate::detect::parse(
            "os=windows\r\narch=AMD64\r\nwin.copilot=yes\r\nwin.helper=yes\r\nwin.copilot_helper=yes\r\ndone=yes\r\n",
        )
        .unwrap();
        assert_eq!(
            launcher(&c, "cp-copilot").unwrap().as_str(),
            "powershell.exe -NoLogo -NoProfile -Command copilot"
        );
        assert_eq!(
            launcher(&c, "cp-copilot-saved").unwrap().as_str(),
            "lan-c0d3r-session.exe attach copilot"
        );
        c.windows_managed_helper = true;
        assert!(
            launcher(&c, "cp-copilot-saved")
                .unwrap()
                .as_str()
                .contains("attach copilot")
        );
        c.windows_copilot_helper = false;
        assert!(launcher(&c, "cp-copilot-saved").is_none());
        assert!(launcher(&c, "cp-copilot").is_some());
        assert!(launcher(&c, "cp-copilot;dir").is_none());
        c.tools.copilot = None;
        assert!(launcher(&c, "cp-copilot").is_none());
    }

    #[test]
    fn only_detected_windows_runners_can_launch() {
        let c = crate::detect::parse(
            "os=windows\r\narch=AMD64\r\nwin.codex=yes\r\nwin.opencode=yes\r\nwin.helper=yes\r\nwin.opencode_helper=yes\r\ndone=yes\r\n",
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
        assert_eq!(
            launcher(&c, "oc-opencode").unwrap().as_str(),
            "powershell.exe -NoLogo -NoProfile -Command opencode"
        );
        assert_eq!(
            launcher(&c, "oc-opencode-saved").unwrap().as_str(),
            "lan-c0d3r-session.exe attach opencode"
        );
        let mut old = c.clone();
        old.windows_opencode_helper = false;
        assert!(launcher(&old, "oc-opencode-saved").is_none());
        assert!(launcher(&old, "oc-opencode").is_some());
        assert!(launcher(&old, "cx-codex-saved").is_some());
        let missing = crate::detect::parse("os=windows\r\narch=AMD64\r\ndone=yes\r\n").unwrap();
        assert!(launcher(&missing, "oc-opencode").is_none());
        for name in [
            "cx-codex;dir",
            "oc-opencode;dir",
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
