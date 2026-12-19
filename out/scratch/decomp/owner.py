# Prints the function (exception-table start, chained fragments resolved) holding each RVA: owner.py <rva hex>...
import bisect, struct, sys

EXE = 'E:/LarpEngine/GTA6.Xbox.v1.0.2.1/game_scarlett_master.exe'

with open(EXE, 'rb') as f:
    head = f.read(0x1000)
    pe = struct.unpack_from('<I', head, 0x3C)[0]
    count = struct.unpack_from('<H', head, pe + 6)[0]
    opt = struct.unpack_from('<H', head, pe + 20)[0]
    pdata_rva, pdata_size = struct.unpack_from('<II', head, pe + 24 + 0x70 + 3 * 8)
    sections = [struct.unpack_from('<IIII', head, pe + 24 + opt + 40 * k + 8) for k in range(count)]

    def offset(rva):
        return next((raw + rva - va for vsize, va, rawsize, raw in sections if va <= rva < va + max(vsize, rawsize)), None)

    f.seek(offset(pdata_rva))
    pdata = f.read(pdata_size)
    entries = [struct.unpack_from('<III', pdata, k) for k in range(0, len(pdata) - 11, 12)]
    begins = [e[0] for e in entries]

    def parent(k):
        b, _, info = entries[k]
        for _ in range(32):
            f.seek(offset(info & ~1))
            u = f.read(4 + 2 * 256 + 12)
            if not (u[0] >> 3) & 4:
                return b
            b, _, info = struct.unpack_from('<III', u, 4 + 2 * ((u[2] + 1) & ~1))
        return b

    for a in sys.argv[1:]:
        rva = int(a, 16)
        k = bisect.bisect_right(begins, rva) - 1
        print(f'{rva:#x} in fn_{parent(k):x} (+{rva - parent(k):#x})')
