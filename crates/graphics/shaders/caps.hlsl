// Key caps over the game's button icons (`icons`): one quad a cap, placed by the icon's own position rows and
// coloured by its colour transform, as the game's fill programs do. The art is premultiplied RGBA8 in a raw
// buffer, each glyph a cell twice as wide as tall with its whole mip chain; sampled trilinearly.

struct Cap
{
    float4 row0;    // clip x = x * row0.x + y * row0.y + row0.w, over the icon's local square (+-32765)
    float4 row1;    // clip y likewise
    float4 add;     // the colour transform: colour * mul + add
    float4 mul;
    uint art;       // view heap index of the art (raw)
    uint cell;      // byte offset of the cap's first level
    uint size;      // texels high at the first level (twice that wide), a power of two
    uint levels;
    float scale;    // the quad's half height in local units
    float aspect;   // the glyph's width over its height (at most 2)
};

ConstantBuffer<Cap> c : register(b0);

struct Corner
{
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

Corner vs(uint id : SV_VertexID)
{
    const float2 corners[6] = { float2(-1, -1), float2(1, -1), float2(-1, 1), float2(-1, 1), float2(1, -1), float2(1, 1) };
    float2 k = corners[id];
    float2 local = k * c.scale * float2(c.aspect, 1);
    Corner o;
    o.position = float4(local.x * c.row0.x + local.y * c.row0.y + c.row0.w, local.x * c.row1.x + local.y * c.row1.y + c.row1.w, 0, 1);
    o.uv = float2(0.5 + k.x * c.aspect / 4, 0.5 + k.y / 2);
    return o;
}

float4 texel(ByteAddressBuffer art, uint level, int2 p)
{
    uint high = c.size >> level;
    uint wide = 2 * high;
    uint before = 8 * (c.size * c.size - high * high) / 3;
    p = clamp(p, 0, int2(wide, high) - 1);
    uint v = art.Load(c.cell + 4 * (before + p.y * wide + p.x));
    return float4(v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0xFF, v >> 24) / 255.0;
}

float4 bilinear(ByteAddressBuffer art, uint level, float2 uv)
{
    float high = float(c.size >> level);
    float2 at = uv * float2(2 * high, high) - 0.5;
    int2 p = int2(floor(at));
    float2 f = at - floor(at);
    return lerp(lerp(texel(art, level, p), texel(art, level, p + int2(1, 0)), f.x), lerp(texel(art, level, p + int2(0, 1)), texel(art, level, p + int2(1, 1)), f.x), f.y);
}

float4 ps(Corner i) : SV_Target
{
    ByteAddressBuffer art = ResourceDescriptorHeap[c.art];
    float2 texels = float2(2 * c.size, c.size);
    float2 dx = ddx(i.uv) * texels;
    float2 dy = ddy(i.uv) * texels;
    float lod = clamp(log2(max(max(length(dx), length(dy)), 1e-6)), 0, float(c.levels - 1));
    uint low = uint(floor(lod));
    uint high = min(low + 1, c.levels - 1);
    float4 pm = lerp(bilinear(art, low, i.uv), bilinear(art, high, i.uv), lod - floor(lod));
    float3 colour = pm.a > 0 ? pm.rgb / pm.a : 0;
    return float4(saturate(colour * c.mul.rgb + c.add.rgb), saturate(c.mul.a + c.add.a) * pm.a);
}
