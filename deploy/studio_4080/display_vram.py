"""Apibond host policy for Studio image and video inference on the display GPU."""

import ctypes
import functools
import threading
from pathlib import Path

DISPLAY = "79caabbe-c843-631f-3cea-9c01e652c78c"
COMPUTE = "38e6dbac-fee5-ac16-62d4-cfacbe02f8ed"
MIB = 1 << 20
MAX_MODEL = 10240
DESKTOP = 4096
RESERVE = 3072
DRIVER_MARGIN = 512
_lock = threading.Lock()
_limits = {}


def budget_mib(total, free, reserved):
    # Only the current allocator's reservations are reclaimable by this process.
    available = min(total - DESKTOP, free + reserved)
    return max(0, min(MAX_MODEL, available - RESERVE - DRIVER_MARGIN))


def protected(device):
    import torch

    if device is None:
        device = torch.cuda.current_device()
    elif not isinstance(device, int):
        parsed = torch.device(device)
        if parsed.type != "cuda":
            return False
        device = parsed.index if parsed.index is not None else torch.cuda.current_device()
    props = torch.cuda.get_device_properties(device)
    return str(props.uuid).lower().removeprefix("gpu-") == DISPLAY or "RTX 4080" in props.name


@functools.cache
def _claim_display():
    # A second Studio process must not get a second independent allocator budget.
    import msvcrt

    handle = (Path.home() / ".unsloth" / "studio" / "display-vram.lock").open("a+b")
    handle.seek(0)
    try:
        msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
    except OSError as exc:
        handle.close()
        raise RuntimeError("Another Studio process owns the RTX 4080 budget") from exc
    return handle


class _Memory(ctypes.Structure):
    _fields_ = [(field, ctypes.c_ulonglong) for field in ("total", "free", "used")]


@functools.cache
def _nvml():
    dll = ctypes.WinDLL("nvml.dll", winmode=0x800)  # System32
    handle = ctypes.c_void_p()
    if dll.nvmlInit_v2() or dll.nvmlDeviceGetHandleByUUID(
        ("GPU-" + DISPLAY).encode("ascii"), ctypes.byref(handle)
    ):
        raise RuntimeError("Cannot identify the display GPU in NVML")
    return dll, handle


def _free_mib():
    dll, handle = _nvml()
    memory = _Memory()
    if dll.nvmlDeviceGetMemoryInfo(handle, ctypes.byref(memory)) or not memory.total:
        raise RuntimeError("Cannot read display GPU memory")
    return memory.free // MIB


def enforce(owner):
    import torch
    from loggers import get_logger

    cuda = torch.cuda
    with _lock:
        for index in range(cuda.device_count()):
            if not protected(index):
                continue
            _claim_display()
            props = cuda.get_device_properties(index)
            if str(props.uuid).lower().removeprefix("gpu-") != DISPLAY:
                raise RuntimeError("RTX 4080 UUID changed, review the Studio VRAM policy")
            free, total = cuda.mem_get_info(index)
            reserved = cuda.memory_reserved(index) // MIB
            free = min(free // MIB, _free_mib())
            cap = budget_mib(total // MIB, free, reserved)
            # A zero fraction can mean unlimited on some allocators.
            fraction = max(1, cap) * MIB / total
            cuda.set_per_process_memory_fraction(fraction, index)
            actual = cuda.get_per_process_memory_fraction(index)
            if abs(actual - fraction) > 1e-7:
                raise RuntimeError("Studio could not enforce the RTX 4080 allocator cap")
            _limits[index] = cap
            get_logger(__name__).info(
                "display_vram %s cuda:%d RTX 4080 cap=%d MiB free=%d MiB reserved=%d MiB",
                owner, index, cap, free, reserved,
            )
            if cap == 0 or reserved > cap:
                raise RuntimeError("RTX 4080 display reserve exhausted, refusing media work")


def room_mib(index, free, total, *, planner_reserve=0):
    """Cap placement and ranking as well as actual allocations."""
    if free is None or total is None or not protected(index):
        return free
    import torch

    if index is None:
        index = torch.cuda.current_device()
    reserved = torch.cuda.memory_reserved(index) // MIB
    free = min(free, _free_mib())
    limit = min(budget_mib(total, free, reserved), _limits.get(index, MAX_MODEL))
    # Credit only the reserve that Studio itself subtracts after this reading.
    return min(free, max(0, limit - reserved) + planner_reserve)


def native_env(env):
    # sd.cpp allocates outside PyTorch. Never expose the display GPU to it.
    mask = env.get("CUDA_VISIBLE_DEVICES")
    entries = None if mask is None else mask.split(",")
    if entries is not None and not any(
        entry.strip() == "GPU-" + COMPUTE or
        (entry.strip() == "0" and env.get("CUDA_DEVICE_ORDER") == "PCI_BUS_ID")
        for entry in entries
    ):
        env["CUDA_VISIBLE_DEVICES"] = ""
    else:
        env["CUDA_VISIBLE_DEVICES"] = "GPU-" + COMPUTE
