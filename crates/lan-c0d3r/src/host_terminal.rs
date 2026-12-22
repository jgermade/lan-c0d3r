//! Socket-activated PTY broker for the gateway itself. Only the separately
//! sandboxed systemd instance runs this code; the web service never forks a
//! shell or gains permissions to act as another user.

use std::io;

pub const SOCKET: &str = "/run/lan-c0d3r-host.sock";
pub const MAX_INPUT: usize = 1 << 20;
pub const READY: u8 = 1;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::fd::{AsFd, AsRawFd, FromRawFd, RawFd};
    use std::os::raw::{c_char, c_int, c_ulong, c_void};
    use std::os::unix::net::UnixStream as StdStream;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, unix::AsyncFd};
    use tokio::net::UnixStream;

    // Linux PTY ABI, identical on the supported x86-64, ARM64 and ARM32
    // targets. Keep the small system interface here rather than adding a crate.
    #[repr(C)]
    struct WinSize {
        rows: u16,
        cols: u16,
        xpixel: u16,
        ypixel: u16,
    }

    const TIOCSCTTY: c_ulong = 0x540e;
    const TIOCSWINSZ: c_ulong = 0x5414;
    const F_GETFL: c_int = 3;
    const F_SETFL: c_int = 4;
    const F_SETFD: c_int = 2;
    const FD_CLOEXEC: c_int = 1;
    const O_NONBLOCK: c_int = 0o4000;

    #[cfg_attr(target_env = "gnu", link(name = "util"))]
    unsafe extern "C" {
        fn openpty(
            master: *mut c_int,
            slave: *mut c_int,
            name: *mut c_char,
            termios: *const c_void,
            winsize: *const WinSize,
        ) -> c_int;
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        fn setsid() -> c_int;
        fn geteuid() -> u32;
    }

    fn result(code: c_int) -> io::Result<c_int> {
        if code < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(code)
        }
    }

    fn size(cols: u16, rows: u16) -> io::Result<WinSize> {
        if !(1..=1000).contains(&cols) || !(1..=500).contains(&rows) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid terminal size",
            ));
        }
        Ok(WinSize {
            rows,
            cols,
            xpixel: 0,
            ypixel: 0,
        })
    }

    fn resize(fd: RawFd, size: &WinSize) -> io::Result<()> {
        // SAFETY: fd is a live PTY and size is the Linux winsize layout.
        result(unsafe { ioctl(fd, TIOCSWINSZ, size as *const WinSize) })?;
        Ok(())
    }

    fn pty(size: &WinSize) -> io::Result<(AsyncFd<File>, File)> {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: valid output pointers and winsize; no optional name/termios.
        result(unsafe {
            openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                size,
            )
        })?;
        // SAFETY: openpty returned two owned descriptors.
        let (master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
        // SAFETY: fcntl operates on the live descriptors with integer arguments.
        unsafe {
            result(fcntl(master.as_raw_fd(), F_SETFD, FD_CLOEXEC))?;
            result(fcntl(slave.as_raw_fd(), F_SETFD, FD_CLOEXEC))?;
            let flags = result(fcntl(master.as_raw_fd(), F_GETFL))?;
            result(fcntl(master.as_raw_fd(), F_SETFL, flags | O_NONBLOCK))?;
        }
        // SAFETY: File owns the valid descriptor and it is not replaced or closed
        // for the lifetime of AsyncFd.
        Ok((unsafe { AsyncFd::register(master)? }, slave))
    }

    async fn read_size(reader: &mut (impl AsyncReadExt + Unpin)) -> io::Result<WinSize> {
        size(reader.read_u16_le().await?, reader.read_u16_le().await?)
    }

    async fn input(
        reader: &mut (impl AsyncReadExt + Unpin),
        master: &AsyncFd<File>,
    ) -> io::Result<()> {
        loop {
            let length = reader.read_u32_le().await? as usize;
            if length == 0 {
                resize(master.as_raw_fd(), &read_size(reader).await?)?;
                continue;
            }
            if length > MAX_INPUT {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "input too large",
                ));
            }
            let mut data = vec![0; length];
            reader.read_exact(&mut data).await?;
            let mut start = 0;
            while start < length {
                let mut ready = master.writable().await?;
                match ready.try_io(|fd| fd.get_ref().write(&data[start..])) {
                    Ok(Ok(0)) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(Ok(n)) => start += n,
                    Ok(Err(error)) => return Err(error),
                    Err(_) => {}
                }
            }
        }
    }

    async fn output(
        writer: &mut (impl AsyncWriteExt + Unpin),
        master: &AsyncFd<File>,
    ) -> io::Result<()> {
        let mut data = [0; 16 * 1024];
        loop {
            let mut ready = master.readable().await?;
            let n = match ready.try_io(|fd| fd.get_ref().read(&mut data)) {
                Ok(Ok(n)) => n,
                // On Linux the master reports EIO when the slave closes.
                Ok(Err(error)) if error.raw_os_error() == Some(5) => return Ok(()),
                Ok(Err(error)) => return Err(error),
                Err(_) => continue,
            };
            if n == 0 {
                return Ok(());
            }
            writer.write_all(&data[..n]).await?;
        }
    }

    // Only systemd supplies this socket and home. Refuse root even when
    // accidentally invoked by an administrator. The service's private
    // state directory is inaccessible in the broker's mount namespace.
    pub async fn serve() -> io::Result<()> {
        // SAFETY: geteuid has no arguments or side effects.
        if unsafe { geteuid() } == 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "host terminal must not run as root",
            ));
        }
        let socket = StdStream::from(std::io::stdin().as_fd().try_clone_to_owned()?);
        socket.peer_addr()?;
        socket.set_nonblocking(true)?;
        let mut socket = UnixStream::from_std(socket)?;
        // The first input must be a resize. A stalled or incompatible client
        // does not start a shell or hold a service instance indefinitely.
        let size = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            if socket.read_u32_le().await? != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected terminal size",
                ));
            }
            read_size(&mut socket).await
        })
        .await
        .map_err(io::Error::other)??;
        let (master, slave) = pty(&size)?;
        let home = "/var/lib/lan-c0d3r-host";
        let mut command = Command::new("/bin/sh");
        command
            .arg("-i")
            .current_dir(home)
            .env_clear()
            .env("HOME", home)
            .env("USER", "lan-c0d3r-host")
            .env("LOGNAME", "lan-c0d3r-host")
            .env("LANG", "C.UTF-8")
            .env("SHELL", "/bin/sh")
            .env("TERM", "xterm-256color")
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // SAFETY: only async-signal-safe syscalls between fork and exec.
        // std sets up stdin on the slave before this hook; setsid + TIOCSCTTY
        // make it the controlling terminal for job control and SIGWINCH.
        unsafe {
            command.pre_exec(|| {
                result(setsid())?;
                result(ioctl(0, TIOCSCTTY, 0 as c_int))?;
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let result = async {
            socket.write_u8(READY).await?;
            let (mut read, mut write) = socket.split();
            tokio::select! {
                result = input(&mut read, &master) => result,
                result = output(&mut write, &master) => result,
            }
        }
        .await;
        // The service unit's KillMode=control-group also terminates background
        // descendants when the broker ends, including on disconnect.
        drop(master);
        let _ = child.kill();
        let _ = child.wait();
        if result.as_ref().is_err_and(|e| {
            matches!(
                e.kind(),
                io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
            )
        }) {
            return Ok(());
        }
        result
    }
}

#[cfg(target_os = "linux")]
pub use linux::serve;

#[cfg(not(target_os = "linux"))]
pub async fn serve() -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "local host terminals require Linux",
    ))
}
