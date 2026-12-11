"""Reproduce a lockfile inventory without restores, builds, or absolute cache paths."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parent.parent
TARGETS = ("x86_64-pc-windows-gnu", "x86_64-pc-windows-msvc")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def reachable(graph, runtime):
    nodes = {n["id"]: n for n in graph["resolve"]["nodes"]}
    packages = {p["id"]: p for p in graph["packages"]}
    seen, todo = set(), list(graph["workspace_members"])
    while todo:
        identity = todo.pop()
        if identity in seen:
            continue
        seen.add(identity)
        for dependency in nodes[identity]["deps"]:
            if runtime:
                if not any(k["kind"] is None for k in dependency["dep_kinds"]):
                    continue
                if any("proc-macro" in t["kind"] for t in packages[dependency["pkg"]]["targets"]):
                    continue
            todo.append(dependency["pkg"])
    return seen


def inventory(rust_audit):
    graphs = {}
    for target in (*TARGETS, "all"):
        command = ["cargo", "metadata", "--locked", "--offline", "--format-version", "1"]
        if target != "all":
            command += ["--filter-platform", target]
        result = subprocess.run(command, cwd=ROOT, capture_output=True, timeout=180)
        if result.returncode:
            raise ValueError("Locked cargo metadata unavailable")
        graphs[target] = json.loads(result.stdout)
    exposures = {t: (reachable(g, False), reachable(g, True)) for t, g in graphs.items() if t != "all"}
    graph = graphs["all"]
    members = set(graph["workspace_members"])
    direct = {d["pkg"] for n in graph["resolve"]["nodes"] if n["id"] in members for d in n["deps"]}
    rust = []
    ring_notices = json.loads((ROOT / "scripts" / "ring-notices.json").read_text(encoding="utf-8"))
    for package in sorted(graph["packages"], key=lambda p: (p["name"], p["version"])):
        directory = Path(package["manifest_path"]).parent
        notices = [{"file": p.name, "sha256": digest(p)} for p in sorted(directory.iterdir())
                   if p.is_file() and p.name.upper().startswith(("LICENSE", "COPYING", "NOTICE"))]
        if package["name"] == "ring" and package["version"] == ring_notices["version"]:
            notices.extend({"file": path, "sha256": digest(directory / path)}
                           for path in sorted(ring_notices["files"].values()))
        rust.append({"name": package["name"], "version": package["version"],
            "source": package["source"] or "workspace", "license": package["license"],
            "license_file": Path(package["license_file"]).name if package["license_file"] else None,
            "repository": package["repository"],
            "direct": package["id"] in direct, "notice_evidence": notices,
            "advisories": [item["advisory"]["id"] for item in rust_audit.get("findings", [])
                           if item["package"] == {"name": package["name"], "version": package["version"]}],
            "advisory_status": ("unverified" if rust_audit.get("status") not in ("clean", "findings") else
                "known-advisory" if any(item["package"] == {"name": package["name"], "version": package["version"]}
                                        for item in rust_audit.get("findings", [])) else "no-known-advisory"),
            "exposure": {target: ("runtime-candidate" if package["id"] in runtime else "build-or-test")
                         for target, (all_ids, runtime) in exposures.items() if package["id"] in all_ids},
            "dependencies": [{"name": d["name"], "kind": d["kind"] or "normal", "target": d["target"], "requirement": d["req"]}
                             for d in package["dependencies"]]})
    files = ["Cargo.toml", "Cargo.lock", "desktop/Cargo.toml"]
    return {"schema": 2, "inputs": {name: digest(ROOT / name) for name in files},
            "advisory_database": rust_audit.get("database"), "advisory_status": rust_audit.get("status", "unverified"),
            "rust": rust,
            "limits": ["runtime-candidate is graph evidence, not binary reachability proof",
                       "External tools, OS libraries and the installed WebView2 runtime need separate review",
                       "License metadata and notice hashes do not establish legal compatibility"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rust-audit", type=Path, required=True)
    args = parser.parse_args()
    try:
        result = inventory(json.loads(args.rust_audit.read_text(encoding="utf-8-sig")))
        args.output.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8", newline="\n")
    except (OSError, ValueError, KeyError, subprocess.SubprocessError):
        raise SystemExit("Inventory unverified; restore locked packages and retry. Raw tool output withheld.")
    print(f"Inventory: {len(result['rust'])} Rust entries")


if __name__ == "__main__":
    main()
