# Reads bytes of the game exe at an RVA: rva.py <rva hex> <count> [u32|u64|hex]
import struct, sys
path = 'E:/LarpEngine/GTA6.Xbox.v1.0.2.1/game_scarlett_master.exe'
with open(path, 'rb') as f:
    head = f.read(0x1000)
    pe = struct.unpack_from('<I', head, 0x3C)[0]
    n = struct.unpack_from('<H', head, pe + 6)[0]
    opt = struct.unpack_from('<H', head, pe + 20)[0]
    sections = [struct.unpack_from('<8sIIII', head, pe + 24 + opt + 40 * k) for k in range(n)]
    def read(rva, count):
        for name, vsize, va, rsize, raw in sections:
            if va <= rva < va + max(vsize, rsize):
                f.seek(raw + rva - va)
                return f.read(count)
        raise SystemExit(f'rva {rva:#x} not in a section')
    rva, count = int(sys.argv[1], 16), int(sys.argv[2])
    data = read(rva, count)
    kind = sys.argv[3] if len(sys.argv) > 3 else 'u32'
    if kind == 'u32':
        print(' '.join(f'{x:#x}' for x in struct.unpack(f'<{count // 4}I', data)))
    elif kind == 'u64':
        print(' '.join(f'{x:#x}' for x in struct.unpack(f'<{count // 8}Q', data)))
    else:
        print(data.hex())
