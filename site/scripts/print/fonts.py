"""Makes the fonts that scripts/pdf.mjs prints with, from the ones of the site.

usage: python3 scripts/print/fonts.py        in site/, with fontTools and brotli

Chrome can't embed a font with variable weights, or one with cubic outlines. It would draw the letters of the PDF
one by one instead, which looks worse in most readers and takes more room. So these are the same letters with
fixed weights and quadratic outlines. ../../src/fonts/README.md says where they come from and has their license.
"""

from pathlib import Path

from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont, newTable
from fontTools.varLib.instancer import instantiateVariableFont

HERE = Path(__file__).parent
FROM = HERE / "../../src/fonts"


def fixed(name, weight, out):
    font = instantiateVariableFont(TTFont(FROM / name), {"wght": weight})
    font.flavor = "woff2"
    font.save(HERE / out)


def quadratic(name, out):
    font = TTFont(FROM / name)
    order, shapes, glyphs = font.getGlyphOrder(), font.getGlyphSet(), {}
    for glyph in order:
        pen = TTGlyphPen(shapes)
        shapes[glyph].draw(Cu2QuPen(pen, max_err=1, reverse_direction=True))
        glyphs[glyph] = pen.glyph()
    font["loca"], font["glyf"] = newTable("loca"), newTable("glyf")
    font["glyf"].glyphOrder, font["glyf"].glyphs = order, glyphs
    for glyph in order:
        glyphs[glyph].recalcBounds(font["glyf"])
        font["hmtx"][glyph] = (font["hmtx"][glyph][0], getattr(glyphs[glyph], "xMin", 0))
    most = font["maxp"]
    most.tableVersion, most.maxZones = 0x00010000, 1
    for limit in ["TwilightPoints", "Storage", "FunctionDefs", "InstructionDefs", "StackElements", "SizeOfInstructions"]:
        setattr(most, f"max{limit}", 0)
    names = font["post"]
    names.formatType, names.extraNames, names.mapping = 2.0, [], {}
    for table in ["CFF ", "VORG"]:
        if table in font:
            del font[table]
    font.sfntVersion, font.flavor = "\0\1\0\0", "woff2"
    font.save(HERE / out)


for weight in [400, 500, 600]:
    fixed("lemma-text.woff2", weight, f"text-{weight}.woff2")
fixed("lemma-text-italic.woff2", 400, "italic-400.woff2")
quadratic("lemma-math.woff2", "math-400.woff2")
