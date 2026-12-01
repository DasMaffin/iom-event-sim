// Decodes GameMaker's QOI variant ("fioq" magic) to raw RGBA.
// Ported from UndertaleModTool's QoiConverter.GetImageFromSpan: the diff ops
// are two's-complement signed fields, unlike the biased ones in standard QOI.
// usage: node qoi.js <in.qoi> <out.rgba>
const fs = require('fs');

const b = fs.readFileSync(process.argv[2]);
if (b.toString('latin1', 0, 4) !== 'fioq') throw new Error('not a fioq image');
const w = b.readUInt16LE(4), h = b.readUInt16LE(6), len = b.readUInt32LE(8);
const end = 12 + len;
let pos = 12;

const out = Buffer.alloc(w * h * 4);
const index = new Uint8Array(64 * 4);
const sx = (v, bits) => (v & (1 << (bits - 1))) ? v - (1 << bits) : v;
let r = 0, g = 0, bl = 0, a = 255, run = 0;

for (let p = 0; p < out.length; p += 4) {
  if (run > 0) {
    run--;
  } else if (pos < end) {
    const b1 = b[pos++];
    if ((b1 & 0xc0) === 0x00) {            // INDEX
      const i = (b1 & 0x3f) << 2;
      r = index[i]; g = index[i + 1]; bl = index[i + 2]; a = index[i + 3];
    } else if ((b1 & 0xe0) === 0x40) {     // RUN_8
      run = b1 & 0x1f;
    } else if ((b1 & 0xe0) === 0x60) {     // RUN_16
      run = (((b1 & 0x1f) << 8) | b[pos++]) + 32;
    } else if ((b1 & 0xc0) === 0x80) {     // DIFF_8
      r += sx((b1 >> 4) & 3, 2); g += sx((b1 >> 2) & 3, 2); bl += sx(b1 & 3, 2);
    } else if ((b1 & 0xe0) === 0xc0) {     // DIFF_16
      const b2 = b[pos++];
      r += sx(b1 & 0x1f, 5); g += sx(b2 >> 4, 4); bl += sx(b2 & 0x0f, 4);
    } else if ((b1 & 0xf0) === 0xe0) {     // DIFF_24
      const m = (b1 << 16) | (b[pos++] << 8) | b[pos++];
      r += sx((m >> 15) & 31, 5); g += sx((m >> 10) & 31, 5);
      bl += sx((m >> 5) & 31, 5); a += sx(m & 31, 5);
    } else {                               // COLOR
      if (b1 & 8) r = b[pos++];
      if (b1 & 4) g = b[pos++];
      if (b1 & 2) bl = b[pos++];
      if (b1 & 1) a = b[pos++];
    }
    r &= 255; g &= 255; bl &= 255; a &= 255;
    const i = ((r ^ g ^ bl ^ a) & 63) << 2;
    index[i] = r; index[i + 1] = g; index[i + 2] = bl; index[i + 3] = a;
  }
  out[p] = r; out[p + 1] = g; out[p + 2] = bl; out[p + 3] = a;
}

if (pos !== end) throw new Error(`decoded ${pos - 12} of ${len} bytes`);
fs.writeFileSync(process.argv[3], out);
