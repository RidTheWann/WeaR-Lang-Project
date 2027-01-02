#!/usr/bin/env python3
"""Puts a Windows program around a runtime that a C compiler for Linux has made with kilat_win.h, so that run.py can
test it with wine. The compiler does this in crates/wear-backend-native/src/stub/pe.rs.

usage: elf2pe.py program.elf program.exe
The ELF file has to be linked at 0x401000.
"""
import struct
import sys

BASE, PAGE, ALIGN = 0x400000, 0x1000, 0x200


def up(n, to):
    return (n + to - 1) // to * to


def convert(elf):
    """The bytes of the ELF file as a program for Windows."""
    entry, phoff, shoff = struct.unpack_from("<QQQ", elf, 24)
    phsize, phnum, shsize, shnum = struct.unpack_from("<HHHH", elf, 54)
    parts = []  # of the file that are loaded: address, size in memory, bytes, is it code?
    for i in range(phnum):
        kind, flags, at, vaddr, _, size, memory = struct.unpack_from("<IIQQQQQ", elf, phoff + i * phsize)
        if kind == 1 and memory:
            parts.append((vaddr, memory, elf[at:at + size], not flags & 2))
    sections = [struct.unpack_from("<IIQQQQII", elf, shoff + i * shsize) for i in range(shnum)]
    symbols = {}
    for _, kind, _, _, at, size, link, _ in sections:
        if kind == 2:
            names = sections[link][4]
            for i in range(at, at + size, 24):
                name, _, _, value, length = struct.unpack_from("<IBxHQQ", elf, i)
                start = names + name
                symbols[elf[start:elf.index(0, start)].decode()] = value, length

    def read(name):
        address, size = symbols[name]
        for vaddr, _, data, _ in parts:
            if vaddr <= address < vaddr + len(data):
                return data[address - vaddr:address - vaddr + size]
        raise ValueError(f"{name} is not in the file")

    # Each section starts at a page, and the next one right behind it.
    images = []  # name, address in the image, size in memory, bytes, flags
    for code in True, False:
        chosen = [p for p in parts if p[3] == code]
        start = min(p[0] for p in chosen) // PAGE * PAGE
        data = bytearray()
        for vaddr, _, part, _ in sorted(chosen):
            data += bytes(vaddr - start - len(data)) + part
        end = max(p[0] + p[1] for p in chosen)
        name, flags = (b".text", 0x60000020) if code else (b".data", 0xC0000040)
        images.append([name, start - BASE, end - start, data, flags])
    images[0][2] = images[1][1] - images[0][1]

    # The names of what the loader has to find. The addresses go into wrk_import_table.
    place = symbols["wrk_import_table"][0] - BASE
    start = up(images[1][1] + images[1][2], PAGE)
    libraries = []
    texts = read("wrk_import_names").split(b"\0")[:-1]
    while texts:
        end = texts.index(b"")
        libraries.append((texts[0], texts[1:end]))
        texts = texts[end + 1:]
    table = 20 * (len(libraries) + 1)
    lookups = table + sum(8 * (len(functions) + 1) for _, functions in libraries)
    directory, lookup, names = b"", b"", b""
    for library, functions in libraries:
        directory += struct.pack("<IIIII", start + table + len(lookup), 0, 0, start + lookups + len(names), place)
        place += 8 * (len(functions) + 1)
        names += library + b"\0"
        names += bytes(len(names) % 2)
        for function in functions:
            lookup += struct.pack("<Q", start + lookups + len(names))
            names += b"\0\0" + function + b"\0"
            names += bytes(len(names) % 2)
        lookup += bytes(8)
    imports = directory + bytes(20) + lookup + names
    images.append([b".idata", start, len(imports), imports, 0x40000040])
    images[1][2] = start - images[1][1]

    headers = up(64 + 24 + 240 + 40 * len(images), ALIGN)
    size = up(start + len(imports), PAGE)
    dos = b"MZ" + bytes(58) + struct.pack("<I", 64)
    coff = b"PE\0\0" + struct.pack("<HHIIIHH", 0x8664, len(images), 0, 0, 0, 240, 0x23)
    optional = struct.pack("<HBBIIIII", 0x20B, 1, 0, up(len(images[0][3]), ALIGN), 0, 0, entry - BASE, images[0][1])
    optional += struct.pack("<QIIHHHHHHIIIIHH", BASE, PAGE, ALIGN, 6, 0, 0, 0, 6, 0, 0, size, headers, 0, 3, 0x8100)
    optional += struct.pack("<QQQQII", 128 << 20, 64 << 10, 1 << 20, 1 << 12, 0, 16)
    optional += bytes(8) + struct.pack("<II", start, table) + bytes(14 * 8)
    table, body = b"", b""
    for name, address, memory, data, flags in images:
        raw = up(len(data), ALIGN)
        table += struct.pack("<8sIIIIIIHHI", name, memory, address, raw, headers + len(body), 0, 0, 0, 0, flags)
        body += bytes(data) + bytes(raw - len(data))
    head = dos + coff + optional + table
    return head + bytes(headers - len(head)) + body


if __name__ == "__main__":
    with open(sys.argv[1], "rb") as f:
        image = convert(f.read())
    with open(sys.argv[2], "wb") as f:
        f.write(image)
