"""Archive current source files while respecting Git exclusions."""
from pathlib import Path
import sys
import zipfile
from public_source import check_sources, source_names


def package(root, output):
    root = Path(root).resolve()
    names = source_names(root, include_untracked=True)
    if check_sources(root, names):
        raise SystemExit("Development source contains restricted paths or content. "
                         "Run public_source.py --include-untracked --show-locations locally.")
    with zipfile.ZipFile(output, "x", compression=zipfile.ZIP_DEFLATED, strict_timestamps=False) as archive:
        for name in names:
            source = root / name
            if source.is_symlink() or not source.resolve().is_relative_to(root):
                raise ValueError("Source archive cannot include external or linked files")
            if source.is_file():
                archive.write(source, name)


if __name__ == "__main__":
    package(Path(__file__).resolve().parent.parent, sys.argv[1])
