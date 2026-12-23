"""Install or check the local Studio media policy. Stop on an unknown upstream layout."""

import argparse
import datetime
import hashlib
import json
import os
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
STUDIO = Path.home() / ".unsloth/studio/unsloth_studio/Lib/site-packages/studio/backend"
INFERENCE = STUDIO / "core/inference"
BACKUPS = HERE.parents[1] / "work/reports/studio-4080"
POLICY = "apibond_display_vram.py"
IMPORT = "from . import apibond_display_vram as display_vram"

# Each insertion has a unique anchor in Studio 2026.12.8. Leave unrelated local patches intact.
PATCHES = {
    "diffusion_memory.py": [
        ("            outer = _BUDGET_SCOPE.get()",
         f"            {IMPORT}\n"
         '            if fn.__name__ in ("begin_load", "load_pipeline", "begin_generate", "generate"):\n'
         "                display_vram.enforce(owner)\n"
         "            outer = _BUDGET_SCOPE.get()"),
        ('        if kind == "unified_memory" and not _torch_is_rocm(torch):',
         f"        {IMPORT}\n"
         "        free_mib = display_vram.room_mib(ordinal, free_mib, total_mib, planner_reserve=2048)\n"
         '        if kind == "unified_memory" and not _torch_is_rocm(torch):'),
    ],
    "diffusion_multigpu.py": [
        ("def _free_total_mib(ordinal: int) -> tuple[Optional[int], Optional[int]]:",
         "def _free_total_mib(ordinal: int) -> tuple[Optional[int], Optional[int]]:\n"
         f"    {IMPORT}\n"
         "    free, total = _raw_free_total_mib(ordinal)\n"
         "    return display_vram.room_mib(ordinal, free, total, planner_reserve=1024), total\n\n\n"
         "def _raw_free_total_mib(ordinal: int) -> tuple[Optional[int], Optional[int]]:"),
    ],
    "diffusion_device.py": [
        ("            free, total = torch.cuda.mem_get_info(ordinal)",
         "            free, total = torch.cuda.mem_get_info(ordinal)\n"
         f"            {IMPORT}\n"
         "            free = display_vram.room_mib(ordinal, free >> 20, total >> 20) << 20"),
        ("        free_by_ordinal[visible.index(index)] = free_bytes",
         f"        {IMPORT}\n"
         "        free_by_ordinal[visible.index(index)] = display_vram.room_mib(\n"
         "            visible.index(index), int(free_bytes) >> 20, int(float(total) * 1024)\n"
         "        ) << 20"),
    ],
    "video_stream_residency.py": [
        ("        cap = card_cap_mib(",
         f"        {IMPORT}\n"
         "        if display_vram.protected(index):\n"
         "            return None  # Keep the permanent cap out of the temporary _CAPS map.\n"
         "        cap = card_cap_mib("),
        ("    return int(free), int(total), phys << 20",
         f"    {IMPORT}\n"
         "    free = display_vram.room_mib(dev.index, int(free) >> 20, int(total) >> 20) << 20\n"
         "    return int(free), int(total), phys << 20"),
    ],
    "video_ltx25.py": [
        ("    client = Ltx25TextEncoderClient(",
         f"    {IMPORT}\n"
         '    if str(device).startswith("cuda") and display_vram.protected(device):\n'
         '        device, resident, bind_device = "cpu", False, False\n'
         "    client = Ltx25TextEncoderClient("),
    ],
    "sd_cpp_engine.py": [
        ("        run_env = runtime_env(self._require_binary(), base)",
         "        run_env = runtime_env(self._require_binary(), base)\n"
         f"        {IMPORT}\n"
         "        display_vram.native_env(run_env)"),
    ],
    "sd_cpp_server.py": [
        ("                run_env.update(env)",
         "                run_env.update(env)\n"
         f"            {IMPORT}\n"
         "            display_vram.native_env(run_env)"),
    ],
}


def render(name, data):
    if name == POLICY:
        return (HERE / "display_vram.py").read_bytes()
    text = data.decode("utf-8")
    newline = "\r\n" if "\r\n" in text else "\n"
    for old, new in PATCHES[name]:
        new = new.replace("\n", newline)
        if text.count(new) == 1:
            continue
        if text.count(old) != 1:
            raise ValueError(f"Unexpected Studio build in {name} at {old.strip()}")
        text = text.replace(old, new)
    return text.encode("utf-8")


def digest(data):
    return None if data is None else hashlib.sha256(data).hexdigest()


def replace(path, before, after):
    if (path.read_bytes() if path.exists() else None) != before:
        raise RuntimeError(f"Concurrent edit in {path}")
    if after is None:
        path.unlink()
        return
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        f.write(after)
    os.replace(f.name, path)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--apply", action="store_true", help="Default is a read-only check")
    args = parser.parse_args()
    changes = {}
    for name in (POLICY, *PATCHES):
        path = INFERENCE / name
        before = None if name == POLICY and not path.exists() else path.read_bytes()
        after = render(name, before)
        compile(after, str(path), "exec")
        if after != before:
            changes[name] = (before, after)
    if not changes:
        print("Studio display policy matches", INFERENCE)
        return
    print("Pending", list(changes))
    if not args.apply:
        raise SystemExit(1)
    backup = BACKUPS / datetime.datetime.now().strftime("%Y%m%d-%H%M%S-%f")
    backup.mkdir(parents=True)
    hashes = {}
    for name, (before, after) in changes.items():
        if before is not None:
            (backup / name).write_bytes(before)
            if (backup / name).read_bytes() != before:
                raise RuntimeError(f"Backup verification failed for {name}")
        hashes[name] = {"original": digest(before), "installed": digest(after)}
    (backup / "hashes.json").write_text(json.dumps(hashes, indent=2), encoding="utf-8")
    print("Backup", backup)
    applied = []
    try:
        for name, (before, after) in changes.items():
            replace(INFERENCE / name, before, after)
            applied.append(name)
    except BaseException:
        for name in reversed(applied):
            before, after = changes[name]
            replace(INFERENCE / name, after, before)
        raise
    print("Restart the main Studio instance to load the changes.")


if __name__ == "__main__":
    main()
