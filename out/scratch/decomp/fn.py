# Prints the decompiled code around each game RVA (its label in the function holding it): fn.py <rva hex>... [--before N] [--after N]
import bisect, pickle, sys
args = [a for a in sys.argv[1:] if not a.startswith('--') and not sys.argv[sys.argv.index(a) - 1].startswith('--')]
opt = lambda k, d: int(sys.argv[sys.argv.index(k) + 1]) if k in sys.argv else d
before, after = opt('--before', 30), opt('--after', 30)
index = pickle.load(open('E:/LarpEngine/decomp/index.pkl', 'rb'))
starts = sorted(index)
with open('E:/LarpEngine/decomp/game.c', 'rb') as c:
    for a in args:
        rva = int(a, 16)
        k = bisect.bisect_right(starts, rva) - 1
        start = index[starts[k]]
        c.seek(start)
        text = c.read(2_000_000).decode('utf-8', 'replace').splitlines()
        end = next((i for i, l in enumerate(text[1:], 1) if l.startswith('uint64_t fn_')), len(text))
        text = text[:end]
        label = f'L_{rva:x}:'
        at = next((i for i, l in enumerate(text) if l.strip().startswith(label)), None)
        print(f'=== {a} in fn_{starts[k]:x} ({end} lines), label at line {at}')
        if at is None:
            at = 0
        print('\n'.join(text[max(0, at - before):at + after]))
