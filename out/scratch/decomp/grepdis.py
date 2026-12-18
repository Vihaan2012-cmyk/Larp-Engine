# Disassembles all of .text in pieces and prints instructions matching a regex (with N lines before): grepdis.py <regex> [before]
import re, struct, sys
from capstone import Cs, CS_ARCH_X86, CS_MODE_64
exe = 'E:/LarpEngine/GTA6.Xbox.v1.0.2.1/game_scarlett_master.exe'
pattern = re.compile(sys.argv[1]); before = int(sys.argv[2]) if len(sys.argv) > 2 else 0
md = Cs(CS_ARCH_X86, CS_MODE_64); md.skipdata = True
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
        piece = 4 << 20
        for start in range(0, rawsize, piece):
            f.seek(raw + start); data = f.read(min(piece, rawsize - start))
            ring = []
            for i in md.disasm(data, va + start):
                line = f"{i.address:#x}: {i.mnemonic} {i.op_str}"
                if pattern.search(line):
                    print('\n'.join(ring[-before:] + [line]) if before else line)
                    if before: print('--')
                ring.append(line)
                if len(ring) > 16: ring.pop(0)
