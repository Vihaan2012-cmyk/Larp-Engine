# Where execution stopped on the way to a target: frontier.py <larp-cover.tsv> [--fn RVA]... [--data RVA]...
#   [--depth N] [--top N]
#
# The game's link graph is built from the executable: direct calls and tail jumps, `lea` references to functions
# (callbacks, registrations, task bodies) and pointers to functions in data (vtables, tables), each tied to the
# functions that reference the table. A data target becomes every function that reads or writes it. From the
# targets the graph is walked back through callers; the frontier is every function that never ran (per the
# coverage file from LARP_COVER=1) while something linking to it did run: where execution should have gone and
# did not. Printed nearest to the targets first, with the path down to a target.
import bisect
import collections
import struct
import sys

import numpy as np

EXE = 'E:/LarpEngine/GTA6.Xbox.v1.0.2.1/game_scarlett_master.exe'
PIECE = 16 << 20


def read(f, at, size):
    out = bytearray()
    while size > 0:
        f.seek(at)
        chunk = f.read(min(PIECE, size))
        if not chunk:
            break
        out += chunk
        at += len(chunk)
        size -= len(chunk)
    return bytes(out)


def load():
    with open(EXE, 'rb') as f:
        head = f.read(0x1000)
        pe = struct.unpack_from('<I', head, 0x3C)[0]
        count = struct.unpack_from('<H', head, pe + 6)[0]
        opt = struct.unpack_from('<H', head, pe + 20)[0]
        image = struct.unpack_from('<Q', head, pe + 24 + 0x18)[0]
        pdata_rva, pdata_size = struct.unpack_from('<II', head, pe + 24 + 0x70 + 3 * 8)
        sections = []
        for k in range(count):
            s = head[pe + 24 + opt + 40 * k: pe + 24 + opt + 40 * (k + 1)]
            name = s[:8].rstrip(b'\0').decode(errors='replace')
            vsize, va, rawsize, raw = struct.unpack_from('<IIII', s, 8)
            flags = struct.unpack_from('<I', s, 36)[0]
            sections.append((name, va, vsize, raw, rawsize, flags))

        def file_offset(rva):
            for _, va, vsize, raw, rawsize, _ in sections:
                if va <= rva < va + max(vsize, rawsize):
                    return raw + rva - va
            return None

        pdata = read(f, file_offset(pdata_rva), pdata_size)
        entries = np.frombuffer(pdata, dtype='<u4').reshape(-1, 3)
        unwind = {}
        # Chained unwind info: a fragment's entry points at its parent's; read each unwind record's head.
        for begin, end, info in entries:
            unwind[int(info)] = None
        bodies = {}
        for _, va, vsize, raw, rawsize, flags in sections:
            if flags & 0x20 and rawsize:
                bodies[va] = np.frombuffer(read(f, raw, rawsize), dtype=np.uint8)
        data = {}
        for name, va, vsize, raw, rawsize, flags in sections:
            if not flags & 0x20 and rawsize:
                data[va] = read(f, raw, rawsize)
        raw_info = {}
        for info in unwind:
            off = file_offset(info & ~1)
            if off is None:
                continue
            f.seek(off)
            raw_info[info] = f.read(4 + 2 * 256 + 12)
    return image, sections, entries, bodies, data, raw_info


def primaries(entries, raw_info):
    """Each exception-table entry's function start (fragments chained to their parent's start)."""
    parent = {}
    begins = entries[:, 0].astype(np.int64)
    by_begin = {int(b): (int(e), int(u)) for b, e, u in entries}
    for b, e, u in entries:
        b, u = int(b), int(u)
        info = raw_info.get(u)
        start = b
        seen = 0
        while info and (info[0] >> 3) & 4 and seen < 32:
            n = info[2]
            off = 4 + 2 * ((n + 1) & ~1)
            start = struct.unpack_from('<I', info, off)[0]
            info = raw_info.get(by_begin.get(start, (0, -1))[1])
            seen += 1
        parent[b] = start
    return parent


def main():
    args = sys.argv[1:]
    cover_path = args[0]
    targets_fn = [int(v, 16) for k, v in zip(args, args[1:]) if k == '--fn']
    targets_data = [int(v, 16) for k, v in zip(args, args[1:]) if k == '--data']
    depth = int(next((v for k, v in zip(args, args[1:]) if k == '--depth'), 8))
    top = int(next((v for k, v in zip(args, args[1:]) if k == '--top'), 40))

    image, sections, entries, bodies, data, raw_info = load()
    parent = primaries(entries, raw_info)
    starts = np.array(sorted(parent), dtype=np.int64)
    ends = np.array([0] * len(starts), dtype=np.int64)
    end_of = {int(b): int(e) for b, e, _ in entries}
    for k, s in enumerate(starts):
        ends[k] = end_of[int(s)]
    function_set = np.array(sorted(set(parent.values())), dtype=np.int64)

    def containing(rvas):
        k = np.searchsorted(starts, rvas, side='right') - 1
        ok = (k >= 0) & (rvas < ends[np.clip(k, 0, len(ends) - 1)])
        out = np.full(len(rvas), -1, dtype=np.int64)
        out[ok] = [parent[int(s)] for s in starts[k[ok]]]
        return out

    def is_function(rvas):
        k = np.searchsorted(function_set, rvas)
        k = np.clip(k, 0, len(function_set) - 1)
        return function_set[k] == rvas

    edges = collections.defaultdict(set)   # target -> {(source, kind)}
    lea_data = []                           # (data rva, referencing function)
    for va, body in bodies.items():
        n = len(body)
        b32 = lambda pos: (body[pos].astype(np.int64) | body[pos + 1].astype(np.int64) << 8 | body[pos + 2].astype(np.int64) << 16 | body[pos + 3].astype(np.int64) << 24)
        signed = lambda v: np.where(v >= 1 << 31, v - (1 << 32), v)
        for opcode, kind in ((0xE8, 'call'), (0xE9, 'jump')):
            pos = np.nonzero(body[:n - 5] == opcode)[0]
            target = va + pos + 5 + signed(b32(pos + 1))
            keep = is_function(target)
            src = containing(va + pos[keep])
            for s, t in zip(src, target[keep]):
                if s >= 0 and s != t:
                    edges[int(t)].add((int(s), kind))
        pos = np.nonzero((body[2:n - 4] == 0x8D) & ((body[3:n - 3] & 0xC7) == 5) & ((body[1:n - 5] == 0x48) | (body[1:n - 5] == 0x4C)))[0] + 2
        target = va + pos + 6 + signed(b32(pos + 2))
        src = containing(va + pos)
        keep = is_function(target)
        for s, t in zip(src[keep], target[keep]):
            if s >= 0:
                edges[int(t)].add((int(s), 'ref'))
        for s, t in zip(src[~keep], target[~keep]):
            if s >= 0:
                lea_data.append((int(t), int(s)))
    lea_data.sort()
    lea_addresses = [a for a, _ in lea_data]
    for va, blob in data.items():
        words = np.frombuffer(blob[: len(blob) // 8 * 8], dtype='<u8').astype(np.int64) - image
        pos = np.nonzero((words > 0) & (words < 1 << 31))[0]
        hit = pos[is_function(words[pos])]
        for p in hit:
            at = va + int(p) * 8
            k = bisect.bisect_right(lea_addresses, at) - 1
            # The table holding the pointer: the nearest address code takes with `lea` at or before it.
            while k >= 0 and at - lea_addresses[k] < 0x800:
                table = lea_addresses[k]
                for j in range(k, -1, -1):
                    if lea_addresses[j] != table:
                        break
                    edges[int(words[p])].add((lea_data[j][1], 'table %x' % table))
                break

    targets = set(targets_fn)
    for want in targets_data:
        for va, body in bodies.items():
            n = len(body)
            pos = np.nonzero((body[:n - 5] & 0xC7) == 5)[0]
            disp = (body[pos + 1].astype(np.int64) | body[pos + 2].astype(np.int64) << 8 | body[pos + 3].astype(np.int64) << 16 | body[pos + 4].astype(np.int64) << 24)
            disp = np.where(disp >= 1 << 31, disp - (1 << 32), disp)
            for extra in (0, 1, 2, 4):
                hit = pos[va + pos + 5 + extra + disp == want]
                for f in containing(va + hit):
                    if f >= 0:
                        targets.add(int(f))
    print('targets: ' + ', '.join('%x' % t for t in sorted(targets)))

    ran = {}
    caller = {}
    for line in open(cover_path):
        parts = line.split()
        if len(parts) < 4:
            continue
        rva, ms, thread, by = int(parts[0], 16), int(parts[1]), int(parts[2]), int(parts[3], 16)
        f = parent.get(rva, rva)
        ran[f] = min(ran.get(f, ms), ms)
        if by:
            c = containing(np.array([by]))[0]
            if c >= 0:
                caller.setdefault(f, int(c))
                edges[f].add((int(c), 'seen'))
    print('%d functions ran; %d links' % (len(ran), sum(len(v) for v in edges.values())))
    for t in sorted(targets):
        print('  target %x: %s' % (t, ('ran at %d ms' % ran[t]) if t in ran else 'never ran'))

    # Back from the targets, nearest first.
    down = {t: None for t in targets}
    level = {t: 0 for t in targets}
    queue = collections.deque(targets)
    frontier = []
    while queue:
        v = queue.popleft()
        if level[v] >= depth:
            continue
        for s, kind in edges.get(v, ()):
            if v not in ran and s in ran:
                frontier.append((level[v], v, s, kind))
            if s not in level and s not in ran:
                level[s] = level[v] + 1
                down[s] = v
                queue.append(s)

    def path(v):
        out = []
        while v is not None:
            out.append('%x' % v)
            v = down[v]
        return ' > '.join(out)

    seen = set()
    print('\nfrontier (never ran, linked from code that ran), nearest to a target first:')
    for lvl, v, s, kind in sorted(frontier, key=lambda x: (x[0], -ran[x[2]])):
        if (v, s) in seen:
            continue
        seen.add((v, s))
        print('  %x  <-%s-  %x (ran at %d ms)   path to target: %s' % (v, kind, s, ran[s], path(v)))
        if len(seen) >= top:
            break


main()
