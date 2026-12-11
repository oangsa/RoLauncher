"""Exercise source packaging with retained private files and working-tree edits."""
import importlib.util
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import zipfile
from public_source import check_archive, check_payload, check_sources, copy_package_inputs, source_names

spec = importlib.util.spec_from_file_location("source_package", Path(__file__).with_name("package-development-source.py"))
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

with tempfile.TemporaryDirectory() as temporary:
    root = Path(temporary) / "repo"
    root.mkdir()
    def git(*args):
        subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True)
    git("init")
    (root / "internal.md").write_text("Private design")
    git("add", "internal.md")
    git("rm", "--cached", "internal.md")
    (root / ".gitignore").write_text("internal.md\n.env\n")
    (root / ".env").write_text("Synthetic private configuration")
    (root / "AGENTS.md").write_text("Repository instructions")
    git("add", "AGENTS.md", ".gitignore")
    (root / "AGENTS.md").write_text("Current working-tree instructions")
    (root / "new-source.rs").write_text("fn main() {}")
    os.utime(root / "new-source.rs", (0, 0))
    output = Path(temporary) / "source.zip"
    module.package(root, output)
    assert not check_archive(output)
    with zipfile.ZipFile(output) as archive:
        assert set(archive.namelist()) == {".gitignore", "AGENTS.md", "new-source.rs"}
        assert archive.read("AGENTS.md") == b"Current working-tree instructions"
        assert archive.read("new-source.rs") == b"fn main() {}"
    assert (root / "internal.md").is_file()

    (root / "docs").mkdir()
    (root / "licenses").mkdir()
    (root / "docs" / "guide.md").write_text("Public guide\n")
    (root / "docs" / ".env").write_text("Local fixture\n")
    (root / "licenses" / "NOTICE.txt").write_text("Public dependency notice\n")
    (root / "licenses" / ".env").write_text("Local fixture\n")
    (root / "docs" / "draft.md").write_text("Untracked guide\n")
    git("add", "docs/guide.md", "licenses/NOTICE.txt")
    distribution = Path(temporary) / "distribution"
    assert not copy_package_inputs(root, distribution)
    assert {path.relative_to(distribution).as_posix() for path in distribution.rglob("*") if path.is_file()} == {
        "docs/guide.md", "licenses/NOTICE.txt",
    }
    assert not copy_package_inputs(root, distribution, include_untracked=True)
    assert (distribution / "docs" / "draft.md").is_file()
    notice_dir = distribution / "licenses" / "test-dependency-1.0.0"
    notice_dir.mkdir()
    (notice_dir / "COPYING").write_text("Generated dependency notice")
    (distribution / "licenses" / "dependencies.json").write_text(json.dumps([
        {"name": "test-dependency", "version": "1.0.0", "notices": ["COPYING"]},
    ]))
    assert not check_payload(distribution, root, include_untracked=True)
    assert check_payload(distribution, root) == [("docs/draft.md", "unexpected payload file")]

    (root / ".gitignore").write_text("internal.md\n.env\nnotes.md\n")
    (root / "docs" / "notes.md").write_text("Local notes")
    (distribution / "docs" / "notes.md").write_text("Stale local notes")
    (distribution / "docs" / "guide.md").write_text("Unreviewed replacement")
    (distribution / "AGENTS.md").write_text("Stale instructions")
    (notice_dir / "untracked.txt").write_text("Unlisted dependency file")
    assert dict(check_payload(distribution, root, include_untracked=True)) == {
        "AGENTS.md": "payload differs from selected source",
        "docs/notes.md": "unexpected payload file",
        "docs/guide.md": "payload differs from selected source",
        "licenses/test-dependency-1.0.0/untracked.txt": "unexpected payload file",
    }

    (root / "candidate").mkdir()
    (root / "candidate" / "private.md").write_bytes("Visibility: internal\n".encode("utf-16"))
    (root / "candidate" / "acceptance-report.md").write_text("Synthetic example\n")
    (root / "candidate" / "guide.md").write_text("[record](https://example.invalid/docs/check-evidence/screen.png)\n")
    git("add", "candidate/acceptance-report.md")
    assert len(check_sources(root, source_names(root))) == 1
    assert len(check_sources(root, source_names(root, include_untracked=True))) == 3
    try:
        module.package(root, Path(temporary) / "blocked.zip")
    except SystemExit:
        assert not (Path(temporary) / "blocked.zip").exists()
    else:
        raise AssertionError("Restricted file entered the development package")

    direct = Path(temporary) / "direct.zip"
    with zipfile.ZipFile(direct, "x") as archive:
        archive.writestr("docs/check-evidence/screen.png", "fixture")
        archive.writestr("docs/guide.md", "Public instructions\n")
        archive.writestr("THIRD_PARTY_NOTICES.md", "Example dependency attribution\n")
        archive.writestr("../unsafe.md", "fixture")
        archive.writestr("docs/.private/", "")
        archive.writestr("docs/guide.md. ", "address aliases")
        archive.writestr("docs/AuX.tar.gz", "device alias")
        archive.writestr("docs/a?.md", "invalid Windows character")
        archive.writestr("docs/node/guide.md", "file parent")
        archive.writestr("docs/NODE", "parent file listed later")
        archive.writestr("docs/GUIDE.md", "duplicate on Windows")
        linked = zipfile.ZipInfo("docs/linked")
        linked.create_system = 3
        linked.external_attr = stat.S_IFLNK << 16
        archive.writestr(linked, "guide.md")
        reparse = zipfile.ZipInfo("docs/reparse/")
        reparse.create_system = 0
        reparse.external_attr = stat.FILE_ATTRIBUTE_REPARSE_POINT | stat.FILE_ATTRIBUTE_DIRECTORY
        archive.writestr(reparse, "")
    assert [name for name, _ in check_archive(direct)] == [
        "docs/check-evidence/screen.png", "../unsafe.md", "docs/.private/",
        "docs/guide.md. ", "docs/AuX.tar.gz",
        "docs/a?.md", "docs/node/guide.md", "docs/GUIDE.md", "docs/linked", "docs/reparse/",
    ]
    cli = subprocess.run(
        [sys.executable, str(Path(__file__).with_name("public_source.py")), "--archive", str(direct)],
        capture_output=True, text=True,
    )
    assert cli.returncode == 1 and not cli.stderr
    assert "Public source check blocked 10 entries." in cli.stdout
    assert "docs/" not in cli.stdout and str(direct) not in cli.stdout
print("Development source archive excludes private files and retains current source.")
