"""Check source paths and prose before publishing or packaging them."""

import argparse
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import subprocess
import zipfile


ROOT = Path(__file__).resolve().parent.parent
LOCAL_DIRECTORIES = {
    ".agents", ".audit", ".codex", ".git", ".private", ".tools", ".work",
    "__pycache__", "crash-dumps", "dist", "research", "scratch", "target",
}
LOCAL_SUFFIXES = {".dmp", ".etl", ".jsonl", ".key", ".log", ".p12", ".pem", ".pfx",
                  ".rbxbackup", ".rolbackup"}
EVIDENCE_FILE = re.compile(
    r"(?:^|[-_])(?:reference[-_]research|acceptance[-_]report|"
    r"benchmark[-_]results|decompilation|disassembly|sync[-_]handoff)(?:[-_.]|$)"
)
PRIVATE_MARKER = re.compile(
    rb"(?im)^[ \t]*(?:<!--\s*|#{1,6}[ \t]+)?"
    rb"(?:private[- ]only\b|(?:classification|distribution|visibility)[ \t]*:"
    rb"[ \t]*[\"']?(?:private|internal|confidential)\b)"
)
EVIDENCE_LINK = re.compile(
    rb"(?i)\]\([^\s)]*(?:[-_]evidence/|[-_]reference[-_]research\.|[-_]acceptance[-_]report\.)"
)
RUNTIME_FILES = {"RoLauncher.exe", "WebView2Loader.dll", "desktop/RoLauncher.Desktop.exe"}
STATIC_PAYLOAD = {
    "AGENTS.md": "AGENTS.md",
    "LICENSE": "LICENSE",
    "README.md": "README.md",
    "THIRD_PARTY_NOTICES.md": "THIRD_PARTY_NOTICES.md",
    "desktop/CHANGELOG.txt": "desktop/CHANGELOG.txt",
    "desktop/RoLauncher.ico": "assets/RoLauncher.ico",
}
WINDOWS_DEVICES = {"con", "prn", "aux", "nul"} | {
    prefix + digit for prefix in ("com", "lpt") for digit in "123456789¹²³"
}
WINDOWS_INVALID_PATH_CHARACTERS = re.compile(r'[\x00-\x1f<>:"|?*]')


def source_names(root, *, include_untracked=False):
    args = ["git", "ls-files", "--cached", "-z"]
    if include_untracked:
        args.extend(("--others", "--exclude-standard"))
    return sorted(set(subprocess.check_output(args, cwd=root).decode("utf-8").split("\0")) - {""})


def check_entry(name, read, *, directory=False):
    name = name.rstrip("/\\") if directory else name
    normalized = name.replace("\\", "/").casefold()
    path = PurePosixPath(normalized)
    if path.is_absolute() or WINDOWS_INVALID_PATH_CHARACTERS.search(normalized) or any(
        part in ("", ".", "..") or part != part.rstrip(" .") or part.split(".", 1)[0] in WINDOWS_DEVICES
        for part in normalized.split("/")
    ):
        return "unsafe archive or source path"
    if any(part in LOCAL_DIRECTORIES or part.endswith(("-evidence", "_evidence"))
           for part in (path.parts if directory else path.parts[:-1])):
        return "local or evidence directory"
    if directory:
        return None
    if (path.name == ".env" or path.name.startswith(".env.")
            or path.name in {"accounts.json", "id_rsa", "id_ed25519"}
            or path.suffix in LOCAL_SUFFIXES or EVIDENCE_FILE.search(path.name)):
        return "credential, diagnostic, or evidence filename"
    if path.suffix in {".md", ".rst", ".txt"}:
        data = read().removeprefix(b"\xef\xbb\xbf")
        if data.startswith((b"\xff\xfe", b"\xfe\xff")):
            data = data.decode("utf-16").encode("utf-8")
        if PRIVATE_MARKER.search(data) or EVIDENCE_LINK.search(data):
            return "private classification or evidence link"


def check_sources(root, names):
    root = root.resolve()
    findings = []
    for name in names:
        source = root / name
        if linked(source) or not source.resolve().is_relative_to(root):
            finding = "linked source"
        elif source.is_file():
            finding = check_entry(name, source.read_bytes)
        else:
            continue
        if finding:
            findings.append((name, finding))
    return findings


def check_archive(path):
    findings = []
    with zipfile.ZipFile(path) as archive:
        members = []
        files = set()
        for entry in archive.infolist():
            name = entry.orig_filename
            directory = name.endswith(("/", "\\"))
            key = name.replace("\\", "/").rstrip("/").casefold()
            members.append((entry, name, directory, key))
            if not directory:
                files.add(key)

        seen = set()
        for entry, name, directory, key in members:
            if (key in seen or stat.S_ISLNK(entry.external_attr >> 16)
                    or entry.external_attr & stat.FILE_ATTRIBUTE_REPARSE_POINT):
                finding = "duplicate or linked ZIP member"
            else:
                finding = check_entry(name, lambda: archive.read(entry), directory=directory)
                if not finding and any(parent.as_posix() in files for parent in PurePosixPath(key).parents):
                    finding = "ZIP member has a file as a parent directory"
            seen.add(key)
            if finding:
                findings.append((name, finding))
    return findings


def linked(path):
    return path.is_symlink() or path.is_junction()


def dependency_notices(root, directory):
    manifest = root / directory / "dependencies.json"
    if not manifest.is_file():
        return set()
    if linked(manifest) or linked(manifest.parent):
        raise ValueError("Linked dependency notice manifest")
    entries = json.loads(manifest.read_text(encoding="utf-8-sig"))
    allowed = {manifest.relative_to(root).as_posix()}
    for entry in entries:
        package = f"{entry['name']}-{entry['version']}"
        for notice in entry["notices"]:
            if not notice or any(separator in package or separator in notice for separator in "/\\"):
                raise ValueError("Invalid dependency notice path")
            allowed.add(f"{directory}/{package}/{notice}")
    return allowed


def check_payload(root, source_root, *, include_untracked=False):
    if linked(root):
        return [(".", "linked payload root")]
    selected = set(source_names(source_root, include_untracked=include_untracked))
    approved = {
        name: name for name in selected
        if name.startswith(("docs/", "licenses/"))
    }
    approved.update({name: source for name, source in STATIC_PAYLOAD.items() if source in selected})
    allowed = RUNTIME_FILES | approved.keys()
    for directory in ("desktop", "licenses", "desktop/licenses"):
        if linked(root / directory):
            return [(directory, "linked package directory")]
    for directory in ("licenses", "desktop/licenses"):
        allowed |= dependency_notices(root, directory)
    allowed_dirs = {
        parent.as_posix() for name in allowed for parent in PurePosixPath(name).parents
    } | {"docs", "desktop", "licenses", "desktop/licenses"}
    findings = []

    def fail_walk(error):
        raise error

    for folder, dirs, filenames in os.walk(root, onerror=fail_walk):
        folder = Path(folder)
        for item in dirs[:]:
            path = folder / item
            name = path.relative_to(root).as_posix()
            if linked(path):
                finding = "linked package directory"
            elif name not in allowed_dirs:
                finding = "unexpected payload directory"
            else:
                finding = check_entry(name, path.read_bytes, directory=True)
            if finding:
                dirs.remove(item)
                findings.append((name, finding))
        for item in filenames:
            path = folder / item
            name = path.relative_to(root).as_posix()
            source = source_root / approved[name] if name in approved else None
            if linked(path) or not path.is_file():
                finding = "linked or non-regular payload file"
            elif name not in allowed:
                finding = "unexpected payload file"
            elif source is not None and (
                linked(source)
                or not source.resolve().is_relative_to(source_root.resolve())
                or path.read_bytes() != source.read_bytes()
            ):
                finding = "payload differs from selected source"
            else:
                finding = check_entry(name, path.read_bytes)
            if finding:
                findings.append((name, finding))
    return findings


def copy_package_inputs(root, destination, *, include_untracked=False):
    names = [name for name in source_names(root, include_untracked=include_untracked)
             if name.startswith(("docs/", "licenses/")) and (root / name).is_file()]
    findings = check_sources(root, names)
    if findings:
        return findings
    for name in names:
        target = destination / name
        if linked(target) or not target.resolve().is_relative_to(destination.resolve()):
            return [(name, "linked package destination")]
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(root / name, target)
    return []


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--archive", type=Path, help="Check a release ZIP")
    mode.add_argument("--copy-package-inputs", type=Path, help="Copy public docs and license inputs")
    mode.add_argument("--check-payload", type=Path, help="Check an installer or portable payload")
    parser.add_argument("--include-untracked", action="store_true")
    parser.add_argument("--show-locations", action="store_true", help="For local use only")
    args = parser.parse_args()
    try:
        if args.archive:
            findings = check_archive(args.archive)
        elif args.check_payload:
            findings = check_payload(args.check_payload, ROOT, include_untracked=args.include_untracked)
        elif args.copy_package_inputs:
            findings = copy_package_inputs(ROOT, args.copy_package_inputs,
                                           include_untracked=args.include_untracked)
        else:
            findings = check_sources(ROOT, source_names(ROOT, include_untracked=args.include_untracked))
    except (OSError, RuntimeError, ValueError, TypeError, KeyError,
            subprocess.SubprocessError, zipfile.BadZipFile):
        print("Public source check could not complete.")
        return 2
    for name, reason in findings:
        print(f"{name!r}: {reason}" if args.show_locations else reason)
    if findings:
        print(f"Public source check blocked {len(findings)} entries.")
        return 1
    print("Public source check passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
