# Preparing machines for lan-coders

lan-coders is agentless: it installs nothing on the machines it manages. Each machine
needs a few settings, done once by hand, so that the gateway can wake it and reach it
over SSH. This guide covers the network, the Mac minis (macOS 26) and the Intel N100
mini PCs (Linux).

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

This is the user you give lan-coders as the machine's SSH user.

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

3. **Sleep from lan-coders.** The Sleep button runs `pmset sleepnow` as the machine's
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
   Keep password authentication on in the SSH server for this. lan-coders never asks
   for or stores that password; unlocking is up to you.

### Sleep proxies

If an Apple TV or a HomePod is on the network, it can act as a *Bonjour Sleep Proxy*:
it answers for a sleeping Mac, and a connection to the Mac's SSH port wakes it up.
lan-coders checks a machine's SSH port only while its web UI is open, and for three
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
   on. Then wake it from lan-coders.

5. **Optional: let lan-coders suspend it.** The Sleep button runs
   `sudo -n /usr/bin/systemctl suspend` as the machine's user, which works only if
   sudoers allows exactly that command without a password. lan-coders never changes
   sudoers itself. As your admin user:

   ```bash
   sudo visudo -f /etc/sudoers.d/lan-coders
   ```

   with this one line (`coder` being the machine's user):

   ```text
   coder ALL=(root) NOPASSWD: /usr/bin/systemctl suspend
   ```

   Then select "Test and detect again" in lan-coders: the Sleep button turns on. Before
   relying on it, check that the machine wakes from suspend with a magic packet: some
   boards only support a light suspend (`cat /sys/power/mem_sleep` shows `[s2idle]`)
   that the network card does not wake from. Shutting down and waking still works.

## Adding a machine to lan-coders

Give it a name, its address, the dedicated SSH user and, if SSH listens elsewhere, the
port. The MAC address can wait: once the machine is up, select "Check now" and the UI
offers the MAC address the gateway sees for it. Use the wired card's address, the one
the magic packet is for.

By default the magic packet goes to the broadcast address of the machine's subnet and
to `255.255.255.255`, on UDP port 9. If a machine does not wake, try its subnet's
broadcast address (such as `192.168.1.255`) under "Wake-on-LAN delivery".

### Setting up SSH access

lan-coders gets into a machine with an SSH key of its own, one per machine, made when
the machine is added. Its private half never leaves the gateway. Select "Set up SSH" on
the machine and follow the three steps:

1. **Add lan-coders' key.** Copy the command and run it on the machine, logged in as
   the machine's user (in Terminal on macOS). It adds one line to
   `~/.ssh/authorized_keys`, creating the file with private permissions if needed, and
   does nothing if the line is already there. The line looks like this:

   ```text
   from="192.168.1.2",restrict,pty ssh-ed25519 AAAA… lan-coders:3f9a1c0b7d2e:1
   ```

   `from=` makes the key useless from anywhere but the gateway's address, and
   `restrict,pty` allows commands and a terminal but no forwarding. The comment at the
   end marks the line as this gateway's, for this machine: lan-coders edits only lines
   with its own comment or key, never yours.

2. **Check the machine's host key.** Select "Fetch the host key", then run this on the
   machine:

   ```bash
   ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
   ```

   If the `SHA256:…` it prints is the one lan-coders shows, pin it. From then on
   lan-coders refuses any other host key from that address. The machine needs an
   ed25519 host key; macOS and current Linux distributions make one when SSH is turned
   on.

3. **Test the connection.** lan-coders logs in and runs a read-only script that reports
   the operating system, the architecture, and where tmux, Colima, Docker, Claude Code,
   the Antigravity CLI and Homebrew are. A non-interactive SSH session does not read
   `~/.zprofile`, so Homebrew's tools are not on its `PATH`: the script looks in
   `/opt/homebrew/bin`, `/usr/local/bin` and `~/.local/bin`, and in the `PATH` the
   user's login shell sets up. Run it again after installing something.

Later:

- **Replace the key** makes a new key, adds its line using the current key, checks that
  the new key works, and only then removes the old line. Only the new line is left.
- **Reset the key** is for a key that no longer works, such as after the gateway's
  address changed (the old line's `from=` no longer matches). It makes a new key whose
  line you add by hand, as in step 1; once it works, lan-coders removes the stale line.
- **A changed host key** blocks the machine: lan-coders shows the new fingerprint and
  connects to nothing until you check it on the machine and pin it again. Expect it
  after reinstalling the machine; otherwise, find out why first.
- **Deleting a machine** also removes lan-coders' line from it, when the machine is
  reachable. If it is not, the UI asks before deleting it anyway; the line then stays on
  the machine until you remove it (it ends in `lan-coders:…:<machine id>`). Without the
  gateway's key, the line is useless.

### Terminal sessions

With SSH set up and tmux found, select "Sessions" on the machine. Each session is a
tmux session of the machine's user, running that user's login shell. "Start and open"
starts one and opens it in a terminal tab in the browser; "Open" attaches to one that
is already there. Session names are letters, digits, `_` and `-`, starting with a
letter or digit.

- Each open terminal is a tab in the bar at the top, next to "Machines". A terminal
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
- lan-coders can only list, open and kill sessions whose names it would make itself.
  Sessions you start by hand with other names keep working, but do not show up.

### What the status check does

To tell whether a machine is up, the gateway opens a TCP connection to its SSH port,
reads the server's identification line, sends its own and closes. Nothing logs in. The
SSH server logs a closed connection from the gateway; if you run fail2ban with an
aggressive filter, add the gateway's address to `ignoreip`.

The statuses: **online** (an SSH server answered), **no SSH** (the machine answered, but
no SSH server did: still booting, or SSH is off), **offline** (no answer: asleep, off
or unreachable), **unknown host** (the name does not resolve) and **waking…** (a wake
was sent and the machine is not online yet).

## Trying it on the gateway

Until access control lands (milestone M5), lan-coders only listens on loopback. Run it
on the Pi:

```bash
./lan-coders
```

It keeps its database in `~/.local/share/lan-coders` (`--data-dir` to change it). From
your computer:

```bash
ssh -L 8080:127.0.0.1:8080 pi@192.168.1.2
```

Then open <http://localhost:8080> on your computer. Requests that change anything must
come from the page itself: the server refuses them from other origins.
