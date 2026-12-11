"""Verify the current version's release artifacts; optional isolated published-shell smoke."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import threading
import time
import zipfile
from public_source import check_archive
from versioning import core
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

root = Path(__file__).resolve().parent.parent
version = re.search(r'^version = "(\d+\.\d+\.\d+(?:-dev\.[0-9a-f]{12})?)"', (root / "Cargo.toml").read_text(encoding="utf-8"), re.M)[1]
name = f"rolauncher-v{version}"
dist = root / "dist"
parser = argparse.ArgumentParser()
parser.add_argument("--smoke-shell", action="store_true")
parser.add_argument("--dist-directory", type=Path, default=dist)
args = parser.parse_args()
dist = args.dist_directory.resolve()
ring_notices = json.loads((root / "scripts" / "ring-notices.json").read_text(encoding="utf-8"))
ring_directory = f"ring-{ring_notices['version']}"
ring_notice_bytes = {
    filename: (root / "licenses" / ring_directory / filename).read_bytes()
    for filename in ring_notices["files"]
}
lines = (dist / f"{name}-SHA256SUMS.txt").read_text().splitlines()
assert {line.split()[1] for line in lines} == {f"{name}-source.zip", f"{name}-windows-x64.zip", f"{name}-setup-x64.exe"}
for line in lines:
    digest, filename = line.split()
    assert hashlib.sha256((dist / filename).read_bytes()).hexdigest() == digest, filename
with (dist / f"{name}-setup-x64.exe").open("rb") as installer:
    assert installer.read(2) == b"MZ", "Installer must be a Windows executable"
source_path = dist / f"{name}-source.zip"
assert not check_archive(source_path), "Source archive contains restricted entries"
with zipfile.ZipFile(source_path) as source:
    assert source.testzip() is None
    paths = {p.replace("\\", "/"): p for p in source.namelist()}
    for filename in ["Cargo.toml", "Cargo.lock", "AGENTS.md", "README.md", "src/engine/management.rs",
                     "src/updates.rs", "desktop/src/main.rs", "desktop/src/app/mod.rs",
                     "desktop/src/api.rs", "desktop/src/pages/resources.rs", "desktop/Cargo.toml",
                     "desktop/src/bootstrap.rs", "desktop/src/platform/window.rs",
                     f"docs/RELEASE-{core(version)}.md", "docs/VALIDATION.md", "docs/API.md", "docs/USAGE.md",
                     "docs/DEVELOPMENT.md", "docs/PERFORMANCE.md", "desktop/build.rs", "desktop/app.manifest",
                     "desktop/CHANGELOG.txt", "src/store.rs", "src/platform.rs",
                     "scripts/verify-package.py", "build.rs", "assets/RoLauncher.ico", "installer/RoLauncher.iss",
                     "scripts/apply-update.ps1", "scripts/build-installer.ps1", ".github/workflows/ci-release.yml",
                     "CHANGELOG.md"]:
        assert filename in paths, filename
        assert source.read(paths[filename]) == (root / filename).read_bytes(), filename
    assert not any("/bin/" in p or "/obj/" in p or ".tools/" in p for p in paths)
    assert not any(Path(p).suffix.lower() in {".cs", ".xaml", ".csproj", ".sln", ".slnx"} for p in paths)
    assert f'version = "{version}"'.encode() in source.read(paths["Cargo.toml"])
    assert re.search(r'name = "rolauncher"\s+version = "' + re.escape(version) + '"', source.read(paths["Cargo.lock"]).decode())
    assert source.read(paths["README.md"]).decode().startswith(f"# RoLauncher {version}")
    assert source.read(paths["licenses/inter-OFL.txt"]) == (root / "licenses/inter-OFL.txt").read_bytes()
    for filename, notice in ring_notice_bytes.items():
        assert source.read(paths[f"licenses/{ring_directory}/{filename}"]) == notice, filename
    for filename in ("ring-notices.json", "ring-notices.ps1"):
        path = f"scripts/{filename}"
        assert source.read(paths[path]) == (root / path).read_bytes(), path
    assert not any("RbxTools.Desktop" in p for p in paths)
portable_path = dist / f"{name}-windows-x64.zip"
assert not check_archive(portable_path), "Portable archive contains restricted entries"
with zipfile.ZipFile(portable_path) as package:
    assert package.testzip() is None
    paths = {p.replace("\\", "/"): p for p in package.namelist()}
    for filename in ["RoLauncher.exe", "WebView2Loader.dll", "AGENTS.md", "README.md", "LICENSE",
                     "THIRD_PARTY_NOTICES.md", "desktop/RoLauncher.Desktop.exe",
                     "licenses/WebView2-SDK-LICENSE.txt", "licenses/inno-setup.txt",
                     "desktop/CHANGELOG.txt", "desktop/RoLauncher.ico", "desktop/licenses/dependencies.json", "licenses/dependencies.json"]:
        assert f"{name}/{filename}" in paths, filename
    assert package.read(paths[f"{name}/AGENTS.md"]) == (root / "AGENTS.md").read_bytes()
    assert package.read(paths[f"{name}/README.md"]) == (root / "README.md").read_bytes()
    for directory in ("licenses", "desktop/licenses"):
        prefix = f"{name}/{directory}"
        records = json.loads(package.read(paths[f"{prefix}/dependencies.json"]))
        ring = next(record for record in records
                    if record["name"] == "ring" and record["version"] == ring_notices["version"])
        assert ring_notice_bytes.keys() <= set(ring["notices"]), directory
        for filename, notice in ring_notice_bytes.items():
            assert package.read(paths[f"{prefix}/{ring_directory}/{filename}"]) == notice, filename
    assert not any("/Assets/Fonts/" in p for p in paths), "Windows must use installed native fonts"
    for filename in ["API.md", "USAGE.md", "DEVELOPMENT.md", "PERFORMANCE.md"]:
        assert package.read(paths[f"{name}/docs/{filename}"]) == (root / "docs" / filename).read_bytes()
    assert not any("RbxTools.Desktop" in p or p.endswith("/rbx-tools.exe") for p in paths)
    assert b"RbxTools" not in package.read(paths[f"{name}/desktop/RoLauncher.Desktop.exe"])
    assert b"GPUI bridge passed" not in package.read(paths[f"{name}/desktop/RoLauncher.Desktop.exe"])
print("Verified SHA256, intact ZIPs, matching version/source/instructions, runtime and license files, and absence of smoke code/build caches.")

if args.smoke_shell:
    requests = []
    class Fixture(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass
        def respond(self, body):
            data = json.dumps(body).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        def do_POST(self):
            requests.append(self.path)
            assert self.path == "/v1/updates/official/check", self.path
            self.respond(dict(repository="oangsa/RoLauncher", current_version=version, version=version,
                              available=False, release_url=f"https://github.com/oangsa/RoLauncher/releases/tag/v{version}",
                              download_url="", checksums_url="", installer_url=""))
        def do_GET(self):
            route = self.path.partition("?")[0]
            requests.append(route)
            if route == "/v1/status":
                body = dict(accounts=[], profiles=[], update_repository="", network_suspended=False, compatibility="Isolated release fixture")
            elif route == "/v1/settings/discord":
                body = dict(enabled=False, configured=False, notify_recovery=True, delivery_status="Fixture only", recent=[])
            elif route in ("/v1/backups", "/v1/activity"):
                body = []
            else:
                body = {}
            self.respond(body)
    server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    config = dict(port=server.server_port, token="FIXTURE_ONLY_" + "x" * 48, version=version, parent_id=os.getpid())
    process = subprocess.Popen([str(dist / name / "desktop" / "RoLauncher.Desktop.exe")], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        process.stdin.write((json.dumps(config) + "\n").encode())
        process.stdin.close()
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline and requests.count("/v1/status") < 2 and process.poll() is None:
            time.sleep(0.1)
        assert process.poll() is None, f"Published shell exited: {process.returncode}"
        assert requests.count("/v1/status") >= 2 and "/v1/settings/discord" in requests, requests
        assert "/v1/updates/official/check" in requests, "Automatic startup update check did not occur"
        print("Published GPUI shell passed startup/polling against an isolated API fixture; no saved accounts or external services accessed.")
    finally:
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=10)
        server.shutdown()
    import shutil
    import tempfile
    import ctypes

    # Exercise the real Supervisor-to-desktop bootstrap with an OS-assigned port.
    with tempfile.TemporaryDirectory(prefix="rolauncher-release-bridge-") as temporary:
        bridge_dir = Path(temporary)
        (bridge_dir / "accounts.json").write_text(json.dumps(dict(
            accounts=[], encrypted_api_token="", multi_instance_enabled=False,
        )), encoding="utf-8")
        user32 = ctypes.windll.user32
        user32.FindWindowW.argtypes = [ctypes.c_wchar_p, ctypes.c_wchar_p]
        user32.FindWindowW.restype = ctypes.c_void_p
        title = f"RoLauncher {version}"
        assert not user32.FindWindowW(None, title), "Close the existing release shell before package smoke"
        bridge = subprocess.Popen([str(dist / name / "RoLauncher.exe"), "--data-dir", temporary, "--port", "0"])
        try:
            deadline = time.monotonic() + 20
            window = user32.FindWindowW(None, title)
            while not window and bridge.poll() is None and time.monotonic() < deadline:
                time.sleep(0.1)
                window = user32.FindWindowW(None, title)
            assert window and bridge.poll() is None, "Packaged desktop did not open using the bound port"
            assert int((bridge_dir / "supervisor-port.txt").read_text()) > 0
            print("Packaged Supervisor started GPUI with an OS-assigned loopback port.")
        finally:
            if bridge.poll() is None:
                subprocess.run(["taskkill", "/pid", str(bridge.pid), "/t", "/f"], capture_output=True)
                bridge.wait(timeout=10)

    diag_dir = Path(tempfile.mkdtemp(prefix="rolauncher-release-diag-"))
    try:
        subprocess.run(
            [str(dist / name / "RoLauncher.exe"), "--diagnose", "--data-dir", str(diag_dir)],
            check=True,
            timeout=30,
        )
        compat = json.loads((diag_dir / "compatibility.json").read_text(encoding="utf-8"))
        assert compat.get("platform") == "windows", compat
        assert compat.get("memory_access") == "none", compat
        assert compat.get("live_account_tests") == "not performed", compat
        print("Published RoLauncher.exe --diagnose passed against an isolated temp directory.")
    finally:
        shutil.rmtree(diag_dir, ignore_errors=True)
