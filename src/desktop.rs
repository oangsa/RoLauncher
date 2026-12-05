//! The desktop is a separate process; the Rust supervisor retains account ownership.
use crate::engine::Engine;
use std::{io::Write, process::Command};

pub fn run(engine: Engine, _runtime: tokio::runtime::Handle, port: u16) -> Result<(), String> {
    let root = std::env::current_exe()
        .map_err(|_| "Cannot locate the application folder")?
        .parent()
        .ok_or("Cannot locate the application folder")?
        .to_path_buf();
    #[cfg(windows)]
    let shell = root.join("desktop").join("RoLauncher.Desktop.exe");
    #[cfg(target_os = "linux")]
    let shell = root.join("desktop").join("RoLauncher.Desktop");
    run_shell(engine, port, &shell)
}
fn run_shell(engine: Engine, port: u16, shell: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    if !shell.is_file() {
        return Err("Desktop files are missing. Extract the entire release package, or run the platform build script.".into());
    }
    let mut command = Command::new(shell);
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW: no console during startup.
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| "Unable to start the desktop shell")?;
    let bootstrap = zeroize::Zeroizing::new(
        serde_json::json!({
            "port": port, "token": engine.token(), "version": env!("CARGO_PKG_VERSION"),
            "parent_id": std::process::id(), "data_directory": engine.data_directory()
        })
        .to_string(),
    );
    let mut input = child
        .stdin
        .take()
        .ok_or("Cannot initialize desktop connection")?;
    if writeln!(input, "{}", bootstrap.as_str()).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Unable to initialize desktop connection".into());
    }
    drop(input);
    let status = child
        .wait()
        .map_err(|_| "Unable to wait for the desktop shell")?;
    if status.success() {
        Ok(())
    } else {
        Err("The desktop shell closed unexpectedly".into())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Requires the compiled ui-smoke desktop shell; run after scripts/build-desktop.ps1 -Smoke"]
    fn desktop_bootstrap_pipe_connects_to_real_rust_api_and_exits() {
        let shell =
            std::env::var_os("ROLAUNCHER_DESKTOP_TEST_EXE").expect("Set the smoke shell path");
        let path =
            std::env::temp_dir().join(format!("rbx-desktop-bridge-{}", uuid::Uuid::new_v4()));
        let engine = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "UI bridge test".into(),
        )
        .unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind((
                std::net::Ipv4Addr::LOCALHOST,
                0,
            )))
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_engine = engine.clone();
        let server = runtime.spawn(crate::api::serve_on(server_engine, listener));
        assert!(run_shell(engine.clone(), port, &std::path::PathBuf::from(shell)).is_ok());
        engine.shutdown();
        runtime.block_on(server).unwrap().unwrap();
        drop(engine);
        drop(runtime);
        let result = std::fs::read_to_string(
            std::path::PathBuf::from(std::env::var_os("ROLAUNCHER_UI_SMOKE_DIR").unwrap())
                .join("result.txt"),
        )
        .unwrap();
        assert!(result.starts_with("GPUI bridge passed"), "{result}");
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    #[ignore = "Requires the compiled ui-smoke desktop shell; run after scripts/build-desktop.ps1 -Smoke"]
    fn desktop_fastflags_smoke_connects_to_real_rust_api_and_isolated_install() {
        let shell =
            std::env::var_os("ROLAUNCHER_DESKTOP_TEST_EXE").expect("Set the smoke shell path");
        let path = std::env::temp_dir().join(format!("rbx-desktop-ff-{}", uuid::Uuid::new_v4()));
        let versions_path =
            std::env::temp_dir().join(format!("rbx-desktop-ff-ver-{}", uuid::Uuid::new_v4()));
        let ver_dir = versions_path.join("version-fixture1234");
        std::fs::create_dir_all(&ver_dir).unwrap();
        std::fs::write(ver_dir.join("RobloxPlayerBeta.exe"), b"fixture-player").unwrap();

        let engine = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "UI FastFlags smoke test".into(),
        )
        .unwrap();
        engine
            .set_fastflag_test_override(versions_path.clone(), Some("version-fixture1234".into()));

        unsafe {
            std::env::set_var("ROLAUNCHER_UI_FASTFLAGS_SMOKE", "1");
        }

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind((
                std::net::Ipv4Addr::LOCALHOST,
                0,
            )))
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_engine = engine.clone();
        let server = runtime.spawn(crate::api::serve_on(server_engine, listener));
        assert!(run_shell(engine.clone(), port, &std::path::PathBuf::from(shell)).is_ok());
        engine.shutdown();
        runtime.block_on(server).unwrap().unwrap();
        drop(engine);
        drop(runtime);
        let result = std::fs::read_to_string(
            std::path::PathBuf::from(std::env::var_os("ROLAUNCHER_UI_SMOKE_DIR").unwrap())
                .join("result.txt"),
        )
        .unwrap();
        assert!(
            result.starts_with("GPUI FastFlags smoke passed"),
            "{result}"
        );
        std::fs::remove_dir_all(path).unwrap();
        std::fs::remove_dir_all(versions_path).unwrap();
    }

    #[test]
    #[ignore = "Requires the compiled ui-smoke desktop shell; run after scripts/build-desktop.ps1 -Smoke"]
    fn desktop_customization_smoke_connects_to_real_rust_api_and_isolated_install() {
        let shell =
            std::env::var_os("ROLAUNCHER_DESKTOP_TEST_EXE").expect("Set the smoke shell path");
        let path = std::env::temp_dir().join(format!("rbx-desktop-cust-{}", uuid::Uuid::new_v4()));
        let versions_path =
            std::env::temp_dir().join(format!("rbx-desktop-cust-ver-{}", uuid::Uuid::new_v4()));
        let fixture_dir =
            std::env::temp_dir().join(format!("rbx-desktop-cust-fix-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&fixture_dir).unwrap();

        let ver_dir = versions_path.join("version-fixture1234");
        let cursors_dir = ver_dir.join("content/textures/Cursors/KeyboardMouse");
        let families_dir = ver_dir.join("content/fonts/families");
        let sounds_dir = ver_dir.join("content/sounds");
        std::fs::create_dir_all(&cursors_dir).unwrap();
        std::fs::create_dir_all(&families_dir).unwrap();
        std::fs::create_dir_all(&sounds_dir).unwrap();
        std::fs::write(ver_dir.join("RobloxPlayerBeta.exe"), b"fixture-player").unwrap();
        std::fs::write(
            families_dir.join("BuilderSans.json"),
            br#"{"name":"Builder Sans","faces":[{"name":"Regular","weight":400,"style":"normal","assetId":"rbxasset://fonts/BuilderSans-Regular.otf"}]}"#,
        )
        .unwrap();

        let mut orig_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut orig_png, 16, 16);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&vec![255u8; 16 * 16 * 4]).unwrap();
        }
        std::fs::write(cursors_dir.join("ArrowCursor.png"), &orig_png).unwrap();

        let mut custom_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut custom_png, 32, 32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            let px: Vec<u8> = std::iter::repeat_n([32u8, 160, 255, 255], 32 * 32)
                .flatten()
                .collect();
            w.write_image_data(&px).unwrap();
        }
        std::fs::write(fixture_dir.join("cursor.png"), &custom_png).unwrap();

        // Copy real Inter TTF from assets/fonts if available, else build minimal valid SFNT.
        let repo_font = std::path::PathBuf::from("assets/fonts/Inter-Regular.ttf");
        if repo_font.is_file() {
            std::fs::copy(&repo_font, fixture_dir.join("font.ttf")).unwrap();
        } else {
            panic!("Missing assets/fonts/Inter-Regular.ttf");
        }
        let mut mp3 = vec![0xFFu8, 0xFB, 0x90, 0x00];
        mp3.resize(417 * 4, 0x55);
        std::fs::write(fixture_dir.join("jump.mp3"), &mp3).unwrap();

        let engine = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "UI Customization smoke test".into(),
        )
        .unwrap();
        engine
            .set_fastflag_test_override(versions_path.clone(), Some("version-fixture1234".into()));

        unsafe {
            std::env::set_var("ROLAUNCHER_UI_CUSTOMIZATION_SMOKE", "1");
            std::env::set_var("ROLAUNCHER_UI_CUSTOMIZATION_FIXTURE_DIR", &fixture_dir);
        }

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind((
                std::net::Ipv4Addr::LOCALHOST,
                0,
            )))
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_engine = engine.clone();
        let server = runtime.spawn(crate::api::serve_on(server_engine, listener));
        assert!(run_shell(engine.clone(), port, &std::path::PathBuf::from(shell)).is_ok());
        engine.shutdown();
        runtime.block_on(server).unwrap().unwrap();
        drop(engine);
        drop(runtime);
        let result = std::fs::read_to_string(
            std::path::PathBuf::from(std::env::var_os("ROLAUNCHER_UI_SMOKE_DIR").unwrap())
                .join("result.txt"),
        )
        .unwrap();
        assert!(
            result.starts_with("GPUI Customization smoke passed"),
            "{result}"
        );
        // Reset ran at end of smoke, so ArrowCursor.png must be restored to original bytes.
        assert_eq!(
            std::fs::read(cursors_dir.join("ArrowCursor.png")).unwrap(),
            orig_png
        );
        std::fs::remove_dir_all(path).unwrap();
        std::fs::remove_dir_all(versions_path).unwrap();
        std::fs::remove_dir_all(fixture_dir).unwrap();
    }

    #[test]
    #[ignore = "Requires the compiled ui-smoke desktop shell; run after scripts/build-desktop.ps1 -Smoke"]
    fn desktop_bootstrapper_smoke_connects_to_real_rust_api_and_isolated_install() {
        let shell =
            std::env::var_os("ROLAUNCHER_DESKTOP_TEST_EXE").expect("Set the smoke shell path");
        let path = std::env::temp_dir().join(format!("rbx-desktop-bs-{}", uuid::Uuid::new_v4()));
        let layout = crate::bootstrapper::ManagedLayout::from_data_dir(&path);
        layout.ensure_dirs().unwrap();
        let ver_dir = layout.version_dir("version-fixturebs01");
        std::fs::create_dir_all(ver_dir.join("content")).unwrap();
        std::fs::create_dir_all(ver_dir.join("shaders")).unwrap();
        std::fs::create_dir_all(ver_dir.join("ssl")).unwrap();
        std::fs::write(ver_dir.join("RobloxPlayerBeta.exe"), b"MZ-fixture").unwrap();
        std::fs::write(ver_dir.join("RobloxPlayerBeta.dll"), b"MZ-fixture").unwrap();
        std::fs::write(ver_dir.join("RobloxCrashHandler.exe"), b"MZ-fixture").unwrap();
        std::fs::write(ver_dir.join("WebView2Loader.dll"), b"MZ-fixture").unwrap();
        std::fs::write(
            ver_dir.join("AppSettings.xml"),
            crate::bootstrapper::installation::APP_SETTINGS_XML,
        )
        .unwrap();
        std::fs::write(layout.downloads_dir.join("fixturepkg"), b"cached-zip").unwrap();
        layout
            .save_state(&crate::bootstrapper::BootstrapperInstallState {
                active_version_guid: Some("version-fixturebs01".into()),
                active_client_version: Some("0.749.0.7491426".into()),
                ..Default::default()
            })
            .unwrap();

        let engine = Engine::open(
            crate::store::Store::new(path.clone()).unwrap(),
            "UI Bootstrapper smoke test".into(),
        )
        .unwrap();

        unsafe {
            std::env::set_var("ROLAUNCHER_UI_BOOTSTRAPPER_SMOKE", "1");
        }

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind((
                std::net::Ipv4Addr::LOCALHOST,
                0,
            )))
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_engine = engine.clone();
        let server = runtime.spawn(crate::api::serve_on(server_engine, listener));
        assert!(run_shell(engine.clone(), port, &std::path::PathBuf::from(shell)).is_ok());
        engine.shutdown();
        runtime.block_on(server).unwrap().unwrap();
        drop(engine);
        drop(runtime);
        let result = std::fs::read_to_string(
            std::path::PathBuf::from(std::env::var_os("ROLAUNCHER_UI_SMOKE_DIR").unwrap())
                .join("result.txt"),
        )
        .unwrap();
        assert!(
            result.starts_with("GPUI Bootstrapper smoke passed"),
            "{result}"
        );
        std::fs::remove_dir_all(path).unwrap();
    }
}
