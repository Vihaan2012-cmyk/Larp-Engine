# Finds 8-byte absolute pointers to RVAs (image base 0x140000000) in every section: ptrs.py <rva hex>...
import struct, sys
exe = 'E:/LarpEngine/GTA6.Xbox.v1.0.2.1/game_scarlett_master.exe'
targets = {struct.pack('<Q', 0x140000000 + int(a, 16)): int(a, 16) for a in sys.argv[1:]}
with open(exe, 'rb') as f:
    f.seek(0x3c); pe = struct.unpack('<I', f.read(4))[0]
    f.seek(pe + 6); n = struct.unpack('<H', f.read(2))[0]
    f.seek(pe + 20); opt = struct.unpack('<H', f.read(2))[0]
    f.seek(pe + 24 + opt)
    secs = [f.read(40) for _ in range(n)]
    for s in secs:
        name = s[:8].rstrip(b'\0'); vsize, va, rawsize, raw = struct.unpack('<IIII', s[8:24])
        piece = 16 << 20
        for start in range(0, rawsize, piece):
            f.seek(raw + start); data = f.read(min(piece, rawsize - start))
            for t, rva in targets.items():
                k = data.find(t)
                while k >= 0:
                    if k % 8 == 0:
                        print(f"{name.decode()} {va + start + k:#x} -> {rva:#x}")
                    k = data.find(t, k + 1)
