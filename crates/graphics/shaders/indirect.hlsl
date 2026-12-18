// Indirect execution with root arguments: for each of the game's commands, the stages' words (the runtime's
// template with the command's root constants and views patched in, as the console's driver would put them in
// user data) and the PC's command record (root constant buffers pointing at those words, then the draw or
// dispatch arguments; a compute record holds the words themselves).

struct Params
{
    uint argsView;      // view heap index of the window holding the game's argument records
    uint argsBase;      // byte offset of the first record in it
    uint stride;        // bytes a game record
    uint countView;     // window of the count (if any)
    uint countBase;
    uint maxCount;
    uint hasCount;
    uint dataView;      // window of our data: templates, patches, words, PC records
    uint templateBase;  // stages x 52 dwords
    uint patchBase;     // patches: (record offset, stage | kind << 8, user dword, count)
    uint patchCount;
    uint stages;
    uint wordsBase;     // 256 bytes a stage a command
    uint recordsBase;   // the PC records
    uint recordStride;
    uint drawOffset;    // where the draw or dispatch arguments are in a game record
    uint drawDwords;
    uint graphics;
    uint wordsAddressLow;   // PC GPU address of wordsBase
    uint wordsAddressHigh;
};

ConstantBuffer<Params> p : register(b0);

static const uint WORDS = 56;

[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID)
{
    RWByteAddressBuffer args = ResourceDescriptorHeap[p.argsView];
    RWByteAddressBuffer data = ResourceDescriptorHeap[p.dataView];
    uint count = p.maxCount;
    if (p.hasCount != 0)
    {
        RWByteAddressBuffer counts = ResourceDescriptorHeap[p.countView];
        count = min(count, counts.Load(p.countBase));
    }
    uint k = id.x;
    if (k >= count)
        return;
    uint record = p.argsBase + k * p.stride;
    uint target = p.recordsBase + k * p.recordStride;
    for (uint s = 0; s < p.stages; s++)
    {
        uint words = p.graphics != 0 ? p.wordsBase + (k * p.stages + s) * 256 : target;
        for (uint d = 0; d < WORDS; d++)
            data.Store(words + 4 * d, data.Load(p.templateBase + 4 * (s * WORDS + d)));
        for (uint i = 0; i < p.patchCount; i++)
        {
            uint4 patch = data.Load4(p.patchBase + 16 * i);
            if ((patch.y & 0xFF) != s)
                continue;
            uint kind = patch.y >> 8;
            uint at = words + 4 * patch.z;
            if (kind == 1)
            {
                // A root constant buffer: the console's buffer descriptor for its address.
                uint low = args.Load(record + patch.x);
                uint high = args.Load(record + patch.x + 4);
                data.Store4(at, uint4(low, high | 0x00100000, 0xFFFFFFFF, 0x0002403C));
            }
            else
            {
                for (uint j = 0; j < patch.w; j++)
                    data.Store(at + 4 * j, args.Load(record + patch.x + 4 * j));
            }
        }
        if (p.graphics != 0)
        {
            uint address = p.wordsAddressLow + (k * p.stages + s) * 256;
            data.Store2(target + 8 * s, uint2(address, p.wordsAddressHigh + (address < p.wordsAddressLow ? 1 : 0)));
        }
    }
    uint draw = p.graphics != 0 ? target + 8 * p.stages : target + 4 * WORDS;
    for (uint d = 0; d < p.drawDwords; d++)
        data.Store(draw + 4 * d, args.Load(record + p.drawOffset + 4 * d));
}
