//! One manually started, user-owned Windows console per runner.
//! OpenSSH invokes only the attach side. No network listener or service.
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{Console::*, Pipes::*, Threading::*},
    },
    core::{PCWSTR, PWSTR},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const INTERVAL: Duration = Duration::from_millis(12);
const HISTORY: usize = 128 * 1024;
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

// All handles passed here are valid, newly owned Win32 file handles.
unsafe fn owned(h: HANDLE) -> File {
    unsafe { File::from_raw_handle(h.0) }
}

fn sid_text(sid: PSID) -> Result<String> {
    // ConvertSidToStringSidW allocates a terminated string using LocalAlloc.
    unsafe {
        let mut ptr = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut ptr)?;
        let text = ptr.to_string();
        let _ = LocalFree(Some(HLOCAL(ptr.0.cast())));
        Ok(text?)
    }
}

fn current_sid() -> Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut size = 0;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
        let mut storage = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        let result = GetTokenInformation(
            token,
            TokenUser,
            Some(storage.as_mut_ptr().cast()),
            size,
            &mut size,
        );
        CloseHandle(token)?;
        result?;
        // TOKEN_USER and the SID it references live in this aligned buffer.
        sid_text((*storage.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

fn server(path: &str, sid: &str) -> Result<File> {
    let acl = wide(&format!("O:{sid}D:P(A;;GA;;;{sid})"));
    let name = wide(path);
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(acl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            ..Default::default()
        };
        let h = CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65536,
            65536,
            0,
            Some(&attrs),
        );
        let error = io::Error::last_os_error();
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        if h.is_invalid() {
            return Err(error.into());
        }
        Ok(owned(h))
    }
}

fn client(path: &str, sid: &str) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(path)?;
    // Refuse a pipe pre-created by another user before sending any bytes.
    unsafe {
        let mut owner = PSID::default();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        GetSecurityInfo(
            handle(&file),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut sd),
        )
        .ok()?;
        let actual = sid_text(owner);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        if actual? != sid {
            return Err("unexpected pipe owner".into());
        }
    }
    Ok(file)
}

fn pending(file: &File) -> Result<usize> {
    let mut count = 0;
    unsafe {
        PeekNamedPipe(handle(file), None, 0, None, Some(&mut count), None)?;
    }
    Ok(count as usize)
}

fn attach(mut pipe: File) -> Result<()> {
    let (tx, rx) = mpsc::sync_channel(8);
    thread::spawn(move || {
        let mut buf = [0; 8192];
        while let Ok(n) = io::stdin().read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut output = io::stdout().lock();
    let mut buf = [0; 16384];
    loop {
        if pending(&pipe)? > 0 {
            let count = pipe.read(&mut buf)?;
            if count == 0 {
                return Ok(());
            }
            output.write_all(&buf[..count])?;
            output.flush()?;
        }
        let delay = if pending(&pipe)? > 0 {
            Duration::ZERO
        } else {
            INTERVAL
        };
        match rx.recv_timeout(delay) {
            Ok(bytes) => pipe.write_all(&bytes)?,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            _ => {}
        }
    }
}

fn pair() -> Result<(File, File)> {
    let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
    unsafe {
        CreatePipe(&mut r, &mut w, None, 0)?;
        Ok((owned(r), owned(w)))
    }
}

fn start(runner: &str) -> Result<(HPCON, File, File)> {
    let (input, writer) = pair()?;
    let (reader, output) = pair()?;
    let mut command = "powershell.exe -NoLogo -NoProfile".to_owned();
    if runner != "shell" {
        command.push_str(" -Command ");
        command.push_str(runner)
    }
    let mut line = wide(&command);
    // Keep both the attribute buffer and console alive across CreateProcessW.
    unsafe {
        // Avoid looking up powershell.exe in the working directory.
        let mut directory = [0u16; 32768];
        let count =
            windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut directory))
                as usize;
        if count == 0 || count >= directory.len() {
            return Err("missing system directory".into());
        }
        let mut application = directory[..count].to_vec();
        application.extend(wide(r"\WindowsPowerShell\v1.0\powershell.exe"));
        let console =
            CreatePseudoConsole(COORD { X: 100, Y: 30 }, handle(&input), handle(&output), 0)?;
        let mut size = 0;
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(list), 1, None, &mut size)?;
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            Some(console.0 as *const _),
            size_of::<HPCON>(),
            None,
            None,
        )?;
        let mut info = STARTUPINFOEXW {
            lpAttributeList: list,
            ..Default::default()
        };
        info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        let mut child = PROCESS_INFORMATION::default();
        // A console child can otherwise pick up the owner's redirected
        // standard handles even with handle inheritance disabled. Let Windows
        // supply the new console's streams. The owner is single-purpose and
        // no other thread starts processes while we change these handles.
        let streams = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
        let saved = streams.map(|stream| GetStdHandle(stream).unwrap_or_default());
        for stream in streams {
            SetStdHandle(stream, HANDLE::default())?;
        }
        let result = CreateProcessW(
            PCWSTR(application.as_ptr()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            EXTENDED_STARTUPINFO_PRESENT,
            None,
            PCWSTR::null(),
            &info.StartupInfo,
            &mut child,
        );
        for (stream, previous) in streams.into_iter().zip(saved) {
            SetStdHandle(stream, previous)?;
        }
        DeleteProcThreadAttributeList(list);
        result?;
        CloseHandle(child.hThread)?;
        let process = child.hProcess.0 as usize;
        thread::spawn(move || {
            // This process owns exactly one console. End the listener with its child.
            let handle = HANDLE(process as *mut _);
            let _ = WaitForSingleObject(handle, INFINITE);
            #[cfg(test)]
            {
                let mut code = 0;
                let _ = GetExitCodeProcess(handle, &mut code);
                eprintln!("PowerShell exited with {code}");
            }
            std::process::exit(0)
        });
        Ok((console, writer, reader))
    }
}

type History = Arc<Mutex<(u64, VecDeque<u8>)>>;
fn relay(pipe: &mut File, console: HPCON, input: &mut File, history: &History) -> Result<()> {
    let mut offset = 0u64;
    loop {
        let data = {
            let h = history.lock().unwrap();
            let skip = offset.saturating_sub(h.0 - h.1.len() as u64);
            offset = h.0;
            h.1.iter().skip(skip as usize).copied().collect::<Vec<_>>()
        };
        pipe.write_all(&data)?;
        if pending(pipe)? < 4 {
            thread::sleep(INTERVAL);
            continue;
        }
        let mut word = [0; 4];
        pipe.read_exact(&mut word)?;
        match u32::from_le_bytes(word) {
            0 => {
                pipe.read_exact(&mut word)?;
                let size = COORD {
                    X: i16::from_le_bytes([word[0], word[1]]),
                    Y: i16::from_le_bytes([word[2], word[3]]),
                };
                if !(1..=1000).contains(&size.X) || !(1..=500).contains(&size.Y) {
                    return Err("invalid size".into());
                }
                unsafe { ResizePseudoConsole(console, size)? }
            }
            n if n <= 1 << 20 => {
                let mut bytes = vec![0; n as usize];
                pipe.read_exact(&mut bytes)?;
                input.write_all(&bytes)?;
            }
            _ => return Err("oversized input".into()),
        }
    }
}

fn serve(mut pipe: File, runner: &str) -> Result<()> {
    let (console, mut input, mut output) = start(runner)?;
    let history = History::default();
    let copy = history.clone();
    thread::spawn(move || {
        let mut buf = [0; 8192];
        while let Ok(n) = output.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut h = copy.lock().unwrap();
            h.0 += n as u64;
            h.1.extend(&buf[..n]);
            let drop = h.1.len().saturating_sub(HISTORY);
            h.1.drain(..drop);
        }
    });
    loop {
        unsafe {
            if let Err(e) = ConnectNamedPipe(handle(&pipe), None)
                && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
            {
                return Err(e.into());
            }
        }
        if let Err(_error) = relay(&mut pipe, console, &mut input, &history) {
            #[cfg(test)]
            eprintln!("Console relay disconnected: {_error}");
        }
        unsafe {
            let _ = DisconnectNamedPipe(handle(&pipe));
        }
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["--supports-opencode"] || args == ["--supports-copilot"] {
        return Ok(());
    }
    let [mode, runner] = args.as_slice() else {
        return Err(
            "usage: lan-c0d3r-session serve|attach shell|agy|claude|codex|opencode|copilot".into(),
        );
    };
    if !matches!(
        runner.as_str(),
        "shell" | "agy" | "claude" | "codex" | "opencode" | "copilot"
    ) {
        return Err("unknown runner".into());
    }
    let sid = current_sid()?;
    let path = format!(r"\\.\pipe\lan-c0d3r-{sid}-{runner}");
    match mode.as_str() {
        "serve" => serve(server(&path, &sid)?, runner),
        "attach" => attach(client(&path, &sid)?),
        _ => Err("unknown mode".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::windows::process::CommandExt,
        process::{Child, Command},
        time::Instant,
    };

    // Run the console in its own process. Test pipes cannot attach to real sessions.
    fn path(pid: u32) -> String {
        format!(r"\\.\pipe\lan-c0d3r-test-{pid}")
    }
    #[test]
    #[ignore = "spawned by reconnect"]
    fn console_child() {
        let sid = current_sid().unwrap();
        serve(server(&path(std::process::id()), &sid).unwrap(), "shell").unwrap();
    }
    struct Stop(Child);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    #[test]
    fn reconnect() -> Result<()> {
        let child = Stop(
            Command::new(std::env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "tests::console_child",
                    "--nocapture",
                ])
                // Simulate the owner started in its own interactive Windows console.
                .creation_flags(CREATE_NEW_CONSOLE.0)
                .spawn()?,
        );
        let sid = current_sid()?;
        let deadline = Instant::now() + Duration::from_secs(30);
        for (command, expected) in [
            ("$lc=6*7; Write-Output ('first-'+$lc)\r", "first-42"),
            ("Write-Output ('again-'+$lc)\r", "again-42"),
        ] {
            eprintln!("Waiting for {expected}");
            let mut pipe = loop {
                match client(&path(child.0.id()), &sid) {
                    Ok(file) => break file,
                    Err(e) if Instant::now() >= deadline => return Err(e),
                    _ => thread::sleep(INTERVAL),
                }
            };
            pipe.write_all(&[0, 0, 0, 0, 100, 0, 32, 0])?;
            pipe.write_all(&(command.len() as u32).to_le_bytes())?;
            pipe.write_all(command.as_bytes())?;
            let mut received = Vec::new();
            while !received
                .windows(expected.len())
                .any(|s| s == expected.as_bytes())
            {
                if Instant::now() > deadline {
                    return Err("timed out waiting for PowerShell output".into());
                }
                let mut buf = [0; 4096];
                if pending(&pipe)? > 0 {
                    let n = pipe.read(&mut buf)?;
                    received.extend_from_slice(&buf[..n]);
                } else {
                    thread::sleep(INTERVAL)
                }
            }
        }
        Ok(())
    }
}
