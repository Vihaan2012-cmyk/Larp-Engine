# Compiles the runtime's own compute shaders (crates/graphics/shaders/*.hlsl) to DXIL beside them, with the DXC the
# Vulkan SDK ships (no validator: graphics signs them with shader_compiler's digest when it loads them).
#   python tools/build_shaders.py [path to dxc.exe]
import glob, os, subprocess, sys

dxc = sys.argv[1] if len(sys.argv) > 1 else 'C:/VulkanSDK/1.4.357.0/Bin/dxc.exe'
for src in glob.glob('crates/graphics/shaders/*.hlsl'):
    out = os.path.splitext(src)[0] + '.dxil'
    r = subprocess.run([dxc, '-T', 'cs_6_6', '-E', 'main', '-O3', '-Vd', '-Fo', out, src], capture_output=True, text=True)
    print(src, 'ok' if r.returncode == 0 else r.stderr)
