"""Package the three release binaries for apibond's owned Windows runtime."""

from argparse import ArgumentParser
from hashlib import file_digest
import json
from pathlib import Path
import shutil
import sys
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]


def sha256(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("release")
    parser.add_argument("--app-bin-dir", type=Path, required=True)
    parser.add_argument("--server-exe", type=Path, required=True)
    parser.add_argument("--server-sha256")
    parser.add_argument("--live-dir", type=Path, default=ROOT / "work/live")
    args = parser.parse_args()
    if args.release in ("", ".", "..") or Path(args.release).name != args.release:
        parser.error("release must be a single directory name")

    releases = args.live_dir.resolve() / "releases"
    destination = releases / args.release
    if destination.exists():
        raise FileExistsError(destination)
    files = {name: args.app_bin_dir / name for name in ("apibond-gateway.exe", "apibond-worker.exe")}
    files["ruvent-server.exe"] = args.server_exe
    hashes = {name: sha256(source) for name, source in files.items()}
    if args.server_sha256 and hashes["ruvent-server.exe"] != args.server_sha256.lower():
        raise ValueError("event server checksum differs from the requested build")

    staging = releases / f".{args.release}.{uuid4().hex}"
    staging.mkdir(parents=True)
    for name, source in files.items():
        copy = staging / name
        shutil.copy2(source, copy)
        if sha256(copy) != hashes[name]:
            raise RuntimeError(f"{name} changed while packaging")
    with (staging / "binaries.json").open("x", encoding="utf-8", newline="\n") as file:
        json.dump(hashes, file, indent=2)
        file.write("\n")
    staging.rename(destination)
    print(destination)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, RuntimeError) as error:
        sys.exit(str(error))
