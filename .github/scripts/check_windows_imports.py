#!/usr/bin/env python3
"""Check that Windows programs only need DLLs that they come with or that
every Windows has.

A build machine has more installed than a new computer (the Visual C++ runtime,
for example), so a missing DLL goes unnoticed there, and the program doesn't
start for the people who install it.
"""

import struct
import sys
from pathlib import Path

# DLLs of Windows itself (10 and later), as far as DeepWork needs them. The
# builds of pull requests name more than releases do: they're less optimized,
# so unused functions stay in.
SYSTEM = {
    name if "." in name else f"{name}.dll"
    for name in """
    advapi32 bcrypt bcryptprimitives cfgmgr32 combase comctl32 comdlg32 crypt32 d3d11
    d3d12 dcomp dnsapi dwmapi dwrite dxgi fwpuclnt gdi32 gdiplus hid imm32 iphlpapi
    kernel32 mmdevapi msimg32 ntdll ole32 oleaut32 opengl32 propsys rpcrt4 setupapi
    shcore shell32 shlwapi user32 userenv usp10 winmm winspool.drv ws2_32 wtsapi32
    """.split()
}


def imports(path):
    """The DLLs that a program or DLL names, also those that it only loads on
    first use."""
    data = path.read_bytes()
    if data[:2] != b"MZ":
        return
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != b"PE\0\0":
        return
    sections, optional_size = struct.unpack_from("<H12xH", data, pe + 6)
    optional = pe + 24
    plus = struct.unpack_from("<H", data, optional)[0] == 0x20B
    directories = optional + (112 if plus else 96)
    count = struct.unpack_from("<I", data, directories - 4)[0]
    table = [
        struct.unpack_from("<4I", data, optional + optional_size + 40 * i + 8)
        for i in range(sections)
    ]

    def offset(rva):
        for size, start, raw_size, raw in table:
            if start <= rva < start + max(size, raw_size):
                return rva - start + raw
        raise ValueError(f"{path}: address {rva:#x} is in no section")

    def text(rva):
        start = offset(rva)
        return data[start : data.index(b"\0", start)].decode("ascii")

    # Imports: 20 bytes each, the name at 12. Delayed imports: 32 bytes, at 4.
    for directory, size, name_at in ((1, 20, 12), (13, 32, 4)):
        if directory >= count:
            continue
        rva = struct.unpack_from("<I", data, directories + 8 * directory)[0]
        if not rva:
            continue
        entry = offset(rva)
        while name := struct.unpack_from("<I", data, entry + name_at)[0]:
            yield text(name)
            entry += size


def missing(folder):
    """(file, DLL) for each DLL that neither `folder` nor Windows has."""
    files = [
        p
        for p in sorted(folder.rglob("*"))
        if p.is_file() and p.suffix.lower() in {".exe", ".dll"}
    ]
    if not files:
        raise SystemExit(f"{folder}: no programs or DLLs")
    ours = {p.name.lower() for p in files}
    for path in files:
        for name in imports(path):
            dll = name.lower()
            if dll in ours or dll in SYSTEM or dll.startswith(("api-ms-win-", "ext-ms-win-")):
                continue
            yield path.relative_to(folder), name


def main():
    if len(sys.argv) != 2:
        raise SystemExit(f"usage: {sys.argv[0]} FOLDER")
    found = list(missing(Path(sys.argv[1])))
    for path, name in found:
        print(f"{path}: needs {name}, which a new Windows may not have")
    if found:
        raise SystemExit(1)
    print("Every DLL comes with the programs or with Windows.")


if __name__ == "__main__":
    main()
