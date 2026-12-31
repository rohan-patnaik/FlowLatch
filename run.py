#!/usr/bin/env python3
"""Start an ephemeral overlay for the tested community AppImage layout."""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

APP = Path("usr/lib/wispr-flow")
HELPER = APP / "resources/Release/wispr-flow-linux-helper"
BINARY = APP / "wispr-flow"
DIGESTS = {
    Path("AppRun"): "e3eb8d68ef4aae94709779cfe57996ac73429d6b0af56723afdcda73a9726697",
    BINARY: "931b7ad5c703748f2bc045b2a997ae6bc5e54c7dae1d42916272761f3782ed49",
    APP / "resources/app.asar": "7ab067587b55e297fdbe9216975d76af660107dc2cca50c1f7c3ea287cb1da76",
    HELPER: "4a53187becdfd3c859314f69cfa8f23a484c1e37e33cf085999bb40ffb1d4d66",
}


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("build", type=Path)
    parser.add_argument("--check", action="store_true", help="stage and verify without launching")
    parser.add_argument(
        "--allow-sensitive", action="store_true",
        help="allow dictation over sensitive clipboard items for this launch; "
             "restored items may outlive their original auto-clear timer",
    )
    args = parser.parse_args()
    if os.geteuid() == 0:
        parser.error("run as your desktop user")
    vendor = Path("/opt/wispr-flow-appimage")
    for rel, expected in DIGESTS.items():
        if not (vendor / rel).is_file() or digest(vendor / rel) != expected:
            parser.error(f"unsupported community package at {rel}")
    build = args.build.resolve(strict=True)
    binary = build / "target/release/wispr-flow-linux-helper"
    if not binary.is_file() or binary.is_symlink() or not os.access(binary, os.X_OK):
        parser.error("missing local build")
    sha = digest(binary)
    with tempfile.TemporaryDirectory(dir=build, prefix="runtime-") as tmp:
        root = Path(tmp)
        (root / HELPER.parent).mkdir(parents=True)
        for folder in (APP, APP / "resources"):
            for item in (vendor / folder).iterdir():
                rel = folder / item.name
                if rel not in (BINARY, APP / "resources", HELPER.parent):
                    (root / rel).symlink_to(item)
        for rel in (Path("AppRun"), BINARY, HELPER):
            source = binary if rel == HELPER else vendor / rel
            shutil.copyfile(source, root / rel)
            (root / rel).chmod(0o700)
            if digest(root / rel) != (sha if rel == HELPER else DIGESTS[rel]):
                parser.error(f"staging mismatch at {rel}")
        print("Staged FlowLatch helper SHA-256", sha, flush=True)
        if not args.check:
            env = os.environ.copy()
            # Require explicit consent on each launch, even from a shell
            # with an old helper setting still exported.
            env.pop("FLOWLATCH_ALLOW_SENSITIVE", None)
            if args.allow_sensitive:
                env["FLOWLATCH_ALLOW_SENSITIVE"] = "1"
            return subprocess.call([str(root / "AppRun")], env=env)


if __name__ == "__main__":
    raise SystemExit(main())
