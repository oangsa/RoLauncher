# Dependency inventory

The [machine inventory](dependency-inventory.json) records the locked Rust workspace, including the GPUI desktop. It identifies Windows x64 MSVC and GNU dependency exposure, license metadata, and notice hashes.

The complete Cargo lockfile also contains platform-conditional dependencies used by upstream crates. Entries without a Windows exposure are outside the resolved Windows build and runtime graphs. Runtime exposure reflects dependency resolution. Verify actual payloads and bundled notices separately.

## Reproduce

1. Install the pinned scanners with `python scripts/security-tools.py --directory .tools/security`.
2. Run `cargo fetch --locked` and create a `target` directory for the reports.
3. Capture the RustSec report and generate the inventory.

```powershell
python scripts/security.py audit --kind rust --tool .tools/security/cargo-audit.exe --database .tools/security/advisory-db > target/rust-audit.json
python scripts/security-inventory.py --rust-audit target/rust-audit.json --output target/dependency-inventory.json
python scripts/security.py audit --kind licenses --tool .tools/security/cargo-deny.exe
```

The [security workflow](../../.github/workflows/security.yml) runs the same graph, source, and license checks. An unavailable scanner or advisory feed leaves the evidence unverified.

The installer uses Inno Setup. Interactive sign-in uses the installed Microsoft Edge WebView2 runtime and bundled loader. Package license files cover the loader, installer, and Rust dependencies. Optional GNU builds also include applicable compiler runtime notices. See the [provenance and license register](PROVENANCE-AND-LICENSE-REGISTER.md) and [third-party notices](../../THIRD_PARTY_NOTICES.md).

The October 2026 [inventory report](https://github.com/oangsa/RoLauncher/blob/568934f/docs/security/DEPENDENCY-INVENTORY.md) and [machine inventory](https://github.com/oangsa/RoLauncher/blob/568934f/docs/security/dependency-inventory.json) remain available in Git history.
