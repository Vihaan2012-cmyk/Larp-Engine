# Why did a game function never run? Walks back from it through a step-by-step trace (larp-trace.bin):
#   why.py <larp-trace.bin> <rva hex>... [--cover cover.tsv] [--depth N]
# For each function: its direct callers; in each caller that ran, the conditional branches that went the way that
# cannot reach the call; for each such branch, the compare that decided it and, operand by operand, where the
# value came from (the instruction that last changed a register, the traced write to a memory address, or, when
# nothing traced wrote it, the code anywhere that writes that field and whether it ever ran). Callers that never ran
# are asked the same question, down to --depth.
import bisect, collections, json, os, re, struct, sys

import numpy as np
from capstone import CS_ARCH_X86, CS_MODE_64, Cs
from capstone import x86 as X

EXE = 'E:/LarpEngine/GTA6.Xbox.v1.0.2.1/game_scarlett_master.exe'
CACHE = 'E:/LarpEngine/out/scratch/decomp/why-cache'
PIECE = 16 << 20
NAMES = ['rax', 'rcx', 'rdx', 'rbx', 'rsp', 'rbp', 'rsi', 'rdi', 'r8', 'r9', 'r10', 'r11', 'r12', 'r13', 'r14', 'r15', 'rip']
LEGACY = {'a': 'rax', 'c': 'rcx', 'd': 'rdx', 'b': 'rbx'}


def full(name):
    """The 64-bit register (record column) a register name is part of, or None."""
    if name in NAMES:
        return NAMES.index(name)
    m = re.fullmatch(r'(r\d+)[dwb]?', name)
    if m:
        return NAMES.index(m.group(1))
    m = re.fullmatch(r'e?([abcd])[xlh]', name)
    if m:
        return NAMES.index(LEGACY[m.group(1)])
    m = re.fullmatch(r'e?(sp|bp|si|di)l?', name)
    if m:
        return NAMES.index('r' + m.group(1))
    if name in ('eip', 'ip'):
        return 16
    return None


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


class Image:
    def __init__(self):
        with open(EXE, 'rb') as f:
            head = f.read(0x1000)
            pe = struct.unpack_from('<I', head, 0x3C)[0]
            count = struct.unpack_from('<H', head, pe + 6)[0]
            opt = struct.unpack_from('<H', head, pe + 20)[0]
            pdata_rva, pdata_size = struct.unpack_from('<II', head, pe + 24 + 0x70 + 3 * 8)
            self.image_base = struct.unpack_from('<Q', head, pe + 24 + 0x18)[0]
            self.sections = [struct.unpack_from('<IIII', head, pe + 24 + opt + 40 * k + 8) + (head[pe + 24 + opt + 40 * k: pe + 24 + opt + 40 * k + 8].rstrip(b'\0'),) for k in range(count)]
            text = next(s for s in self.sections if s[4] == b'.text')
            self.text_va = text[1]
            self.text = read(f, text[3], text[2])
            pdata = read(f, self.offset(pdata_rva), pdata_size)
            e = np.frombuffer(pdata[:len(pdata) // 12 * 12], dtype='<u4').reshape(-1, 3)
            e = e[e[:, 0] != 0]
            e = e[np.argsort(e[:, 0], kind='stable')]
            self.begins = e[:, 0].astype(np.int64)
            self.ends = e[:, 1].astype(np.int64)
            self.infos = e[:, 2].astype(np.int64)
            self.f = open(EXE, 'rb')
        self.parents = {}
        self.cs = Cs(CS_ARCH_X86, CS_MODE_64)
        self.cs.detail = True
        self.decoded = {}

    def offset(self, rva):
        return next((raw + rva - va for vsize, va, rawsize, raw, _ in self.sections if va <= rva < va + max(vsize, rawsize)), None)

    def owner(self, rva):
        k = int(np.searchsorted(self.begins, rva, side='right')) - 1
        if k < 0:
            return None
        if rva >= self.ends[k]:
            # A leaf function the exception table leaves out: it starts after the padding before it.
            a = rva
            while a > self.ends[k] and self.text[a - 1 - self.text_va] != 0xCC:
                a -= 1
            return a
        if k in self.parents:
            return self.parents[k]
        b, info = int(self.begins[k]), int(self.infos[k])
        for _ in range(32):
            self.f.seek(self.offset(info & ~1))
            u = self.f.read(4 + 2 * 256 + 12)
            if not (u[0] >> 3) & 4:
                break
            b, _, info = struct.unpack_from('<III', u, 4 + 2 * ((u[2] + 1) & ~1))
        self.parents[k] = b
        return b

    def table_slots(self, fn):
        """Addresses (rva) of 8-byte pointers to fn in the data sections."""
        if not hasattr(self, 'words'):
            self.words = []
            for vsize, va, rawsize, raw, name in self.sections:
                if name in (b'.rdata', b'.data') and rawsize:
                    self.words.append((va, np.frombuffer(read(self.f, raw, rawsize // 8 * 8), dtype='<u8')))
        out = []
        for va, words in self.words:
            for k in np.nonzero(words == np.uint64(self.image_base + fn))[0]:
                out.append(va + 8 * int(k))
        return out

    def is_start(self, rva):
        k = int(np.searchsorted(self.begins, rva))
        return k < len(self.begins) and self.begins[k] == rva and self.owner(rva) == rva

    def insn(self, rva):
        if rva not in self.decoded:
            at = rva - self.text_va
            got = next(self.cs.disasm(self.text[at:at + 16], rva), None) if 0 <= at < len(self.text) else None
            self.decoded[rva] = got
        return self.decoded[rva]

    def direct_callers(self):
        """(site, target, kind) for every E8/E9 rel32 in .text, cached."""
        path = CACHE + '/direct.npz'
        if os.path.exists(path):
            z = np.load(path)
            return z['site'], z['target'], z['call']
        t = np.frombuffer(self.text, dtype=np.uint8)
        sites, targets, calls = [], [], []
        for start in range(0, len(t) - 5, PIECE):
            piece = t[start:min(start + PIECE + 5, len(t))]
            k = np.nonzero((piece[:-4] == 0xE8) | (piece[:-4] == 0xE9))[0]
            rel = piece[k + 1].astype(np.int64) | piece[k + 2].astype(np.int64) << 8 | piece[k + 3].astype(np.int64) << 16 | piece[k + 4].astype(np.int64) << 24
            rel = np.where(rel >= 1 << 31, rel - (1 << 32), rel)
            site = k + start + self.text_va
            sites.append(site)
            targets.append(site + 5 + rel)
            calls.append(piece[k] == 0xE8)
        site, target, call = np.concatenate(sites), np.concatenate(targets), np.concatenate(calls)
        keep = (target >= self.text_va) & (target < self.text_va + len(self.text))
        os.makedirs(CACHE, exist_ok=True)
        np.savez(path, site=site[keep], target=target[keep], call=call[keep])
        return site[keep], target[keep], call[keep]

    def field_writers(self, disp):
        """Instructions anywhere in .text that write memory at [reg + disp], cached per displacement."""
        path = f'{CACHE}/writes-{disp:x}.json'
        if os.path.exists(path):
            return json.load(open(path))
        lite = Cs(CS_ARCH_X86, CS_MODE_64)
        lite.skipdata = True
        pattern = re.compile(r'^(?:byte|word|dword|qword|xmmword|ymmword) ptr \[r\w+ \+ ' + re.escape(hex(disp)) + r'\],')
        writes = ('mov', 'or', 'and', 'add', 'sub', 'inc', 'dec', 'xchg', 'lock', 'vmov', 'movs', 'set', 'xor', 'bts', 'btr', 'cmpxchg', 'xadd', 'neg', 'not')
        found = []
        step = 1 << 20
        for start in range(0, len(self.text), step):
            for address, size, mnemonic, ops in lite.disasm_lite(self.text[start:start + step + 16], self.text_va + start):
                if address >= self.text_va + start + step:
                    break
                if pattern.match(ops) and mnemonic.startswith(writes) and not mnemonic.startswith('cmp'):
                    found.append([address, f'{mnemonic} {ops}'])
        os.makedirs(CACHE, exist_ok=True)
        json.dump(found, open(path, 'w'))
        return found


class Trace:
    def __init__(self, path, image):
        with open(path, 'rb') as f:
            magic, base, count, words = struct.unpack('<8sQQQ', f.read(32))
            assert magic == b'LARPTRC1', magic
            data = read(f, 32, count * words * 8)
        self.base = base
        self.r = np.frombuffer(data, dtype='<u8').reshape(-1, words)
        self.rip = (self.r[:, 16] - np.uint64(base)).astype(np.int64)
        self.image = image
        self.by_rip = collections.defaultdict(list)
        order = np.argsort(self.rip, kind='stable')
        uniq, first = np.unique(self.rip[order], return_index=True)
        bounds = list(first) + [len(order)]
        self.steps_at = {int(u): order[bounds[k]:bounds[k + 1]] for k, u in enumerate(uniq)}
        self.ran_functions = collections.Counter()
        for u, steps in self.steps_at.items():
            o = image.owner(u)
            if o is not None:
                self.ran_functions[o] += len(steps)
        self._writes()
        self.wrote = np.zeros((len(self.rip), 17), dtype=bool)
        for rva, at in self.steps_at.items():
            i = image.insn(rva)
            if i is None:
                continue
            try:
                _, written = i.regs_access()
            except Exception:
                continue
            for reg in written:
                col = full(i.reg_name(reg))
                if col is not None and col < 16:
                    self.wrote[at, col] = True
        self._indirect()

    def address(self, op, steps, insn):
        m = op.mem
        if m.segment != 0:
            return None
        total = np.full(len(steps), m.disp & 0xFFFFFFFFFFFFFFFF, dtype=np.uint64)
        for reg, scale in ((m.base, 1), (m.index, m.scale)):
            if reg == 0:
                continue
            name = self.image.cs.reg_name(reg)
            if name == 'rip':
                total += np.uint64(self.base + insn.address + insn.size)
                continue
            col = full(name)
            if col is None:
                return None
            total += self.r[steps, col] * np.uint64(scale)
        return total

    def _writes(self):
        steps, addresses, sizes = [], [], []
        for rva, at in self.steps_at.items():
            i = self.image.insn(rva)
            if i is None:
                continue
            for op in i.operands:
                if op.type == X.X86_OP_MEM and op.access & 2:
                    a = self.address(op, at, i)
                    if a is not None:
                        steps.append(at)
                        addresses.append(a)
                        sizes.append(np.full(len(at), op.size, dtype=np.int64))
        s = np.concatenate(steps)
        order = np.argsort(s, kind='stable')
        self.w_step, self.w_addr, self.w_size = s[order], np.concatenate(addresses)[order], np.concatenate(sizes)[order]

    def _indirect(self):
        """Executed `call [reg + disp]` sites: (site, disp) and per function the vtables seen at its sites."""
        self.indirect = []
        self.vtables = collections.defaultdict(set)
        for rva, at in self.steps_at.items():
            i = self.image.insn(rva)
            if i is None or i.mnemonic not in ('call', 'jmp') or not i.operands:
                continue
            op = i.operands[0]
            if op.type == X.X86_OP_MEM:
                m = op.mem
                if m.index or not m.base:
                    continue
                col = full(i.reg_name(m.base))
                if col is None or col == 16:
                    continue
                disp, seen = m.disp, {int(v) - self.base for v in np.unique(self.r[at, col])}
            elif op.type == X.X86_OP_REG and i.mnemonic == 'call':
                # call reg: the table read that loaded it (mov reg, [table + disp]).
                col = full(i.reg_name(op.reg))
                disp, seen = None, set()
                for k in at[:64]:
                    w = np.nonzero(self.wrote[max(0, k - 32):k, col])[0]
                    if not len(w):
                        continue
                    j = max(0, k - 32) + int(w[-1])
                    load = self.image.insn(int(self.rip[j]))
                    if load is None or load.mnemonic != 'mov' or len(load.operands) != 2 or load.operands[1].type != X.X86_OP_MEM:
                        continue
                    m = load.operands[1].mem
                    tcol = full(load.reg_name(m.base)) if m.base else None
                    if m.index or tcol is None or tcol == 16:
                        continue
                    disp = m.disp
                    seen.add(int(self.r[j, tcol]) - self.base)
                if disp is None:
                    continue
            else:
                continue
            self.indirect.append((rva, disp, seen))
            self.vtables[self.image.owner(rva)] |= seen

    def last_write(self, address, size, before):
        k = int(np.searchsorted(self.w_step, before))
        a = self.w_addr[:k].astype(np.int64)
        hit = np.nonzero((a < address + size) & (a + self.w_size[:k] > address))[0]
        return int(self.w_step[hit[-1]]) if len(hit) else None

    def changed(self, col, k):
        """The last step before k that wrote register col, or after which it changed (code outside the game)."""
        diff = np.nonzero(self.r[:k, col] != self.r[k, col])[0]
        wrote = np.nonzero(self.wrote[:k, col])[0]
        found = [int(x[-1]) for x in (diff, wrote) if len(x)]
        return max(found) if found else None

    def text(self, k):
        rva = int(self.rip[k])
        i = self.image.insn(rva)
        return f'{rva:#x} {i.mnemonic} {i.op_str}' if i else f'{rva:#x} ?'


def successors(i):
    if i is None:
        return []
    group = set(i.groups)
    if X.X86_GRP_RET in group or i.mnemonic in ('int3', 'ud2', 'hlt'):
        return []
    out = []
    target = i.operands[0].imm if i.operands and i.operands[0].type == X.X86_OP_IMM else None
    if X.X86_GRP_JUMP in group:
        if target is not None:
            out.append(target)
        if i.mnemonic != 'jmp':
            out.append(i.address + i.size)
        return out
    return [i.address + i.size]


def graph(image, start):
    """The function's instructions reached from its start (tail jumps to other functions end a path)."""
    edges, todo, seen = {}, [start], set()
    while todo:
        a = todo.pop()
        if a in seen:
            continue
        seen.add(a)
        i = image.insn(a)
        out = [s for s in successors(i) if not (s != start and image.is_start(s) and X.X86_GRP_JUMP in set(i.groups))]
        edges[a] = out
        todo.extend(out)
    return edges


def distances(edges, goal):
    """Instructions on the way to goal and how many steps each is from it."""
    back = collections.defaultdict(list)
    for a, outs in edges.items():
        for b in outs:
            back[b].append(a)
    far, todo = {goal: 0}, collections.deque([goal])
    while todo:
        a = todo.popleft()
        for p in back[a]:
            if p not in far:
                far[p] = far[a] + 1
                todo.append(p)
    return far


class Why:
    def __init__(self, trace, image, cover, depth):
        self.t, self.image, self.cover, self.depth = trace, image, cover, depth
        self.site, self.target, self.call = image.direct_callers()
        self.asked = set()
        self.leaves = []

    def ever(self, fn):
        if self.t.ran_functions.get(fn):
            return f'ran {self.t.ran_functions[fn]} steps in trace'
        return f'ran in cover at {self.cover[fn]} ms' if fn in self.cover else 'never ran (trace or cover)'

    def say(self, level, text):
        print('  ' * level + text)

    def function(self, fn, level=0):
        if fn in self.asked:
            self.say(level, f'fn_{fn:x}: (above)')
            return
        self.asked.add(fn)
        self.say(level, f'fn_{fn:x}: {self.ever(fn)}')
        if self.t.ran_functions.get(fn) or level >= self.depth:
            return
        sites = self.site[self.target == fn]
        if not len(sites) or self.image.table_slots(fn):
            self.tables(fn, level + 1)
        for s in sites:
            caller = self.image.owner(int(s))
            if caller is None:
                continue
            self.say(level + 1, f'called at {int(s):#x} in fn_{caller:x}: {self.ever(caller)}')
            if self.t.ran_functions.get(caller):
                self.diverged(caller, int(s), level + 2)
            else:
                self.function(caller, level + 2)

    def tables(self, fn, level):
        slots = self.image.table_slots(fn)
        if not slots:
            self.say(level, 'no direct callers and no table holds it')
            self.leaves.append((level, f'fn_{fn:x}: no callers found'))
            return
        found = False
        for rva, disp, seen in self.t.indirect:
            owner = self.image.owner(rva)
            known = self.t.vtables[owner]
            hits = [t for t in slots if t - disp in known and t - disp in seen] or [t for t in slots if t - disp in known]
            if not hits:
                continue
            found = True
            self.say(level, f'virtual call at {rva:#x} in fn_{owner:x} (slot +{disp:#x}; that function handles the object whose table {hits[0] - disp:#x} holds fn_{fn:x}): saw tables {", ".join(hex(v) for v in sorted(seen)[:4])}')
            self.diverged(owner, rva, level + 1)
        for owner, known in list(self.t.vtables.items()):
            wanted = {t - v: v for t in slots for v in known if 0 <= t - v < 0x1000}
            if not wanted or owner is None:
                continue
            edges = graph(self.image, owner)
            for a in sorted(edges):
                i = self.image.insn(a)
                if i is None or not i.operands:
                    continue
                site = None
                op = i.operands[0]
                if i.mnemonic == 'call' and op.type == X.X86_OP_MEM and op.mem.disp in wanted and not op.mem.index:
                    site, disp = a, op.mem.disp
                elif i.mnemonic == 'mov' and len(i.operands) == 2 and i.operands[1].type == X.X86_OP_MEM and i.operands[1].mem.disp in wanted and op.type == X.X86_OP_REG:
                    reg, b = op.reg, a
                    for _ in range(4):
                        nxt = edges.get(b, [])
                        if len(nxt) != 1:
                            break
                        b = nxt[0]
                        j = self.image.insn(b)
                        if j is not None and j.mnemonic == 'call' and j.operands and j.operands[0].type == X.X86_OP_REG and j.operands[0].reg == reg:
                            site, disp = b, i.operands[1].mem.disp
                            break
                if site is None or site in self.t.steps_at:
                    continue
                found = True
                self.say(level, f'virtual call at {site:#x} in fn_{owner:x} (slot +{disp:#x} of table {wanted[disp]:#x}, which holds fn_{fn:x}) never ran')
                self.diverged(owner, site, level + 1)
        if not found:
            self.say(level, f'held in tables at {", ".join(hex(t) for t in slots[:6])}; no traced code calls that slot on such an object')
            self.leaves.append((level, f'fn_{fn:x}: only through tables, slot never called in trace'))

    def diverged(self, fn, site, level):
        edges = graph(self.image, fn)
        if site not in edges:
            self.say(level, f'{site:#x} not reached from fn_{fn:x} start in the static graph')
            return
        far = distances(edges, site)
        never = 1 << 30
        found = {}
        for a in far:
            i = self.image.insn(a)
            if i is None or X.X86_GRP_JUMP not in set(i.groups) or i.mnemonic == 'jmp':
                continue
            outs = edges.get(a, [])
            if len(outs) != 2:
                continue
            for k in self.t.steps_at.get(a, []):
                if k + 1 >= len(self.t.rip):
                    continue
                went = int(self.t.rip[k + 1])
                other = outs[1] if went == outs[0] else outs[0] if went == outs[1] else None
                if other is not None and far.get(went, never) > far.get(other, never):
                    found.setdefault(a, []).append(int(k))
        found = dict(sorted(found.items(), key=lambda item: far[item[0]]))
        if not found:
            self.say(level, 'no branch in the trace turned away from the call (it may not have run past an early return or call)')
            return
        for a, steps in found.items():
            k = steps[-1]
            self.say(level, f'turned away at {self.t.text(k)} ({len(steps)} times, {far[a]} instructions from the call; last at step {k})')
            setter = self.flag_setter(k)
            if setter is None:
                self.say(level + 1, 'no compare found before it')
                continue
            self.say(level + 1, f'decided by {self.t.text(setter)}')
            self.operands(setter, level + 2, 3)

    def flag_setter(self, k):
        for j in range(k - 1, max(k - 64, -1), -1):
            i = self.image.insn(int(self.t.rip[j]))
            if i is None:
                continue
            _, written = i.regs_access()
            if X.X86_REG_EFLAGS in written:
                return j
        return None

    def operands(self, k, level, budget, sources=False):
        i = self.image.insn(int(self.t.rip[k]))
        if i.mnemonic == 'pop':
            address = int(self.t.r[k, 4])
            self.say(level, f'stack [rsp {address:#x}]')
            if budget:
                self.memory(address, 8, 0, k, level + 1, budget - 1, stack=True)
            return
        seen = set()
        for n, op in enumerate(i.operands):
            if sources and not op.access & 1 and op.type != X.X86_OP_IMM:
                continue
            key = (op.type, op.reg if op.type == X.X86_OP_REG else op.mem.base if op.type == X.X86_OP_MEM else op.imm, op.mem.disp if op.type == X.X86_OP_MEM else 0)
            if key in seen:
                continue
            seen.add(key)
            if op.type == X.X86_OP_REG:
                name = i.reg_name(op.reg)
                col = full(name)
                value = int(self.t.r[k, col]) if col is not None else None
                self.say(level, f'{name} = {value:#x}' if value is not None else name)
                if col is not None and budget:
                    self.register(col, k, level + 1, budget - 1)
            elif op.type == X.X86_OP_MEM:
                a = self.t.address(op, np.array([k]), i)
                if a is None:
                    self.say(level, f'[{i.op_str}] (segment)')
                    continue
                address = int(a[0])
                base = i.reg_name(op.mem.base) if op.mem.base else ''
                where = f'[{base} {int(self.t.r[k, full(base)]):#x} + {op.mem.disp:#x}]' if base and full(base) is not None and base != 'rip' else f'[{address:#x}]'
                loaded = ''
                if n == 1 and i.operands[0].type == X.X86_OP_REG and k + 1 < len(self.t.rip) and full(i.reg_name(i.operands[0].reg)) is not None:
                    loaded = f', read {int(self.t.r[k + 1, full(i.reg_name(i.operands[0].reg))]) & ((1 << (8 * op.size)) - 1):#x}'
                self.say(level, f'memory {where} = {address:#x} ({op.size} bytes{loaded})')
                if budget:
                    self.memory(address, op.size, op.mem.disp, k, level + 1, budget - 1, stack=base in ('rsp', 'rbp'))
            elif op.type == X.X86_OP_IMM:
                self.say(level, f'constant {op.imm:#x}')

    def register(self, col, k, level, budget):
        j = self.t.changed(col, k)
        if j is None:
            self.say(level, f'{NAMES[col]} unchanged since the trace began')
            return
        i = self.image.insn(int(self.t.rip[j]))
        gap = j + 1 < len(self.t.rip) and i is not None and int(self.t.rip[j + 1]) not in successors(i) + ([i.operands[0].imm] if i.operands and i.operands[0].type == X.X86_OP_IMM else [])
        self.say(level, f'set by {self.t.text(j)}' + (' (through code outside the game: a call returned it)' if gap else '') + f' at step {j}')
        if i is not None and not gap and budget:
            self.operands(j, level + 1, budget, sources=True)

    def memory(self, address, size, disp, k, level, budget, stack=False):
        w = self.t.last_write(address, size, k)
        if w is not None:
            self.say(level, f'written by {self.t.text(w)} at step {w}')
            if budget:
                if self.image.insn(int(self.t.rip[w])).mnemonic == 'push':
                    self.operands(w, level + 1, budget)
                else:
                    self.operands(w, level + 1, budget, sources=True)
            return
        if stack:
            self.say(level, 'stack slot not written by traced code')
            return
        self.say(level, 'not written by any traced code before this; code that writes this field:')
        writers = self.image.field_writers(disp & 0xFFFFFFFFFFFFFFFF) if 0 < disp < 0x100000 else []
        ranked = []
        for at, text in writers:
            if re.search(r'\[r(sp|bp) ', text):
                continue
            fn = self.image.owner(at)
            if fn is None:
                continue
            ranked.append((0 if self.t.ran_functions.get(fn) else 1 if fn in self.cover else 2, abs(at - int(self.t.rip[k])), at, fn, text))
        ranked.sort()
        for state, _, at, fn, text in ranked[:12]:
            self.say(level + 1, f'{at:#x} {text} in fn_{fn:x}: {self.ever(fn)}')
        self.say(level + 1, f'({len(ranked)} writers in all; the nearest that never ran are asked next)')
        near = [r for r in ranked if r[0] == 2][:3]
        for _, _, at, fn, _ in near:
            self.leaves.append((level, f'field +{disp:#x}: writer fn_{fn:x} never ran'))
            self.function(fn, level + 1)


def main():
    args = [a for a in sys.argv[1:]]
    opt = lambda k, d: args[args.index(k) + 1] if k in args else d
    cover_path, depth = opt('--cover', None), int(opt('--depth', 3))
    plain = [a for n, a in enumerate(args) if not a.startswith('--') and (n == 0 or not args[n - 1].startswith('--'))]
    image = Image()
    trace = Trace(plain[0], image)
    print(f'{len(trace.rip)} steps, {len(trace.steps_at)} instructions, {len(trace.ran_functions)} functions, {len(trace.w_step)} memory writes')
    cover = {}
    if cover_path:
        for line in open(cover_path):
            p = line.split('\t')
            cover[int(p[0], 16)] = int(p[1])
    why = Why(trace, image, cover, depth)
    for a in plain[1:]:
        why.function(int(a, 16))
    if why.leaves:
        print('\nwhere it ends:')
        for level, text in why.leaves:
            print(f'  (depth {level}) {text}')


main()
