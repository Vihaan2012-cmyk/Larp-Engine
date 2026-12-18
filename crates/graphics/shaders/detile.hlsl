// Brings one level of a texture out of the console's tiled layout into rows a D3D12 copy takes: each thread one
// element, its byte offset in the console block the XOR of its coordinates' bits the mode's pattern selects
// (AMD GFX10 swizzle equations, `textures::tiling`).

struct Params
{
    uint source;       // view heap index of the console memory's window (raw)
    uint sourceBase;   // byte offset of the level's slice in the window
    uint target;       // view heap index of the scratch buffer (raw)
    uint targetBase;   // byte offset of the rows in the scratch buffer
    uint width;        // elements
    uint height;
    uint elementDwords;
    uint rowPitch;     // bytes
    uint pitchBlocks;  // blocks a row of blocks
    uint blockLog2;
    uint blockWidth;
    uint blockHeight;
    uint tailX;        // the level's origin in the mip tail block
    uint tailY;
    uint slice;
    uint pipeBankXor;
    uint4 masks[10];   // address bit b: x bits (low 16) and y bits (high 16) in masks[b/2][2*(b%2)], z bits beside
};

ConstantBuffer<Params> p : register(b0);

uint parity(uint v) { return countbits(v) & 1; }

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= p.width || id.y >= p.height)
        return;
    uint px = id.x + p.tailX;
    uint py = id.y + p.tailY;
    uint offset = 0;
    for (uint b = 0; b < p.blockLog2; b++)
    {
        uint4 m = p.masks[b >> 1];
        uint xy = (b & 1) ? m.z : m.x;
        uint z = (b & 1) ? m.w : m.y;
        uint bit = parity(xy & 0xFFFF & px) ^ parity((xy >> 16) & py) ^ parity(z & p.slice);
        offset |= bit << b;
    }
    uint block = (id.y / p.blockHeight) * p.pitchBlocks + id.x / p.blockWidth;
    uint from = p.sourceBase + (block << p.blockLog2) + (offset ^ p.pipeBankXor);
    uint to = p.targetBase + id.y * p.rowPitch + id.x * p.elementDwords * 4;
    RWByteAddressBuffer source = ResourceDescriptorHeap[p.source];
    RWByteAddressBuffer target = ResourceDescriptorHeap[p.target];
    for (uint k = 0; k < p.elementDwords; k++)
        target.Store(to + 4 * k, source.Load(from + 4 * k));
}
