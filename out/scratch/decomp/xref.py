# Finds rip-relative references to RVA targets in the game's code: xref.py <rva hex>... (reads .text in pieces)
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
        if not struct.unpack('<I', s[36:40])[0] & 0x20000000:
            continue
        step = 16 << 20
        for start in range(0, rawsize, step):
            f.seek(raw + start); b = f.read(min(step + 8, rawsize - start))
            for i in range(0, min(step, len(b) - 4)):
                d = struct.unpack_from('<i', b, i)[0]
                for extra in (0, 1, 4):
                    t = va + start + i + 4 + extra + d
                    if t in targets:
                        print(f'{name.decode()} ref at {va + start + i:#x} (+{extra}) -> {t:#x}')
