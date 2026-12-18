# Writes from the GDK's d3d12_xs.h:
#   crates/graphics/src/tables.rs: each console function table's methods in slot order (base tables first);
#   crates/graphics/signatures.txt: each method's return and parameter types, which larp's build checks every
#     method we write against (see crates/graphics/build.rs).
#   python tools/gen_function_tables.py <path to d3d12_xs.h>
import re, sys

text = open(sys.argv[1], encoding='utf-8', errors='replace').read()
lines = text.splitlines()
tables = {}
signatures = {}

SAL = re.compile(r'\b_(?:In|Out|Inout|Outptr|COM_Outptr|Field|Reserved|Ret|Deref|Pre|Post|Out_writes|In_reads|Inout_updates|When|Always|Return_type_success|Success|Check_return)\w*(?:\((?:[^()]|\([^()]*\))*\))?')


def clean(param):
    p = SAL.sub('', param)
    p = re.sub(r'\s+', ' ', p).strip()
    p = re.sub(r'\bconst\b', '', p).strip()
    if p in ('', 'void'):
        return None
    array = re.search(r'\s*\[[^\]]*\]$', p)
    p = p[:array.start()] if array else p
    m = re.match(r'^(.*?)([A-Za-z_]\w*)$', p)
    ty = m.group(1).strip() if m and m.group(1).strip() else p
    ty = re.sub(r'\s+', ' ', ty).replace(' *', '*').strip()
    return ty + '*' if array else ty


def params(body):
    out, depth, cur = [], 0, ''
    for ch in body:
        if ch == '(':
            depth += 1
        elif ch == ')':
            depth -= 1
        if ch == ',' and depth == 0:
            out.append(cur)
            cur = ''
        else:
            cur += ch
    out.append(cur)
    return [t for t in (clean(p) for p in out) if t]


for i, line in enumerate(lines):
    m = re.match(r'^\s*struct (\w+)_Function_Table\s*$', line)
    if not m:
        continue
    name = m.group(1)
    body = []
    for l in lines[i + 2:]:
        if l.strip() == '};':
            break
        body.append(l)
    entries = []
    joined = re.sub(r'//[^\n]*', '', '\n'.join(body))
    for b in re.finditer(r'^\s*(\w+)_Function_Table\s+\w+;', joined, re.M):
        entries.append((b.start(), 'base', b.group(1)))
    for f in re.finditer(r'([\w\s\*]+?)\s*\(\s*(?:D3DAPI|WINAPI|STDMETHODCALLTYPE)\s*\*\s*(\w+)\)\s*\(', joined):
        depth, k = 1, f.end()
        while depth:
            depth += {'(': 1, ')': -1}.get(joined[k], 0)
            k += 1
        ret = re.sub(r'\s+', ' ', f.group(1)).strip()
        entries.append((f.start(), 'method', f.group(2)))
        signatures[(name, f.group(2))] = (ret, params(joined[f.end():k - 1]))
    tables[name] = [(k, v) for _, k, v in sorted(entries)]


def flat(name):
    out = []
    for kind, value in tables[name]:
        out.extend(flat(value) if kind == 'base' else [(name, value)])
    return out


wanted = [n for n in tables if n.startswith(('D3D12', 'GraphicsUnknown', 'D3D10Blob', 'DXGI'))]
with open('crates/graphics/src/tables.rs', 'w', newline='\n') as f:
    f.write('//! The console D3D12 objects\' function tables: each method in slot order (generated from the GDK\'s\n')
    f.write('//! d3d12_xs.h by tools/gen_function_tables.py; do not edit).\n\n#![allow(dead_code)]\n\n')
    for n in wanted:
        methods = [m for _, m in flat(n)]
        const = re.sub(r'(?<!^)(?=[A-Z])', '_', n).upper().replace('D3_D12', 'D3D12').replace('D3_D10', 'D3D10').replace('D_X_G_I', 'DXGI')
        f.write(f'pub const {const}: &[&str] = &[\n')
        for k in range(0, len(methods), 6):
            f.write('    ' + ' '.join(f'"{x}",' for x in methods[k:k + 6]) + '\n')
        f.write('];\n\n')

with open('crates/graphics/signatures.txt', 'w', newline='\n') as f:
    f.write('# table method | return | parameters (the object first), from d3d12_xs.h by tools/gen_function_tables.py\n')
    for n in wanted:
        for owner, m in flat(n):
            ret, ps = signatures[(owner, m)]
            f.write(f'{n} {m} | {ret} | {", ".join(ps)}\n')
print(len(wanted), 'tables;', ', '.join(f'{n} {len(flat(n))}' for n in wanted if n in ('D3D12Device11', 'D3D12GraphicsCommandList8', 'D3D12CommandQueue', 'GraphicsUnknown', 'D3D12Resource')))

# crates/graphics/src/interfaces.rs: every console interface's IID and base, for QueryInterface.
interfaces = []
for m in re.finditer(r'^D3DINTERFACE\((\w+),\s*([0-9a-fA-F,\s]+)\)(?:\s*:\s*public\s+(\w+))?', text, re.M):
    g = [int(x, 16) for x in m.group(2).replace(' ', '').split(',')]
    raw = g[0].to_bytes(4, 'little') + g[1].to_bytes(2, 'little') + g[2].to_bytes(2, 'little') + bytes(g[3:])
    interfaces.append((m.group(1), raw, m.group(3) or ''))
with open('crates/graphics/src/interfaces.rs', 'w', newline='\n') as f:
    f.write('//! The console\'s D3D12 interfaces: name, IID (as its 16 bytes) and base interface (generated from the GDK\'s\n')
    f.write('//! d3d12_xs.h by tools/gen_function_tables.py; do not edit).\n\n')
    f.write('pub const INTERFACES: &[(&str, [u8; 16], &str)] = &[\n')
    for name, raw, base in interfaces:
        f.write(f'    ("{name}", [{", ".join(f"0x{b:02x}" for b in raw)}], "{base}"),\n')
    f.write('];\n')
print(len(interfaces), 'interfaces')
