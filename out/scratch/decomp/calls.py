# Prints the code before each call through vtable offset <off> in function <fn>: calls.py <fn hex> <off hex> [--before N]
import pickle, sys
fn, off = int(sys.argv[1], 16), int(sys.argv[2], 16)
before = int(sys.argv[sys.argv.index('--before') + 1]) if '--before' in sys.argv else 14
index = pickle.load(open('E:/LarpEngine/decomp/index.pkl', 'rb'))
starts = sorted(index)
k = starts.index(fn)
with open('E:/LarpEngine/decomp/game.c', 'rb') as c:
    c.seek(index[fn])
    text = c.read(index[starts[k + 1]] - index[fn]).decode('utf-8', 'replace').splitlines()
pat = f'read_u64(rax + {off:#x}ULL)'
for i, l in enumerate(text):
    if pat in l:
        print('\n'.join(text[max(0, i - before):i + 2]))
        print('-----')
