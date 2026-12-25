# M15: lan-c0d3r protects its own tunnel (passkeys, with passgate)

Status: **approved** by the user on 2026-12-24, with the dependency, the changes to
`STACK.md` listed below and the proposed answers to the questions. Each change to an
invariant is written in `STACK.md` by the phase that implements it.

## Goal

The tunnel's subdomain can be *public* in intergate, because lan-c0d3r itself keeps
strangers out: over the tunnel, people sign in with a passkey checked by
[passgate](https://github.com/jgermade/passgate). The LAN keeps TOTP.

Not in scope: user accounts or roles, email codes, passwords, passkeys on the LAN, and
changes to how machines are reached.

## Why not just make it public today

TOTP already applies over the tunnel by default, so strangers would not get in. But:

- The limit on wrong codes is global (invariant 3). Anyone who can open the sign-in page
  can keep it locked, up to an hour at a time. Signed-in devices keep working, but nobody
  can sign in or confirm a sensitive change. Private access hides this today.
- A code can be phished or read out; a passkey only answers to its own address.
- The device cookie lives up to 30 days without use and is not bound to the device.

## What was checked

Read in the sources of passgate 0.3.0 and intergate 0.0.42, not tried together:

| Finding | Consequence |
| --- | --- |
| passgate works with axum 0.8, webauthn-rs 0.6 and rusqlite up to 0.40, the versions used here | It can share the build and the database, with prefixed tables. |
| Users belong to the application (`UserStore`), sign-up can be refused, and factors are chosen by configuration | One fixed user, `primary_factors = [Passkey]`; the project still has no accounts. |
| A `PassGate` has one origin, replaceable at run time (`reconfigure`) | It serves the tunnel only. |
| Browsers refuse WebAuthn on an IP address, and on a page whose certificate they do not trust | The LAN has to keep TOTP. It is also the way back in. |
| intergate drops a client's own `X-Forwarded-For` unless a trusted proxy sent it, then adds the address that connected to it | passgate reads the last address: it cannot be forged, but behind another proxy it is the proxy's, shared by everyone. Passkeys do not depend on that limit. |
| passgate's cookie is `SameSite=Lax`; invariant 5 asks for `Strict` | Add the option to passgate first (decision 3). |
| Pending passkey sign-ins are kept in memory by default | Strangers can start them: they need a cap on a gateway with 512 MB. |
| DBSC works only in some browsers (Chromium-based, with a hardware or system key store) | Elsewhere the session is a short cookie renewed by use. |

## Design

- **Access over the tunnel is one of three modes:** `passkey`, `totp` (default, as today)
  or `off` (the server protects it, as today). Changing it needs a fresh TOTP code.
- **`passkey` can only be turned on** once a passkey registered on the tunnel's own
  address has signed in successfully. From then on TOTP sign-in and the old device
  cookies are refused over the tunnel, so strangers cannot use up the attempts there.
- **Registering** a passkey needs a signed-in device and a fresh TOTP code, through the
  tunnel's address. Several can be registered, named and removed; the last one cannot be
  removed while the mode is `passkey`.
- **Sensitive changes keep asking for a TOTP code**, as today. Only signed-in devices can
  reach that check over the tunnel.
- **Sessions** come from passgate, bound to the device where the browser supports DBSC.
  They appear in Devices next to the others. Revoking one, or its expiry, closes its
  terminals and event streams, as invariant 5 requires.
- **A different tunnel address** makes its passkeys useless: the mode goes back to `totp`
  and the UI says so. It never goes to `off` by itself.
- **Recovery:** sign in on the LAN with TOTP. `lan-c0d3r totp reset` also deletes
  passkeys and tunnel sessions.
- **What strangers can see:** the sign-in page and its assets. `/api/health` stops
  telling them the version over the tunnel.
- passgate's `Mailer` is one that refuses to send: no email factor is enabled.

```mermaid
flowchart LR
    V["Browser, anywhere"] -->|HTTPS| G["intergate<br/>(public subdomain)"]
    G -->|SSH tunnel| T{"Tunnel mode"}
    T -->|passkey| P["passgate<br/>passkey, session, DBSC"]
    T -->|totp| O["TOTP and device cookie"]
    L["Browser on the LAN"] -->|HTTPS| O
    P --> A["API and terminals"]
    O --> A
```

## Phases

Each phase is its own pull request and leaves the gateway working and protected.

1. **Try it out** (done 2026-12-24: it costs about 7 % more binary and 1 MB of memory at
   rest). passgate in the build for the three targets, one fixed user, shared
   database. Measure the size of the binaries and the memory in use. Check the
   dependencies' licenses and advisories.
   *Done when* the numbers are in the record and a test signs in with a virtual
   authenticator. If it costs too much, stop here and extend the passkey code that
   already protects the host terminal instead, without DBSC.
2. **Passkeys and sessions, server side** (done 2026-12-24, without DBSC). Registration, sign-in, sessions in Devices,
   revocation, limits on pending sign-ins.
   *Done when* tests cover replay, wrong origin, expiry, revocation with an open
   terminal, and a flood of sign-in attempts.
3. **The mode, DBSC and the UI** (done 2026-12-24). Settings → Tunnel gets the three modes, Settings → Security
   the tunnel's passkeys, and the sign-in page a passkey button.
   *Done when* the whole path works in a browser against a real intergate built from
   source, terminals and uploads included.
4. **Make it public.** Release, then the user registers a passkey on each device, turns
   the mode on, checks LAN recovery, and only then makes the subdomain public.
   *Done when* a private window sees only the sign-in page, wrong codes sent through the
   tunnel lock nobody out, and signing in works from a phone outside the LAN.

Turning intergate's private access back on undoes phase 4 at any moment.

## Schedule

The days are slots, so that each phase can be reviewed and tried before the next; they
are not effort. The start depends on the approval.

```mermaid
gantt
    title M15 Tunnel passkeys (2026-12-24)
    dateFormat YYYY-MM-DD
    section Decide
    Approval of dependency and rules   :done, a1, 2026-12-24, 1d
    section Build
    1 Try passgate, measure            :done, b1, after a1, 1d
    2 Passkeys and sessions, server    :done, b2, after b1, 1d
    3 Mode, DBSC, UI                   :done, b3, after b2, 1d
    section Open up
    4 Release and checks on devices    :c1, after b3, 2d
    Subdomain made public              :milestone, c2, after c1, 0d
```

## Changes to `STACK.md` (approved)

- **Dependencies:** `passgate` (features `axum` and `sqlite`), with what it brings:
  argon2, aes-gcm, p256, rsa and others. Argon2 is compiled in but not used.
- **Invariant 1:** the tunnel is protected by passkey, by TOTP (default) or by the server.
- **Invariant 3:** in `passkey` mode the tunnel does not accept TOTP to sign in.
- **Invariant 5:** over the tunnel in `passkey` mode, the session is passgate's.
- **Invariant 6:** the self-check also runs in `passkey` mode, and warns if a request
  without a session gets past sign-in.
- **New:** passkeys are bound to the tunnel's address; registering, removing and changing
  the mode need a fresh TOTP code.

## Risks

| Risk | Mitigation |
| --- | --- |
| Locked out over the tunnel | The mode needs a passkey that has worked; the LAN keeps TOTP. |
| A flaw in passgate opens every machine | Pinned version, tests here for each invariant, mode off by default, private access one switch away. |
| The same person writes both projects, with no outside review | A security review of the whole path before phase 4. Done 2026-12-24: `RECORD/2026-12-24.tunnel-passkeys`. |
| A new device away from home has no passkey | Synced passkeys, or a phone's by QR code. Otherwise, register it later through a signed-in device. |
| Strangers load the gateway | Caps on pending sign-ins, connections and request sizes. intergate stays in front. |
| More sign-ins than today | Durations are configurable (decision 2). |

## Decisions (2026-12-24)

1. passgate is approved as a dependency, and so are the changes above.
2. A tunnel session lasts 24 hours without use and 7 days at most. Before, it was 30 days
   without use.
3. passgate gets an option for `SameSite=Strict` before phase 2, so invariant 5 keeps it.

## Settled in phase 3

- **DBSC keeps invariant 7 as it is.** Chromium 159 sends the page's own `Origin` when it
  binds a session and when it renews it: from the page, a typed address, a reload, a link
  or a request from a sibling subdomain, and a WebSocket. No exception is needed, and one
  is not made: without `Origin`, those requests are refused like any other.
- **Browsers without DBSC** are signed out after 10 minutes without the page open, because
  that is the longest passgate allows an unbound cookie. Since 2026-12-25 the user can
  choose 1, 12 or 24 hours in Settings → Security. Devices says which sessions are
  bound.
