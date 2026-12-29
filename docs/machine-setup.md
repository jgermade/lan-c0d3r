# Preparing machines for lan-c0d3r

lan-c0d3r is agentless: it runs no daemon on the machines it manages, and installs
nothing on them but tmux, with the machine's own Homebrew, when you ask (see
[Installing tmux](#installing-tmux)). Each machine
needs a few settings, done once by hand, so that the gateway can wake it and reach it
over SSH. The gateway itself always runs on Linux. Its **Host overview → Terminal** uses a
local, isolated shell, so the gateway does not need to be registered or run SSH.
Choose the instructions for
an individual target's operating system:

- [macOS (Mac mini)](#mac-mini-macos-26)
- [Linux (Intel N100 mini PC)](#intel-n100-mini-pc-linux)
- [Windows 11 (experimental)](#windows-11-experimental)

Later milestones add to it: container runtimes in M4 and M7.

## The network

- **Reserve an address for every machine and for the gateway** in the router's DHCP
  settings, and register machines by IP address. Addresses that change break both SSH
  and Wake-on-LAN.
- **Use IP addresses, not `.local` names.** The gateway runs a static binary that does
  not do multicast DNS, so `mac-mini.local` does not resolve there. A name the router's
  DNS serves (such as `mac-mini.lan`) works, but an address is one thing less to fail.
- **Wire the machines.** Wake-on-LAN is dependable over Ethernet only: waking over
  Wi-Fi depends on the model and the access point, and an N100 that is shut down has
  no Wi-Fi up at all.
- **The gateway may be on Wi-Fi** (the Pi Zero 2 W has nothing else), as long as the
  router forwards broadcasts between Wi-Fi and Ethernet, which home routers do by
  default. Do not put the gateway on a guest network, and turn off "AP isolation" or
  "client isolation" for its network: both stop it from reaching the machines.

## A dedicated user on each machine

Agents run as a user of their own, without admin rights, so that what runs in it cannot
change the rest of the machine.

- **macOS**: System Settings › Users & Groups › Add User, as a *Standard* user (for
  example `coder`).
- **Linux**: `sudo adduser coder`, and do not add it to the `sudo` group.
- **Windows**: Settings › Accounts › Other users › Add account. Choose a local
  account ("I don't have this person's sign-in information", then "Add a user
  without a Microsoft account"); keep its account type Standard User, for example
  `coder`, and sign into it once to create its profile.

This is the user you give lan-c0d3r as the machine's SSH user.

## Mac mini (macOS 26)

A Mac mini wakes from **sleep** with a magic packet, but not from shutdown. Let it sleep;
never shut it down.

1. **Wake for network access** and **start up after a power failure**. In System
   Settings › Energy, turn on "Wake for network access" and "Start up automatically
   after a power failure". The same from Terminal:

   ```bash
   sudo pmset -a womp 1
   ```

   ```bash
   sudo pmset -a autorestart 1
   ```

   Check that `pmset -g` lists `womp 1` and `autorestart 1`.

2. **Remote Login.** System Settings › General › Sharing › Remote Login: turn it on and,
   under "Allow access for", choose "Only these users" and add the dedicated user (and
   your own admin user, see FileVault below).

3. **Sleep from lan-c0d3r.** The Sleep button runs `pmset sleepnow` as the machine's
   user, over SSH. That a Standard user may do this over SSH is still to be confirmed
   on a Mac mini; if it may not, the UI shows the error.

4. **tmux**, for terminal sessions. As your admin user, with
   [Homebrew](https://brew.sh):

   ```bash
   brew install tmux
   ```

   Homebrew's tools are usable by every user of the Mac, the dedicated one included.

5. **FileVault.** With FileVault on, a Mac that restarts (a power cut, an update) waits
   at the unlock screen, and nothing runs until someone unlocks it. macOS 26 can unlock
   it over SSH: connect as a FileVault-enabled user and enter that user's password.
   Keep password authentication on in the SSH server for this. Automatic setup is not FileVault unlocking; do not enter your FileVault administrator password into it. Unlocking is up to you.

### Sleep proxies

If an Apple TV or a HomePod is on the network, it can act as a *Bonjour Sleep Proxy*:
it answers for a sleeping Mac, and a connection to the Mac's SSH port wakes it up.
lan-c0d3r checks a machine's SSH port only while its web UI is open, and for three
minutes after a wake, so an idle gateway leaves sleeping Macs alone; but with a sleep
proxy around, opening the UI can wake them. When a proxy answers for a Mac, the UI warns
that the gateway sees another MAC address at the Mac's address.

## Intel N100 mini PC (Linux)

An N100 wakes from **shutdown** with a magic packet, if the firmware keeps the network
card powered and the operating system arms it before shutting down.

1. **Firmware (BIOS/UEFI) settings.** Names vary by board:
   - turn on Wake-on-LAN ("Wake on LAN", "Power On By PCI-E", "Resume by LAN");
   - turn off **ErP** (or EuP): it cuts standby power, network card included;
   - turn on Intel virtualization (VT-x), which the container runtimes need later;
   - optionally, set "Restore on AC power loss" to "Power On".

2. **SSH server and tools** (tmux, for terminal sessions).

   ```bash
   sudo apt install openssh-server ethtool tmux
   ```

   ```bash
   sudo systemctl enable --now ssh
   ```

3. **Arm Wake-on-LAN, persistently.** Find the wired interface with `ip link` (such as
   `enp1s0`), and check what it supports:

   ```bash
   sudo ethtool enp1s0
   ```

   "Supports Wake-on" must include `g` (magic packet). `sudo ethtool -s enp1s0 wol g`
   turns it on until the next boot; make it stick with whichever tool manages the
   network:

   - **NetworkManager** (desktop installs): find the connection with `nmcli connection
     show`, then:

     ```bash
     sudo nmcli connection modify "Wired connection 1" 802-3-ethernet.wake-on-lan magic
     ```

   - **Netplan** (Ubuntu Server): add `wakeonlan: true` to the interface in
     `/etc/netplan/*.yaml`, then `sudo netplan apply`.

   - **systemd-networkd** or none of the above: a `.link` file, such as
     `/etc/systemd/network/50-wake-on-lan.link`, with the card's MAC address. It
     replaces the default link settings for that card, so it repeats them:

     ```ini
     [Match]
     MACAddress=aa:bb:cc:dd:ee:ff

     [Link]
     NamePolicy=keep kernel database onboard slot path
     MACAddressPolicy=persistent
     WakeOnLan=magic
     ```

   After a reboot, `sudo ethtool enp1s0` must show `Wake-on: g`.

4. **Test it.** Shut down with `sudo poweroff`; the network port's lights should stay
   on. Then wake it from lan-c0d3r.

5. **Optional: let lan-c0d3r suspend it.** The Sleep button runs
   `sudo -n /usr/bin/systemctl suspend` as the machine's user, which works only if
   sudoers allows exactly that command without a password. lan-c0d3r never changes
   sudoers itself. As your admin user:

   ```bash
   sudo visudo -f /etc/sudoers.d/lan-c0d3r
   ```

   with this one line (`coder` being the machine's user):

   ```text
   coder ALL=(root) NOPASSWD: /usr/bin/systemctl suspend
   ```

   Then select "Test and detect again" in lan-c0d3r: the Sleep button turns on. Before
   relying on it, check that the machine wakes from suspend with a magic packet: some
   boards only support a light suspend (`cat /sys/power/mem_sleep` shows `[s2idle]`)
   that the network card does not wake from. Shutting down and waking still works.

## Windows 11 (experimental)

Windows is a native SSH target, not a gateway. Microsoft OpenSSH Server, its SFTP
subsystem and Windows PowerShell are required. Leave the SSH server's default
command shell at the stock Windows command shell (`cmd.exe`). Direct sessions
need neither WSL, tmux nor an extra lan-c0d3r helper.

1. **Enable OpenSSH Server.** On the PC, run PowerShell as an administrator (only
   for this installation, not for the SSH sessions):

   ```powershell
   Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0
   Start-Service sshd
   Set-Service -Name sshd -StartupType Automatic
   Get-NetFirewallRule -Name OpenSSH-Server-In-TCP
   ```

   If OpenSSH Server is already installed, skip the first command. Check that the
   firewall rule is enabled and allows TCP port 22 from the gateway on your LAN.
   Do not forward this port on your router. See the [Microsoft OpenSSH Server
   guide](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_install_firstuse)
   if installation or the firewall check fails.

2. **Register the PC in lan-c0d3r.** Find its LAN IPv4 address with `ipconfig`.
   Use that address, a name for the machine, SSH port `22`, and the local
   non-administrator username from [A dedicated user on each machine](#a-dedicated-user-on-each-machine).
   Open **Set up SSH**; select **Windows OpenSSH** if it is not already selected.
   Follow host-key verification in step 3 before entering a password or testing the key.

3. **Verify and pin the PC's host key.** Select **Fetch host key** in the SSH
   panel. In PowerShell on the PC (not in an unverified remote session), run:

   ```powershell
   ssh-keygen.exe -lf "$env:ProgramData\ssh\ssh_host_ed25519_key.pub"
   ```

   If `ssh-keygen.exe` is missing, install the OpenSSH Client optional feature.
   If the `SHA256:…` fingerprint matches exactly, select **It matches — pin it**.


4. **Authorize the gateway's key.** Choose **Automatic setup** and supply the dedicated account password and a fresh lan-c0d3r authenticator code. It installs the restricted key once and verifies a key-only connection. No elevated accounts or sshd changes. If password authentication is unavailable, choose **Manual setup** and copy the restricted line. Switch to the dedicated Windows user.
   Open PowerShell without administrator permissions and create its SSH directory:

   ```powershell
   New-Item -ItemType Directory -Force "$env:USERPROFILE\.ssh"
   notepad "$env:USERPROFILE\.ssh\authorized_keys"
   ```

   Append the copied line on its own line (if Notepad asks to create the file,
   say yes). Preserve existing keys and every restriction on the new line.
   Save the file as UTF-8 without a BOM and without a `.txt` extension.
   Keep the file private to the dedicated account (plus the system and administrators);
   do not grant other users write access or use the shared administrators key file.
   See [Microsoft's key-based authentication guide](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_keymanagement)
   for Windows-specific key-file permissions.

   Select **Test connection** (or **Test & detect again**) after manual setup. **Check now** updates discovery later.

5. **Open a session.** Use **Open direct** on a detected shell or agent card.
   Install and configure any CLI manually on the PC as the SSH user and ensure it
   is on that user's PATH. Direct sessions run on the Windows host, outside
   containers, and end when the connection closes. For a manually started,
   reconnectable console, see the [optional Windows session helper](windows.md#optional-persistence).
   Use **Install session helper** to install the signed optional executable as the Windows user. The gateway never starts it automatically.

**Other Windows limitations:** key rotation and removal are manual. **Files** can
browse the user's home read-only via SFTP, but writable session workspaces are
currently available only on tmux targets. A remote screen needs a compatible VNC
server reachable at `127.0.0.1:5900` on the PC; RDP is detected only. Wake-on-LAN
depends on the firmware and wired network adapter, so test waking from the chosen
power state before relying on it. If it is unavailable, the setup works with
manual power as well.

## Adding a machine to lan-c0d3r

Give it a name, its address, the dedicated SSH user and, if SSH listens elsewhere, the
port. The MAC address can wait: once the machine is up, select "Check now" and the UI
offers the MAC address the gateway sees for it. Use the wired card's address, the one
the magic packet is for.

By default the magic packet goes to the broadcast address of the machine's subnet and
to `255.255.255.255`, on UDP port 9. If a machine does not wake, try its subnet's
broadcast address (such as `192.168.1.255`) under "Wake-on-LAN delivery".

### Setting up SSH access

These steps are for macOS and Linux. For Windows, follow the
[Windows-specific SSH instructions](#windows-11-experimental), including the Windows host-key path and standard-account restriction.

lan-c0d3r gets into a machine with an SSH key of its own, one per machine, made when
the machine is added. Its private half never leaves the gateway. Select "Set up SSH" on
the machine and follow the three steps:

1. **Check the machine's host key.** Select "Fetch the host key", then run this on the
   machine:

   ```bash
   ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
   ```

   If the `SHA256:…` it prints is the one lan-c0d3r shows, pin it. From then on
   lan-c0d3r refuses any other host key from that address. The machine needs an
   ed25519 host key; macOS and current Linux distributions make one when SSH is turned
   on.

2. **Choose automatic or manual setup.** With the verified host key pinned,
   use **Automatic setup** with the registered account password and a fresh
   lan-c0d3r authenticator code. The gateway installs the restricted key and
   verifies a key-only connection. It never saves or logs the password,
   retries it automatically, uses sudo or changes sshd. Use only a trusted
   HTTPS gateway or tunnel proxy. If password authentication is disabled or
   requires additional factors, use **Manual setup**.

   **Manual setup.** Copy the command and run it on the machine, logged in as
   the machine's user (in Terminal on macOS). It adds one line to
   `~/.ssh/authorized_keys`, creating the file with private permissions if needed, and
   does nothing if the line is already there. The line looks like this:

   ```text
   from="192.168.1.2",restrict,pty,port-forwarding,permitopen="127.0.0.1:5900" ssh-ed25519 AAAA… lan-c0d3r:3f9a1c0b7d2e:1
   ```

   `from=` makes the key useless from anywhere but the gateway's address, and
   the remaining options permit a terminal and forwarding only to the local VNC
   server at `127.0.0.1:5900`. The comment at the
   end marks the line as this gateway's, for this machine: lan-c0d3r edits only lines
   with its own comment or key, never yours.

3. **Test the connection.** lan-c0d3r logs in and runs a read-only script that reports
the operating system, the architecture, and where tmux, Colima, Docker, Claude Code,
the Antigravity CLI, Codex CLI, OpenCode, GitHub Copilot CLI and Homebrew are. A non-interactive SSH session does not read
   `~/.zprofile`, so Homebrew's tools are not on its `PATH`: the script looks in
   `/opt/homebrew/bin`, `/usr/local/bin` and `~/.local/bin`, and in the `PATH` the
   user's login shell sets up. Run it again after installing something: "Check now" on
   the machine's card does too, once SSH is set up and the machine answers.

Later:

- **Replace the key** makes a new key, adds its line using the current key, checks that
  the new key works, and only then removes the old line. Only the new line is left.
- **Reset the key** is for a key that no longer works, such as after the gateway's
  address changed (the old line's `from=` no longer matches). It makes a new key whose
  line you add in step 2; once it works, lan-c0d3r removes the stale line.
- **A changed host key** blocks the machine: lan-c0d3r shows the new fingerprint and
  connects to nothing until you check it on the machine and pin it again. Expect it
  after reinstalling the machine; otherwise, find out why first.
- **Deleting a machine** also removes lan-c0d3r' line from it, when the machine is
  reachable. If it is not, the UI asks before deleting it anyway; the line then stays on
  the machine until you remove it (it ends in `lan-c0d3r:…:<machine id>`). Without the
  gateway's key, the line is useless.


On Unix, the detected login shell is shown in capabilities. Bash, Zsh, Fish and common POSIX shells keep their interactive behavior; fixed management scripts execute via /bin/sh. Fish login PATH is joined as a colon-separated list.

### Installing tmux

Persistent macOS and Linux sessions need tmux. Windows direct sessions do not. When detection finds no tmux, the machine's card says so:

- **With Homebrew on the machine** (macOS, or [Homebrew on Linux](https://docs.brew.sh/Homebrew-on-Linux)),
  "Install tmux with Homebrew" runs `brew install tmux` over SSH, as the machine's SSH
  user, and then tests the connection again. It takes up to a few minutes. Homebrew
  installs only as the user that owns it: with a dedicated user and Homebrew owned by
  your admin user, it fails, and you run `brew install tmux` as the admin user
  instead.
- **Without Homebrew**, the card shows the command to run as an administrator, such as
  `sudo apt install tmux` on Ubuntu or Debian, then "test again". lan-c0d3r never uses
  sudo, and never installs Homebrew itself.

Detection finds Homebrew on Linux in `/home/linuxbrew/.linuxbrew` (its default place)
and `~/.linuxbrew`, even though its `brew shellenv` line in `~/.bashrc` does not apply
to SSH commands.

### Terminal sessions

For native Windows sessions, see [Windows 11](#windows-11-experimental). On macOS
and Linux, with SSH set up and tmux found, select "Sessions" on the machine. Each session is a
tmux session of the machine's user, running that user's login shell (or an agent: see
[Agent sessions](#agent-sessions)). "Start and open"
starts one and opens it in a terminal tab in the browser; "Open" attaches to one that
is already there. Session names are letters, digits, `_` and `-`, starting with a
letter or digit.

- Each open terminal is a tab in the bar at the top, next to "Machines" and "Profiles". A terminal
  stays attached while another tab is in front; closing its tab (×) detaches it. The
  dot on a tab is green when attached, amber while connecting, grey when not attached,
  and red when the session ended or the terminal failed. The tabs come back when you
  reload the page (they are kept per browser tab); a tab that is not in front attaches
  when you first bring it forward.
- A session goes on when you close its tab, the browser, or lose the connection: open
  it again and it is as you left it. If the connection drops, the terminal reconnects
  by itself.
- Several browsers can be attached to one session at once; they see and type into the
  same screen. The window takes the size of the one that typed last.
- In the terminal, **Ctrl-b d** detaches (tmux's own key); "Kill" in the sessions list
  ends a session and everything running in it.
- Sessions live in the machine's memory: they survive sleep, not a restart or a
  shutdown (an N100 woken from shutdown has none).
- lan-c0d3r can only list, open and kill sessions whose names it would make itself.
  Sessions you start by hand with other names keep working, but do not show up.

### Agent sessions

A session can run an agent instead of the login shell: in "Sessions", pick it under
"Run". What it runs comes from a **profile** (the "Profiles" tab). Five are built in:

- **Claude Code**: `claude --remote-control "<session> on <machine>"`. The session shows
  up under that name in the Claude app and at claude.ai/code, and you can also work in
  it from the browser terminal.
- **Antigravity CLI**: `agy --remote-control`.
- **Codex CLI**: `codex`. It stays interactive in the browser terminal and can be
  reattached through its tmux session.
- **OpenCode**: `opencode`. Its interactive TUI runs in the selected project folder;
  reconnect to the tmux session to continue. See [OpenCode setup](opencode.md).
- **GitHub Copilot CLI**: `copilot`. Its interactive TUI runs in the selected project
  folder; reconnect to the tmux session to continue. See [Copilot setup](copilot.md).

Agents run on the machine itself, as its dedicated user, in the folder you choose (the
profile's, `~` by default). Containers come in a later milestone.

1. **Install the agent as the machine's user**, following its own documentation (the
   sign-in is per user, so install and sign in as the dedicated user, not your admin
   user). Then select "Test and detect again" in lan-c0d3r: the machine lists Claude
   Code, Antigravity CLI, Codex CLI, OpenCode or GitHub Copilot CLI once detection finds them, in the login
   shell's `PATH` or in the usual places (`~/.local/bin`, `~/.opencode/bin`, Homebrew). Until then, the profile shows as
   "not installed" and cannot start.
2. **Sign in the first time, from the web terminal.** Start the session: the agent asks
   you to sign in and shows a link. The terminal does not open links: select **Links**
   in the bar, at the top right, to open or copy the links on the terminal's screen.
   Sign in in the browser, then paste the code it gives you back into the terminal.
   Answer its first-run questions (theme, trusting the folder, Remote Control) in the
   terminal too. The sign-in stays on the machine; lan-c0d3r never stores it.
   - Claude Code's Remote Control needs a claude.ai subscription (Pro, Max, Team or
     Enterprise) sign-in, not an API key.
   - Antigravity CLI signs in with a Google account; on a Workspace account, its admin
     has to allow Remote Control.
   - Codex CLI asks to sign in on its first run; complete that flow as the machine's
     dedicated user. Its credentials remain on that machine.
   - OpenCode: type `/connect` to configure your chosen model provider. Keep its credentials
     on the machine, not in lan-c0d3r profile environment fields.
   - GitHub Copilot CLI: type `/login`, open the link and enter the one-time code. It needs
     a GitHub account with access to Copilot.
3. **To go on with an earlier conversation**, select **Resume** when starting the session,
   in the folder it was in: Claude Code, Codex CLI and Copilot CLI list their past
   conversations in the terminal. Antigravity CLI and OpenCode have no option for that
   list: **Continue last** opens the last one. Do not open one that another session has open.
4. **When the agent exits**, its session stays, with the agent's last output and
   "Pane is dead" at the bottom. The sessions list shows "exited (status N)", and
   **Restart** runs it again in the same session. "Kill" ends the session.

Profiles:

- A built-in profile can be edited, and **Reset** puts it back as lan-c0d3r ships it.
  It cannot be deleted. Profiles you add can be deleted; their sessions keep running.
- A profile runs one program with its arguments, one per line, passed as they are: no
  shell reads them. `{session}` and `{machine}` stand for the session's and the
  machine's names. A program named `claude`, `agy`, `codex`, `opencode` or `copilot` runs where detection found it;
  another one is an absolute path, or a command the login shell finds.
- **Environment variables** are not for keys or tokens: the gateway stores them as they
  are, and the machine's process list shows them. Sign in on the machine instead.
- Sessions get `LANG` set to a UTF-8 locale the machine has (detection picks it), unless
  the profile sets `LANG` itself.

**Keeping the machine awake.** With "Keep the machine awake while it runs" on (the
default), the agent runs under `caffeinate -s` on macOS and under `systemd-inhibit` on
Linux, so the machine does not go to sleep while it works. The lock ends with the agent:
an exited agent no longer keeps the machine awake. The sessions panel says what the
machine allows:

- **macOS**: `caffeinate -s` holds off system sleep while on AC power, as a Mac mini
  always is. The display can still sleep.
- **Linux**: logind's polkit policy lets an SSH session hold off idle sleep, but not
  block sleep: a suspend asked for on the machine (or by its desktop) still happens.
  To let the dedicated user block sleep too, add a polkit rule as your admin user,
  on systems whose polkit reads JavaScript rules (polkit 0.106 or later, as on
  Ubuntu 24.04). Create `/etc/polkit-1/rules.d/50-lan-c0d3r.rules` (`coder` being
  the machine's user):

  ```js
  polkit.addRule(function (action, subject) {
    if (action.id === "org.freedesktop.login1.inhibit-block-sleep" && subject.user === "coder") {
      return polkit.Result.YES;
    }
  });
  ```

  polkit reads it at once. Then select "Test and detect again": the sessions panel says
  that systemd-inhibit keeps the machine awake.

Without a way to keep it awake, or with the option off, the machine may sleep while
the agent works: on wake, the session is still there, and the agent goes on (or
reconnects) as it would after any sleep.

### What the status check does

To tell whether a machine is up, the gateway opens a TCP connection to its SSH port,
reads the server's identification line, sends its own and closes. Nothing logs in. The
SSH server logs a closed connection from the gateway; if you run fail2ban with an
aggressive filter, add the gateway's address to `ignoreip`.

The statuses: **online** (an SSH server answered), **no SSH** (the machine answered, but
no SSH server did: still booting, or SSH is off), **offline** (no answer: asleep, off
or unreachable), **unknown host** (the name does not resolve) and **waking…** (a wake
was sent and the machine is not online yet).

## Installing lan-c0d3r on the gateway

The gateway runs Linux with systemd. The Pi Zero 2 W can use Raspberry Pi OS Lite
with a 32-bit or 64-bit kernel. The ARM32 build requires ARMv6 or later with
hardware floating point (armhf). Run the following as a user with sudo access.

```bash
curl -fsSL https://jgermade.github.io/lan-c0d3r/setup.sh | sh
```

(`wget -qO- https://jgermade.github.io/lan-c0d3r/setup.sh | sh` where curl is
missing.) The script:

- downloads the latest release for the gateway (arm32, arm64 or x86-64) from GitHub, checks
  it against the release's `SHA256SUMS`, and runs it once before it replaces anything;
- creates the user `lan-c0d3r`, and installs `/usr/local/bin/lan-c0d3r` as the
  systemd service `lan-c0d3r`: started at boot and restarted if it fails, without
  privileges, able to write only to its data directory;
- keeps the data (the database, the keys, the certificate) in `/var/lib/lan-c0d3r`,
  and the options in `/etc/default/lan-c0d3r`;
- starts it, and prints the link to the first-run setup.

lan-c0d3r listens on the LAN over HTTPS, on port 8443, and asks every browser for a
code from an authenticator app. It answers to its hostname, `<hostname>.local` and any
of its addresses. To change the port, or to add names, at install:

```bash
curl -fsSL https://jgermade.github.io/lan-c0d3r/setup.sh | sh -s -- --port 9443 --name gate.home
```

Later, edit `/etc/default/lan-c0d3r`, then `sudo systemctl restart lan-c0d3r`. A new
name makes a new certificate, with a new fingerprint to compare. A pre-release
installs with `--version`, such as `sh -s -- --version 0.2.0`.

### First run

The installer prints a link such as `https://pi.local:8443/#/setup/…` and the
certificate's SHA-256 fingerprint. Open the link in the browser of a device on the LAN:

1. The browser warns that the certificate is not trusted: the gateway made it itself.
   Open the certificate's details, check that its SHA-256 fingerprint is the one the
   installer printed, and only then go on.
2. Add the secret to an authenticator app (scan the QR code, or tap "Add it to the
   app" on the phone that has the app), and enter the code it shows. That browser is
   now signed in.

The link works once, in one browser. A new one, which replaces it:

```bash
sudo -u lan-c0d3r lan-c0d3r setup-url
```

Commands on the gateway run as the service's user, `lan-c0d3r`. Run as anyone else,
lan-c0d3r refuses, and prints the command to type instead.

### Other devices

Open `https://<hostname>.local:8443` on them, compare the fingerprint the same way, and
enter a code. The sign-in page shows the gateway's clock: the Pi has no battery-backed
clock, and codes only match once it has the right time from a time server.

The "Devices" tab lists the signed-in browsers. Signing one of them out takes a code.
Five wrong codes in a row, from any browser, stop all codes for 30 seconds, and each
further wrong code doubles the wait, up to an hour.

### Lost the authenticator

On the gateway:

```bash
sudo -u lan-c0d3r lan-c0d3r totp reset
```

It removes the secret, signs every device out and prints a new setup link. If the code
was off for the tunnel, it is back on.

### Updating and uninstalling

```bash
curl -fsSL https://jgermade.github.io/lan-c0d3r/setup.sh | sh -s -- update
```

It updates to the latest release and keeps the data and the options. It first stops
the service, and copies the database and the old binary to
`/var/lib/lan-c0d3r/before-update`: if the new version does not start, it puts them
back and starts the old one. With no command, on a gateway where lan-c0d3r is
installed, the script asks what to do.

```bash
curl -fsSL https://jgermade.github.io/lan-c0d3r/setup.sh | sh -s -- uninstall
```

It removes the service and the binary, and keeps the data and the options: installing
again picks them up. With `--purge` it also deletes them, and the user `lan-c0d3r`.
Before that, it offers to remove lan-c0d3r' line from each machine's
`authorized_keys`, over SSH: wake the machines first. It names the ones it could not
reach, with the end of their line, to remove by hand. The tunnel's key stays on the
tunnel server: remove it from the subdomain there.

The service's log is in the journal: `journalctl -u lan-c0d3r`. With
`LAN_C0D3R_LOG=debug` in `/etc/default/lan-c0d3r`, it logs every request.

### Without the installer

For development, or on a system without systemd, run the binary by hand:
`./lan-c0d3r` serves, with its data in `~/.local/share/lan-c0d3r` (`--data-dir`
changes it; `--listen` and `--name` as above). Then, in another terminal, with the same
options, `./lan-c0d3r setup-url` prints the setup link. Start lan-c0d3r first: when
it starts with a name its certificate does not have, it makes a new certificate, and a
fingerprint printed before no longer matches.

## Reaching lan-c0d3r from anywhere: the tunnel

lan-c0d3r can also answer on a subdomain of an
[intergate](https://github.com/jgermade/intergate) server, or of another sish-compatible
server. The gateway connects out to the server over SSH, with a key pair of its own, and
the server hands it the visitors of `https://<subdomain>.<domain>`: no port to open on
the router. The tunnel is set up in the "Tunnel" tab, from a browser on the LAN, and
each change takes a code.

The gateway must reach the server's SSH port, and, for intergate, its dashboard over
HTTPS. It checks the dashboard's certificate against the system's certificate store
(`/etc/ssl/certs`); Raspberry Pi OS has it, and `sudo apt install ca-certificates`
adds it where it is missing.

### With intergate

1. In the intergate dashboard, register a subdomain for lan-c0d3r, such as `coders`,
   and choose who may open it (see [Signing in over the tunnel](#signing-in-over-the-tunnel)).
2. In the "Tunnel" tab, choose intergate, type the dashboard's address, such as
   `https://gate.example.com`, and press "Look it up". lan-c0d3r asks the dashboard,
   over HTTPS, for its SSH server, its host key and the domain tunnels are on.
3. Type the subdomain and a code, and press "Save and connect".
4. The first try is refused: the server does not know lan-c0d3r' key yet. Copy the key
   the page shows, add it to the subdomain in the dashboard, and press "Retry now". The
   status turns to "Connected", with the tunnel's address.

### With another sish server

Choose "another sish server", type its SSH address (`host:port`) and press "Fetch its
host key". Compare the fingerprint shown with the one the server's operator gives you,
taken on the server itself, and tick "It matches" only if they are the same: lan-c0d3r
refuses any other host key from then on, so this comparison is what keeps something else
from passing for the server. Type the domain the server puts tunnels on and the
subdomain, save, and give lan-c0d3r' key to the operator to allow it.

### Signing in over the tunnel

Visitors through the tunnel sign in with a code, as on the LAN, and their browsers show
up in the "Devices" tab.

The code can be turned off for the tunnel ("Turn it off…", with a code) when the tunnel
server keeps strangers out itself: an intergate subdomain that is private, or only for
the dashboard's signed-in users. Never with a public subdomain: anyone with the address
would get in. The LAN always asks for a code.

While the code is off, lan-c0d3r checks that strangers do not get in: when the tunnel
connects and every 15 minutes, it requests a one-off address on the tunnel, without a
sign-in, and watches whether the request reaches it. When it does, every page shows a
warning, and the log has one, until the code is back on or the subdomain is closed
again. After changing the subdomain's access in the dashboard, "Check now" checks at
once.

### Keys and host keys

- A dropped connection comes back by itself, after 1 second at first and up to 30
  seconds between tries.
- "Make a new key", once the server accepts the current one, makes a second key: add it
  to the subdomain too, and press "Try the new key". lan-c0d3r moves to it only once the
  server accepts it; then remove the old one from the server.
- If the server shows a host key other than the one set up, lan-c0d3r stops connecting
  and shows both fingerprints. Servers that are rebuilt do that, but so does something
  else answering in the server's place: ask its operator before "Set it up again…".
- "Remove…" disconnects the tunnel. Its key stays, so setting it up again needs nothing
  new on the server. Removing it from a page opened through the tunnel cuts that page
  off; the LAN still works.


## Remote screen (VNC / noVNC)

lan-c0d3r can open a machine's desktop in a browser tab via noVNC. It bridges a
WebSocket to an SSH `direct-tcpip` channel targeting `127.0.0.1:5900` on the machine
only (`permitopen="127.0.0.1:5900"` in `authorized_keys`). VNC credentials are typed in
the browser and never stored.

> If a machine was enrolled before M11, open **Edit → SSH** and click **Replace key**
> so its `authorized_keys` line gains `port-forwarding,permitopen="127.0.0.1:5900"`.

### macOS (Screen Sharing)

1. System Settings › General › Sharing › turn on **Screen Sharing** and allow the user
   you want to sign in as.
2. In the info (`i`) dialog of Screen Sharing, you may optionally enable "VNC viewers
   may control screen with password" (useful when connecting from noVNC).
3. Restrict port `5900` in the macOS firewall if you do not want it exposed on the LAN
   (lan-c0d3r connects over SSH to `127.0.0.1:5900`).
4. For a headless Mac mini, plug in a **dummy HDMI adapter** so macOS exposes a full
   desktop resolution.
5. After a reboot with FileVault enabled, unlock the disk over SSH first; VNC starts
   only after macOS finishes booting.

### Linux (Ubuntu / N100)

Install and bind a VNC server to **`127.0.0.1:5900`** only (nothing new should listen
on the LAN interface):

- **GNOME (Ubuntu Desktop):** Settings › System › Remote Desktop › enable **Desktop
  Sharing** with a legacy VNC password (or `grdctl`), and bind/firewall port `5900` to
  loopback.
- **Wayland (wlroots):** `wayvnc 127.0.0.1 5900`.
- **X11:** `x11vnc -localhost -rfbport 5900 -usepw -forever`.

## Optional CI runners

A registered and SSH-verified machine can also run trusted private GitHub Actions
or GitLab CI, Gitea Actions or Forgejo Actions workflows. Enable it from the separate **Runners** section on the machine card.
GitHub container mode uses the official runner image and a local Docker context;
GitLab and Gitea use manually prepared official runner binaries with their Docker executors; Forgejo uses the official runner image in a Linux Docker context or a manually prepared Linux binary.
Native mode requires a dedicated non-administrator account and the official runner. See [CI runner setup and safety](ci-runners.md) for the token,
labels, isolation and drain behavior. This is separate from coding-agent sessions.
