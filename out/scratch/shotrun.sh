#!/bin/sh
# One run of $1 seconds with env from the caller, frames saved at the times given after it; prints each image's mean.
cd /e/LarpEngine
secs=$1; shift
(sh out/scratch/try.sh $secs 5 > /dev/null 2>&1 &)
prev=0
for t in "$@"; do sleep $((t - prev)); prev=$t; touch GTA6.Xbox.v1.0.2.1/larp-shot.request; done
sleep $((secs - prev + 8))
python - <<'PY'
import glob, os
from PIL import Image, ImageStat
for p in sorted(glob.glob('E:/LarpEngine/GTA6.Xbox.v1.0.2.1/larp-shot-*.bmp')):
    im = Image.open(p); s = ImageStat.Stat(im.convert('RGBA')); n = os.path.basename(p)[:-4]
    print(n, [round(x, 1) for x in s.mean])
    (im.convert('RGB').resize((960, 540)) if im.width * 9 == im.height * 16 else im.convert('RGB')).save(f'E:/LarpEngine/out/scratch/shots/{n}.png')
    if im.width == 3840: im.convert('RGB').crop((3100, 1990, 3840, 2130)).save(f'E:/LarpEngine/out/scratch/shots/{n}-row.png')
    os.remove(p)
PY
