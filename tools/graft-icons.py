#!/usr/bin/env python3
"""Grafts Nerd Font icons into the bar's font, one character cell wide.

    tools/graft-icons.py crates/bar/assets/topbar-font.ttf F0A0 [...]

Each icon is scaled uniformly to fit a 460x690 box (the size the existing
icons occupy in the 500-unit cell), centred on the cap height, and mapped to
its codepoint. The source is FiraCode Nerd Font Mono. The script that built
the original subset is gone; this only adds glyphs.
"""
import sys

from fontTools.pens.boundsPen import BoundsPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont

SOURCE = "/usr/share/fonts/TTF/FiraCodeNerdFontMono-Regular.ttf"
CELL, BOX_W, BOX_H, MIDDLE = 500, 460, 690, 357

target, codes = sys.argv[1], [int(c, 16) for c in sys.argv[2:]]
font, src = TTFont(target), TTFont(SOURCE)
src_glyphs, src_cmap = src.getGlyphSet(), src.getBestCmap()
for code in codes:
    name = src_cmap[code]
    bounds = BoundsPen(src_glyphs)
    src_glyphs[name].draw(bounds)
    x0, y0, x1, y1 = bounds.bounds
    scale = min(BOX_W / (x1 - x0), BOX_H / (y1 - y0))
    dx = (CELL - (x1 - x0) * scale) / 2 - x0 * scale
    dy = MIDDLE - (y0 + y1) / 2 * scale
    pen = TTGlyphPen(None)
    src_glyphs[name].draw(TransformPen(pen, (scale, 0, 0, scale, dx, dy)))
    glyph = f"uni{code:04X}"
    font["glyf"][glyph] = pen.glyph()
    font["hmtx"][glyph] = (CELL, 0)
    if glyph not in font.getGlyphOrder():
        font.setGlyphOrder(font.getGlyphOrder() + [glyph])
    for table in font["cmap"].tables:
        if table.isUnicode():
            table.cmap[code] = glyph
font.save(target)
