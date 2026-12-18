# Disassembles the game exe at RVAs: dis.py <rva hex> [count] — reads only the section bytes it needs.
import struct, sys, capstone
exe = 'E:/LarpEngine/GTA6.Xbox.v1.0.2.1/game_scarlett_master.exe'
rva, count = int(sys.argv[1], 16), int(sys.argv[2]) if len(sys.argv) > 2 else 30
with open(exe, 'rb') as f:
    f.seek(0x3c); pe = struct.unpack('<I', f.read(4))[0]
    f.seek(pe + 6); n = struct.unpack('<H', f.read(2))[0]
    f.seek(pe + 20); opt = struct.unpack('<H', f.read(2))[0]
    f.seek(pe + 24 + opt)
    for _ in range(n):
        s = f.read(40)
        va, vs, raw, rawsize = struct.unpack('<IIII', s[8:24])[0:1] + struct.unpack('<I', s[8:12]) + struct.unpack('<I', s[20:24]) + struct.unpack('<I', s[16:20])
        va = struct.unpack('<I', s[12:16])[0]; vsize = struct.unpack('<I', s[8:12])[0]
        if va <= rva < va + max(vsize, rawsize):
            here = f.tell()
            f.seek(raw + rva - va); code = f.read(count * 15)
            md = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_64)
            for k, i in enumerate(md.disasm(code, 0x140000000 + rva)):
                if k >= count: break
                print(f'{i.address - 0x140000000:#x}: {i.mnemonic} {i.op_str}')
            break
