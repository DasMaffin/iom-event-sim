"""Reads a GameMaker data file (game.droid / data.win): chunks, sprites, texture pages."""
import bz2
import os
import struct
import subprocess

from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))


class GMData:
    def __init__(self, path):
        self.d = open(path, 'rb').read()
        self.chunks = {}
        p = 8
        while p < len(self.d):
            tag = self.d[p:p + 4].decode('ascii')
            size = struct.unpack_from('<I', self.d, p + 4)[0]
            self.chunks[tag] = (p + 8, size)
            p += 8 + size
        self._sprites = None

    def _ptr_list(self, tag):
        start, _ = self.chunks[tag]
        n = struct.unpack_from('<I', self.d, start)[0]
        return struct.unpack_from('<%dI' % n, self.d, start + 4)

    def _string(self, ptr):
        n = struct.unpack_from('<I', self.d, ptr - 4)[0]
        return self.d[ptr:ptr + n].decode('utf-8', 'replace')

    def sprites(self):
        """[{name, w, h, frames: [{page, sx, sy, sw, sh, tx, ty, tw, th, bw, bh}]}] by sprite index."""
        if self._sprites is not None:
            return self._sprites
        d = self.d
        out = []
        for q in self._ptr_list('SPRT'):
            if q == 0:
                out.append(None)
                continue
            name = self._string(struct.unpack_from('<I', d, q)[0])
            w, h = struct.unpack_from('<II', d, q + 4)
            r = q + 0x38
            frames = []
            if struct.unpack_from('<i', d, r)[0] == -1:          # GMS2 sprite header
                ver, typ = struct.unpack_from('<II', d, r + 4)
                r += 20                                          # marker, ver, type, speed, speed type
                if ver >= 2:
                    r += 4                                       # sequence offset
                if ver >= 3:
                    r += 4                                       # nine-slice offset
                if typ == 0:                                     # normal (bitmap) sprite
                    count = struct.unpack_from('<I', d, r)[0]
                    for tp in struct.unpack_from('<%dI' % count, d, r + 4):
                        sx, sy, sw, sh, tx, ty, tw, th, bw, bh, page = struct.unpack_from('<11H', d, tp)
                        frames.append(dict(page=page, sx=sx, sy=sy, sw=sw, sh=sh,
                                           tx=tx, ty=ty, tw=tw, th=th, bw=bw, bh=bh))
            out.append(dict(name=name, w=w, h=h, frames=frames))
        self._sprites = out
        return out

    def texture_page(self, index, cache_dir):
        """Decodes texture page `index` to a PIL image (cached as PNG in cache_dir)."""
        png = os.path.join(cache_dir, f'page{index}.png')
        if os.path.exists(png):
            return Image.open(png)
        d = self.d
        entry = self._ptr_list('TXTR')[index]
        off = struct.unpack_from('<9I', d, entry)[6]
        magic = d[off:off + 4]
        w, h = struct.unpack_from('<HH', d, off + 4)
        if magic == b'2zoq':                                     # bz2-compressed QOI
            bz = d.find(b'BZh', off, off + 32)
            qoi = bz2.BZ2Decompressor().decompress(d[bz:])
        elif magic == b'fioq':
            qoi = d[off:]
        elif magic == b'\x89PNG':
            end = d.find(b'IEND', off) + 8
            with open(png, 'wb') as f:
                f.write(d[off:end])
            return Image.open(png)
        else:
            raise ValueError(f'unknown texture format {magic!r} on page {index}')
        qoi_path = os.path.join(cache_dir, f'page{index}.qoi')
        raw_path = os.path.join(cache_dir, f'page{index}.rgba')
        with open(qoi_path, 'wb') as f:
            f.write(qoi)
        subprocess.run(['node', os.path.join(HERE, 'qoi.js'), qoi_path, raw_path], check=True)
        img = Image.frombytes('RGBA', (w, h), open(raw_path, 'rb').read())
        img.save(png)
        os.remove(qoi_path)
        os.remove(raw_path)
        return img

    def sprite_frame(self, sprite, frame, cache_dir):
        """One frame of a sprite, uncropped to its full bounding size."""
        f = self.sprites()[sprite]['frames'][frame]
        page = self.texture_page(f['page'], cache_dir)
        src = page.crop((f['sx'], f['sy'], f['sx'] + f['sw'], f['sy'] + f['sh']))
        if (f['sw'], f['sh']) != (f['tw'], f['th']):
            src = src.resize((f['tw'], f['th']), Image.NEAREST)
        img = Image.new('RGBA', (f['bw'], f['bh']))
        img.paste(src, (f['tx'], f['ty']))
        return img
