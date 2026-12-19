#!/bin/sh
# One 30 s run leaving out the pipelines named by $1, with a frame saved at 26 s; prints each saved image's mean.
cd /e/LarpEngine
(LARP_INSPECT=1 LARP_SKIP="$1" LARP_MOVIE_OVERLAY=0 sh out/scratch/try.sh 30 5 > /dev/null 2>&1 &)
sleep 26
touch GTA6.Xbox.v1.0.2.1/larp-shot.request
sleep 10
python - "$1" <<'PY'
import glob, os, sys
from PIL import Image, ImageStat
tag = sys.argv[1].replace(' ', '_')
for p in sorted(glob.glob('E:/LarpEngine/GTA6.Xbox.v1.0.2.1/larp-shot-*.bmp')):
    im = Image.open(p); s = ImageStat.Stat(im.convert('RGBA')); n = os.path.basename(p)[:-4]
    print(n, [round(x, 1) for x in s.mean])
    im.convert('RGB').resize((480, 270)).save(f'E:/LarpEngine/out/scratch/shots/skip-{tag}-{n}.png')
    os.remove(p)
PY
