# Third-party notices

RoLauncher is distributed under GPL-3.0-only. Launch-protocol and tracker behavior, private access-code parsing, log-watcher concepts, and OS singleton coordination were referenced from Roblox Account Manager by ic3w0lf22 and contributors:

- Repository: https://github.com/ic3w0lf22/Roblox-Account-Manager
- Reference revision: c2b13d146d5db609d499870145e8d2dff2506581
- License: GNU General Public License version 3
- This is a new Rust application and is not the original Account Manager.

Rust dependencies and versions are listed in Cargo.lock. Their source packages include individual license notices. Important components include Rust/Tokio/Axum/Reqwest (MIT/Apache-2.0 ecosystem licenses), windows/windows-sys and WebView2 bindings (MIT or Apache-2.0 as specified by each package), and ring's component licenses.

The locked [ring 0.17.14 crate](https://static.crates.io/crates/ring/ring-0.17.14.crate) includes the fiat-crypto notice at `third_party/fiat/LICENSE` and the once_cell notices at `src/polyfill/once_cell/LICENSE-APACHE` and `src/polyfill/once_cell/LICENSE-MIT`. Windows packages include unchanged copies in `licenses/ring-0.17.14/` and `desktop/licenses/ring-0.17.14/`. Use `cargo fetch --locked` from the corresponding source archive to obtain the locked dependency sources.

[Supplemental notices for the v3.0.0 and v3.0.1 Windows portable ZIPs](docs/WINDOWS-RING-0.17.14-NOTICE-SUPPLEMENT.md)

WebView2Loader.dll is Microsoft's WebView2 SDK loader, redistributed from webview2-com-sys. Microsoft WebView2 Runtime is a separate prerequisite for interactive sign-in. The SDK's accompanying license is included with the release package.

GNU builds may include GCC runtime and winpthreads DLLs. These carry their upstream GPL/LGPL licenses and applicable runtime exceptions, included with the release package. Source and license references: https://gcc.gnu.org/onlinedocs/libstdc++/manual/license.html and https://www.mingw-w64.org/.

The native Windows desktop UI uses Zed Industries' `gpui` and `gpui_windows` crates (Apache-2.0), pinned in `Cargo.toml` and `Cargo.lock`. Runtime dependency metadata and notice files are collected from `cargo metadata` into `licenses/` and `desktop/licenses/`. Microsoft Edge WebView2 (`WebView2Loader.dll`) is used only during interactive Roblox sign-in.

Distribute the complete Rust supervisor and GPUI desktop source, `Cargo.toml`, `Cargo.lock`, and third-party license notices with any binary redistribution under GPL-3.0. Do not redistribute build tool archives or unrelated personal credentials.

The Windows executable installer is built with Inno Setup by Jordan Russell and Martijn Laan (https://jrsoftware.org/). Its unchanged license and copyright notice are included in licenses/inno-setup.txt. Inno Setup is a separate build tool and retains its own license.

The Windows desktop app embeds unmodified Geist Sans static faces from Vercel's `geist` 1.9.2 package under the SIL Open Font License 1.1. The copyright and license are included in `licenses/geist-OFL.txt`.

Historical Linux previews bundled unmodified Inter 4.1 static faces by The Inter Project Authors, Copyright (c) 2016, under the SIL Open Font License 1.1. The historical license remains in `licenses/inter-OFL.txt`.
