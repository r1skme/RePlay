"""Generate licenses/RustCrates.txt from the actual locked dependency graph.
Run after cargo fetch --locked. No network calls and no changes to Cargo.lock.
"""
from __future__ import annotations

import argparse
import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEST = ROOT / "licenses" / "RustCrates.txt"


def collect() -> str:
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--offline", "--locked"],
        cwd=ROOT,
    ))
    groups: dict[str, list[str]] = {}
    deps = sorted((p for p in metadata["packages"] if p["source"]),
                  key=lambda p: (p["name"], p["version"]))
    for dep in deps:
        name, ver, expression = dep["name"], dep["version"], dep["license"]
        base = Path(dep["manifest_path"]).parent
        available = {p.name.upper(): p for p in base.iterdir() if p.is_file()}
        if expression not in {
            "MIT", "Zlib", "MIT/Apache-2.0", "MIT OR Apache-2.0", "Unlicense OR MIT",
            "(MIT OR Apache-2.0) AND ISC", "(MIT OR Apache-2.0) AND Unicode-3.0",
        }:
            raise ValueError(f"Review licensing of {name} {ver}: {expression}")
        if name == "qrcodegen":
            source = (base / "src" / "lib.rs").read_text(encoding="utf-8")
            license_text = source[:source.index("*/") + 2]
            assert "Project Nayuki" in license_text and "MIT License" in license_text
        else:
            notices = ["LICENSE-MIT" if "LICENSE-MIT" in available else "LICENSE"]
            for file in ("LICENSE-ISC", "LICENSE-UNICODE", "COPYRIGHT"):
                if file in available:
                    notices.append(file)
            license_text = "\n\n".join(
                available[file].read_text(encoding="utf-8-sig").strip() for file in notices
            )
        clean = "\n".join(line.rstrip() for line in license_text.strip().splitlines())
        groups.setdefault(clean, []).append(f"{name} {ver}   ({expression})")

    sections = [
        "RePlay · Third-party Rust dependencies\n\n"
        "Package versions and license expressions are taken from Cargo.lock and package metadata.\n"
        "For packages offering alternatives, the MIT text is reproduced below.\n"
        "Additional notices accompany components that require them. These components remain\n"
        "under their respective licenses, independently of the RePlay license."
    ]
    for text, names in groups.items():
        sections.append("\n".join(names) + "\n\n" + text)
    return ("\n\n" + "-" * 76 + "\n\n").join(sections) + "\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    generated = collect()
    if args.check:
        if DEST.read_text(encoding="utf-8") != generated:
            raise SystemExit("Rust notices differ. Please run python tools/notices.py")
    else:
        DEST.write_bytes(generated.encode("utf-8"))
