# Finds direct calls and jumps (E8/E9 rel32) and rip-relative references to RVA targets: callers.py <rva hex>...
import struct, sys
exe = 'E:/LarpEngine/GTA6.Xbox.v1.0.2.1/game_scarlett_master.exe'
targets = {int(a, 16) for a in sys.argv[1:]}
with open(exe, 'rb') as f:
    f.seek(0x3c); pe = struct.unpack('<I', f.read(4))[0]
    f.seek(pe + 6); n = struct.unpack('<H', f.read(2))[0]
    f.seek(pe + 20); opt = struct.unpack('<H', f.read(2))[0]
    f.seek(pe + 24 + opt)
    secs = [f.read(40) for _ in range(n)]
    for s in secs:
        name = s[:8].rstrip(b'\0'); vsize, va, rawsize, raw = struct.unpack('<IIII', s[8:24])
        if name != b'.text':
            continue
        piece = 16 << 20
        for start in range(0, rawsize, piece):
            f.seek(raw + start); data = f.read(min(piece + 8, rawsize - start))
            for k in range(min(piece, len(data) - 5)):
                b = data[k]
                if b in (0xE8, 0xE9):
                    rel = struct.unpack_from('<i', data, k + 1)[0]
                    at = va + start + k
                    if at + 5 + rel in targets:
                        print(f"{'call' if b == 0xE8 else 'jmp'} at {at:#x} -> {at + 5 + rel:#x}")
