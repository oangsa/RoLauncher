"""Run the real GPUI shell against a loopback fixture; never open accounts or external services."""
import json
import os
from pathlib import Path
import subprocess
import threading
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

root = Path(__file__).resolve().parent.parent
accounts = [dict(id=str(i), username=f"sample_{i}", alias=name,
    target=dict(place_id=1818, job_id=None, private_server_link=None), auto_recovery=i != 1,
    status=status, process=dict(pid=12000+i), failures=i, last_error=error)
    for i, (name, status, error) in enumerate([
        ("Main account", "running", None), ("Test account", "backoff", "Waiting for automatic rejoin"),
        ("Build account", "needs_attention", "Session expired; sign in again")])]
from datetime import datetime, timedelta, timezone
for i, account in enumerate(accounts):
    account["running_since"] = (datetime.now(timezone.utc) - timedelta(hours=2-i)).isoformat() if i < 2 else None
    account["longest_streak_seconds"] = [7200, 5400, 10800][i]
commands = []
imported_cookies = []
profiles = []
game_profiles = []
bootstrapper_progress = dict(phase="idle")
close_to_tray = True
game_settings = dict(server_selection="smart", join_type="random")
backups = []
fastflags_state = dict(
    sync_enabled=False,
    flags={},
    revision=0,
    backups=[],
)
FASTFLAG_ALLOWLIST = [
    dict(name="FIntDebugForceMSAASamples", label="Anti-aliasing (MSAA samples)", summary="Overrides MSAA samples.", category="rendering", value_kind="int", min_value=0, max_value=4, allowed_values=[0, 1, 2, 4], restart_required=True, caution=None, preset_managed=True),
    dict(name="DFFlagTextureQualityOverrideEnabled", label="Texture quality override enabled", summary="Enables texture quality override.", category="rendering", value_kind="bool", min_value=None, max_value=None, allowed_values=None, restart_required=True, caution=None, preset_managed=True),
    dict(name="DFIntTextureQualityOverride", label="Texture quality level", summary="Sets texture level 0-3.", category="rendering", value_kind="int", min_value=0, max_value=3, allowed_values=None, restart_required=True, caution=None, preset_managed=True),
    dict(name="DFFlagDisableDPIScale", label="Disable display DPI scaling", summary="Renders at native resolution.", category="rendering", value_kind="bool", min_value=None, max_value=None, allowed_values=None, restart_required=True, caution=None, preset_managed=True),
]
def _fastflags_view():
    return dict(
        sync_enabled=fastflags_state["sync_enabled"],
        flags=fastflags_state["flags"],
        formatted_json=json.dumps(fastflags_state["flags"], indent=2) if fastflags_state["flags"] else "{}",
        revision=fastflags_state["revision"],
        presets=dict(),
        catalog=FASTFLAG_ALLOWLIST,
        installation=dict(installed_versions=["version-fixture1234"], active_version="version-fixture1234", selection_reason="registry", client_settings_relative_path="Versions\\version-fixture1234\\ClientSettings\\ClientAppSettings.json", client_settings_exists=fastflags_state["sync_enabled"]),
        sync_status=dict(kind="applied" if fastflags_state["sync_enabled"] else "sync_disabled", message="Fixture sync status.", running_roblox_count=0, shared_scope_notice="Shared globally across instances.", restart_required=False),
        backups=fastflags_state["backups"],
        last_applied_version="version-fixture1234" if fastflags_state["sync_enabled"] else None,
    )
include_beta_updates = False
presence_enabled = True
bot = dict(enabled=True, configured=True, guild_id="42", allowed_users=["123"], status="Bot stopped. Use Start to connect.", connection_state="offline")
activity = [dict(timestamp="2026-10-05T09:20:00+07:00", account_id="1", place_id=1818, status="backoff", failures=1, message="Retry scheduled; inspect the next retry time")]


def _fixture_resources_snapshot():
    now = datetime.now(timezone.utc)
    hist = []
    for idx in range(12):
        ts = (now - timedelta(seconds=11 - idx)).isoformat()
        hist.append(dict(
            timestamp=ts,
            system_cpu_percent=round(18.0 + (idx % 5) * 2.1, 2),
            ram_utilization_percent=round(48.0 + (idx % 4) * 0.8, 2),
            managed_cpu_percent=round(6.0 + (idx % 4) * 1.1, 2),
            managed_ram_bytes=(460 + idx * 8) * 1024 * 1024,
            managed_gpu_percent=None,
            running_instances=1,
        ))
    return dict(
        timestamp=now.isoformat(),
        sample_age_ms=80,
        stale=False,
        availability="partial",
        system=dict(
            logical_processors=8,
            cpu_percent=24.5,
            cpu_availability="available",
            total_ram_bytes=16 * 1024 * 1024 * 1024,
            available_ram_bytes=8 * 1024 * 1024 * 1024,
            used_ram_bytes=8 * 1024 * 1024 * 1024,
            ram_utilization_percent=50.0,
            ram_availability="available",
            gpu_percent=None,
            gpu_availability="unavailable",
        ),
        aggregates=dict(
            running_instances=1,
            total_accounts=len(accounts),
            cpu_percent=8.5,
            cpu_availability="available",
            working_set_bytes=520 * 1024 * 1024,
            private_memory_bytes=410 * 1024 * 1024,
            gpu_percent=None,
            gpu_availability="unavailable",
            unmanaged_roblox_processes=0,
            inaccessible_roblox_processes=0,
            exited_or_stale_instances=1,
        ),
        accounts=[
            dict(
                account_id="0",
                display_name="Main account",
                username="sample_0",
                account_status="running",
                pid=12000,
                creation_time="100",
                cpu_percent=8.5,
                working_set_bytes=520 * 1024 * 1024,
                private_memory_bytes=410 * 1024 * 1024,
                gpu_percent=None,
                gpu_availability="unavailable",
                uptime_seconds=5400,
                sampled_at=now.isoformat(),
                availability="available",
            ),
            dict(
                account_id="1",
                display_name="Test account",
                username="sample_1",
                account_status="backoff",
                pid=12001,
                creation_time="101",
                cpu_percent=None,
                working_set_bytes=None,
                private_memory_bytes=None,
                gpu_percent=None,
                gpu_availability="unavailable",
                uptime_seconds=None,
                sampled_at=now.isoformat(),
                availability="exited",
            ),
            dict(
                account_id="2",
                display_name="Build account",
                username="sample_2",
                account_status="needs_attention",
                pid=None,
                creation_time=None,
                cpu_percent=None,
                working_set_bytes=None,
                private_memory_bytes=None,
                gpu_percent=None,
                gpu_availability="unavailable",
                uptime_seconds=None,
                sampled_at=now.isoformat(),
                availability="unavailable",
            ),
        ],
        metadata=dict(
            cpu_normalization="machine_percent",
            cpu_formula="delta_cpu_time / (elapsed_wall_time * logical_processors) * 100",
            memory_units="bytes",
            gpu_normalization="gpu_engine_percent_sum_capped_100",
            sample_interval_ms=1000,
            history_capacity=60,
            stale_threshold_ms=5000,
            sampling_mode="active",
            last_sample_duration_ms=3,
        ),
        history=hist,
    )

class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def reply(self, body, code=200):
        data = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
    def do_GET(self):
        if self.path.partition("?")[0] == "/v1/status":
            self.reply(dict(accounts=accounts, profiles=profiles, game_profiles=game_profiles, close_to_tray=close_to_tray, update_repository="", include_beta_updates=include_beta_updates, network_suspended=False, compatibility="UI fixture · real-client validation remains outstanding", **game_settings))
        elif self.path.startswith("/v1/resources/events"):
            snap = _fixture_resources_snapshot()
            payload = ("event: resources\ndata: " + json.dumps(snap) + "\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-cache")
            self.end_headers()
            self.wfile.write(payload)
            self.wfile.flush()
            import time
            time.sleep(1.5)
        elif self.path.startswith("/v1/resources"):
            self.reply(_fixture_resources_snapshot())
        elif self.path == "/v1/games/123": self.reply(dict(name="Private fixture", thumbnail_url=None))
        elif self.path.startswith("/v1/games/"): self.reply(dict(name="Fixture game", thumbnail_url=None))
        elif self.path == "/v1/settings/bootstrapper":
            self.reply(dict(
                install_mode="managed", progress=bootstrapper_progress, active_installation={},
                health="in_progress" if bootstrapper_progress["phase"] == "downloading" else "not_installed",
            ))
        elif self.path == "/v1/settings/bootstrapper/progress": self.reply(bootstrapper_progress)
        elif self.path == "/v1/profiles": self.reply(profiles)
        elif self.path == "/v1/backups": self.reply(backups)
        elif self.path.startswith("/v1/activity"):
            self.reply([a for a in activity if "account_id=" not in self.path or a["account_id"] == self.path.split("account_id=")[-1]])
        elif self.path == "/v1/diagnostics": self.reply(dict(version="1.0.0", activity=activity))
        elif self.path == "/v1/settings/discord":
            self.reply(dict(enabled=False, configured=True, notify_recovery=True, presence_enabled=presence_enabled, delivery_status="Ready for a test.",
                recent=[dict(timestamp="2026-10-05T09:20:00+07:00", account="Test account (@sample_1)",
                    title="Automatic rejoin scheduled", message="Waiting for the next retry. Your other accounts are still monitored.", place_id=1818)], bot=bot))
        elif self.path == "/v1/settings/fastflags":
            self.reply(_fastflags_view())
        elif self.path == "/v1/settings/customization":
            self.reply(dict(
                sync_enabled=False,
                slots={},
                font_mapping=dict(mode="all_installed", selected_families=[]),
                revision=0,
                catalog=[],
                installed_font_families=[],
                installation=dict(installed_versions=["version-fixture1234"], active_version="version-fixture1234", selection_reason="registry", client_settings_relative_path=None, client_settings_exists=False),
                sync_status=dict(kind="sync_disabled", message="Fixture sync disabled.", running_roblox_count=0, shared_scope_notice="Shared globally.", restart_required=False, conflicted_files=[], owned_file_count=0, pending_interrupted=False),
                backups=[],
                last_applied_version=None,
            ))
        elif self.path.startswith("/v1/settings/customization/default-preview/"):
            self.send_response(204)
            self.end_headers()
        elif self.path == "/v1/test/commands": self.reply(commands)
        elif self.path == "/v1/test/import-count": self.reply(len(imported_cookies))
        else: self.reply({}, 404)
    def do_POST(self):
        global bootstrapper_progress
        commands.append(self.path)
        data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        body = json.loads(data) if data else None
        if self.path == "/v1/settings/bootstrapper/install":
            bootstrapper_progress = dict(phase="downloading", cancellable=True, total_bytes=2048, bytes_downloaded=1024)
            self.reply(bootstrapper_progress); return
        if self.path == "/v1/settings/bootstrapper/cancel":
            bootstrapper_progress = dict(phase="cancelled", message="Operation cancelled.")
            self.reply(bootstrapper_progress); return
        if self.path.startswith("/v1/settings/discord/bot/"):
            action = self.path.rsplit("/", 1)[-1]
            bot.update(connection_state="offline" if action == "stop" else "online", status="Bot stopped." if action == "stop" else "Connected.")
            self.reply(dict(bot=bot)); return
        if self.path == "/v1/accounts":
            if body["cookies"] == ["fixture-malformed"]:
                self.reply(dict(accounts=None, errors=[])); return
            if body["cookies"] == ["fixture-failure"]:
                self.reply(dict(error="Simulated import request failure."), 408); return
            assert 1 <= len(body["cookies"]) <= 50
            assert all(cookie in ("fixture-cookie-a", "fixture-cookie-b") for cookie in body["cookies"])
            imported_cookies.extend(body["cookies"])
            self.reply(dict(accounts=[{} for _ in body["cookies"]], errors=[])); return
        if self.path == "/v1/updates/official/check":
            major, minor, patch = map(int, version.split('-')[0].split('.'))
            newer = f"{major}.{minor}.{patch + 1}"
            tag = ("beta-v" if include_beta_updates else "v") + newer
            prefix = f"https://github.com/oangsa/RoLauncher/releases/download/{tag}/rolauncher-v{newer}"
            self.reply(dict(available=True, version=newer,
                prerelease=include_beta_updates, release_url=f"https://github.com/oangsa/RoLauncher/releases/tag/{tag}",
                download_url=prefix + "-windows-x64.zip", checksums_url=prefix + "-SHA256SUMS.txt", installer_url=prefix + "-setup-x64.exe"))
            return
        if self.path == "/v1/game-profiles":
            game_profiles[:] = [p for p in game_profiles if p["id"] != body["id"]] + [body]
            self.reply(body); return
        if self.path == "/v1/profiles":
            selected = [next(a for a in accounts if a["id"] == i) for i in body["account_ids"]]
            entries = [dict(account_id=a["id"], alias=a["alias"], target=a["target"], auto_recovery=a["auto_recovery"], fallback_policy=a.get("fallback_policy", "allow_public"), group=a.get("group", "")) for a in selected]
            profile = dict(id=body.get("id") or str(uuid.uuid4()), name=body["name"], entries=entries)
            profiles[:] = [p for p in profiles if p["id"] != profile["id"]] + [profile]
            self.reply(profile); return
        if self.path.startswith("/v1/profiles/") and self.path.endswith(("/apply", "/start")):
            profile = next(p for p in profiles if p["id"] == self.path.split("/")[-2])
            for entry in profile["entries"]:
                a = next(a for a in accounts if a["id"] == entry["account_id"])
                a.update({k: v for k, v in entry.items() if k != "account_id"})
            self.reply([]); return
        if self.path == "/v1/backups":
            backups.insert(0, "20261005T092000123456789-00000000-0000-0000-0000-000000000000.rolbackup")
            self.reply(backups[0]); return
        if self.path == "/v1/settings/fastflags/validate":
            raw = json.loads(body["json"])
            allowed = {c["name"] for c in FASTFLAG_ALLOWLIST}
            sup = {k: ("True" if v is True else "False" if v is False else str(v)) for k, v in raw.items() if k in allowed}
            unsup = {k: str(v) for k, v in raw.items() if k not in allowed}
            issues = [dict(code="unsupported_not_allowlisted", flag=k, message=f"'{k}' is not on the allowlist.") for k in unsup]
            self.reply(dict(valid=len(issues) == 0, inspection=dict(supported=sup, unsupported=unsup, issues=issues, warnings=[]), formatted_supported_json=json.dumps(sup, indent=2) if sup else "{}", errors=issues)); return
        if self.path == "/v1/settings/fastflags/reset":
            fastflags_state["flags"] = {}
            fastflags_state["revision"] += 1
            self.reply(_fastflags_view()); return
        if self.path == "/v1/settings/fastflags/backups":
            bname = f"20261204T120000000000000-{uuid.uuid4()}.ffbackup.json"
            fastflags_state["backups"].insert(0, dict(name=bname, created_at="2026-12-04T05:00:00Z", reason="manual", flag_count=len(fastflags_state["flags"]), disk_version="version-fixture1234", has_disk_snapshot=False))
            self.reply(_fastflags_view()); return
        if self.path.startswith("/v1/settings/fastflags/backups/") and self.path.endswith("/restore"):
            fastflags_state["revision"] += 1
            self.reply(_fastflags_view()); return
        if self.path.endswith("/stop"):
            account = next(a for a in accounts if a["id"] == self.path.split("/")[-2])
            account.update(status="stopped", process=None)
        self.reply({}, 202)
    def do_PUT(self):
        data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        body = json.loads(data) if data else {}
        if self.path == "/v1/settings/fastflags":
            fastflags_state["sync_enabled"] = bool(body.get("sync_enabled", False))
            fastflags_state["flags"] = dict(body.get("flags", {}))
            fastflags_state["revision"] += 1
            self.reply(_fastflags_view()); return
        self.reply({}, 404)
    def do_PATCH(self):
        global include_beta_updates, close_to_tray, presence_enabled
        patch = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))))
        if self.path == "/v1/settings/discord":
            if "bot" in patch:
                values = {k: v for k, v in patch["bot"].items() if k != "token"}
                bot.update(values)
                if patch["bot"].get("token"): bot["configured"] = True
            presence_enabled = patch.get("presence_enabled", presence_enabled)
            self.do_GET(); return
        if self.path == "/v1/settings/window":
            close_to_tray = patch["close_to_tray"]; self.reply({}); return
        if self.path == "/v1/settings/game":
            game_settings.update(patch); self.reply({}); return
        if self.path == "/v1/settings/updates":
            include_beta_updates = patch["include_beta"]
            self.reply({}); return
        if self.path == "/v1/accounts/bulk":
            ids = patch["account_ids"]
            selected = [next((a for a in accounts if a["id"] == i), None) for i in ids]
            values = patch["patch"]
            if any(a is None for a in selected) or values.get("alias") == "REJECT":
                self.reply(dict(error="Simulated atomic bulk save rejection."), 409); return
            for i, a in enumerate(selected):
                expanded = dict(values)
                if "alias" in expanded:
                    expanded["alias"] = expanded["alias"].replace("{username}", a["username"]).replace("{id}", a["id"]).replace("{index}", str(i+1))
                if expanded.pop("clear_target", False): expanded["target"] = None
                if "target" in expanded: a["game_profile_id"] = expanded.get("game_profile_id")
                a.update(expanded)
            self.reply(selected); return
        account_id = self.path.rsplit("/", 1)[-1]
        account = next((a for a in accounts if a["id"] == account_id), None)
        if account is None: self.reply({}, 404)
        elif patch.get("alias") == "REJECT": self.reply(dict(error="Simulated save rejection."), 409)
        else:
            if patch.pop("clear_target", False): patch["target"] = None
            if "target" in patch: account["game_profile_id"] = patch.get("game_profile_id")
            account.update(patch); self.reply(account)
    def do_DELETE(self):
        commands.append(self.path)
        if self.path.startswith("/v1/game-profiles/"):
            game_profiles[:] = [p for p in game_profiles if p["id"] != self.path.rsplit("/", 1)[-1]]
            self.reply({}); return
        if self.path.startswith("/v1/profiles/"):
            profiles[:] = [p for p in profiles if p["id"] != self.path.rsplit("/", 1)[-1]]
            self.reply({}); return
        account = next((a for a in accounts if a["id"] == self.path.rsplit("/", 1)[-1]), None)
        if account is None: self.reply(dict(error="Account not found."), 404)
        elif account["status"] != "stopped": self.reply(dict(error="Stop the account before removing it."), 409)
        else: accounts.remove(account); self.reply({})

server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
threading.Thread(target=server.serve_forever, daemon=True).start()
output = root / "target" / "ui-preview"
output.mkdir(parents=True, exist_ok=True)
(output / "result.txt").unlink(missing_ok=True)
version = next(line.split('"')[1] for line in (root / "Cargo.toml").read_text().splitlines() if line.startswith("version = "))
config = dict(port=server.server_port, token="TEST_ONLY_" + "x" * 48, version=version, parent_id=os.getpid(), data_directory=str(output / f"fixture-data-{uuid.uuid4().hex}"))
env = os.environ | {"ROLAUNCHER_UI_SMOKE_DIR": str(output)}
exe = root / "target" / "ui-smoke" / "RoLauncher.Desktop.exe"
try:
    process = subprocess.Popen([str(exe)], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
    process.communicate((json.dumps(config) + "\n").encode(), timeout=90)
    result = output / "result.txt"
    if not result.exists(): raise RuntimeError(f"GPUI exited without a result (exit {process.returncode}).")
    message = result.read_text()
    print(message)
    if message.startswith("FAILED"): raise RuntimeError("GPUI smoke failed.")
finally:
    if 'process' in globals() and process.poll() is None:
        process.kill()
        process.wait()
    server.shutdown()
