# RoLauncher 3.0.0-dev.03afa6320a9f

**Roblox Bootstrapper & Account Manager.** Manage Roblox installations, save destinations, and rejoin disconnected sessions.
RoLauncher is a Windows-only application with a Rust and GPUI desktop and an isolated Rust supervisor. See the [architecture and build stack](docs/DEVELOPMENT.md#architecture).

## Download

[Download RoLauncher](https://github.com/oangsa/RoLauncher/releases/latest).
Choose **setup-x64.exe**, install, and open it from Start. A portable ZIP is available.

- Windows 10 (1809+) or Windows 11, x64.
- Browser sign-in requires [WebView2](https://developer.microsoft.com/en-us/microsoft-edge/webview2/).

## Get started

1. Add accounts through browser sign-in or cookie import.
2. Choose destinations and select accounts.
3. Press **Start**.

Keep cookies private; never include them in bug reports.

## Features

- Saved games, account groups, presets, and bulk edits.
- Automatic rejoin, fallback policies, activity Dashboard, and read-only Resource Monitor.
- Encrypted backups, optional Discord alerts, and bot commands (`/action`, `/status-register`, `/resources`, `/resources-register`).
- System/light/dark themes, tray controls, and **Download → Relaunch** updates.
- Optional beta updates under **Settings → Updates**.
- Allowlist-validated Roblox FastFlags, graphics presets, JSON import/export, and opt-in `ClientAppSettings.json` sync under **Settings → Roblox**.
- Native Roblox bootstrapper and client manager under **Settings → Roblox → Client**, with official package verification, automatic updates, and repair. Fresh profiles use Managed. Existing profiles retain their saved mode or use Official when no mode was saved. [Bootstrapper architecture](docs/BOOTSTRAPPER-ARCHITECTURE.md)

Release 1.7.6 restores 30-second reconnect grace so redirects can finish before recovery closes a client.
Persistent confirmed disconnects recover after grace; replacements wait for verified exit and retry backoff.
RAM-only hints cannot close clients. Smart cannot guarantee region or local latency. See [release notes](docs/RELEASE-1.7.6.md).

## Documentation

Unexpected launches or paused rejoin: **Support → Export report** includes recent decision logs.
Full rotating logs and troubleshooting steps: [Diagnostic logs](docs/DIAGNOSTICS.md).

[Upcoming 3.0.0 release](docs/RELEASE-3.0.0.md) · [User guide](docs/USAGE.md) · [API](docs/API.md) · [Development](docs/DEVELOPMENT.md) · [Changelog](CHANGELOG.md)

[Report bugs](https://github.com/oangsa/RoLauncher/issues) · [Validation and limits](docs/VALIDATION.md)

## License

[GPL-3.0-only](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)
