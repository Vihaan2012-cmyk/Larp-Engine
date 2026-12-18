# Finds byte stores to [reg + disp32] for a displacement: mov byte [r+disp], imm8 (C6) or reg8 (88), any REX: stores.py <disp hex>
import struct, sys
exe = 'E:/LarpEngine/GTA6.Xbox.v1.0.2.1/game_scarlett_master.exe'
disp = struct.pack('<I', int(sys.argv[1], 16))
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
            f.seek(raw + start); data = f.read(min(piece + 16, rawsize - start))
            k = data.find(disp, 2)
            while 0 <= k < piece:
                op, modrm = data[k - 2], data[k - 1]
                if op in (0xC6, 0x88, 0x86) and modrm >> 6 == 2 and modrm & 7 != 4:
                    at = va + start + k - 2
                    if op == 0xC6:
                        print(f"{at:#x} mov byte [r{modrm & 7}+disp], {data[k + 4]}")
                    else:
                        print(f"{at:#x} {'xchg' if op == 0x86 else 'mov'} byte [r{modrm & 7}+disp], reg{(modrm >> 3) & 7}")
                k = data.find(disp, k + 1)
