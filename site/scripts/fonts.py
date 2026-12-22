"""Cut the site's fonts down to the characters it uses. See src/fonts/README.md for where they come from.

usage: fonts.py STIX_FOLDER JULIAMONO_FOLDER OUT_FOLDER
It needs fontTools and brotli. The folders hold STIXTwoText.ttf, STIXTwoText-Italic.ttf and STIXTwoMath.otf,
and juliamono-latin-400-normal.woff2 with its 600 weight.
"""
import sys
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont


def span(first, last):
    return list(range(first, last + 1))


ASCII = span(0x20, 0x7E)
LATIN = span(0xA0, 0xFF) + [0x131, 0x152, 0x153, 0x160, 0x161, 0x17D, 0x17E, 0x2BC, 0x2C6, 0x2DA, 0x2DC]
MARKS = [ord(it) for it in "‐‑‒–—‘’‚“”„†‡•…‰′″‹›⁄€№™"]
GREEK = span(0x391, 0x3A9) + span(0x3B1, 0x3C9)
SMALL = [0x2070] + span(0x2074, 0x207E) + span(0x2080, 0x208E) + [0x2099]
ARROWS = [ord(it) for it in "←↑→↓↔↦⇐⇒⇔"]
SIGNS = [ord(it) for it in "ℂℓℕℝℤ∀∃∄∅∈∉∋∎∏∑−∗∘∙√∞∧∨∩∪∷≈≠≡≢≤≥≮≯≰≱⊂⊃⊆⊇⊎⊓⊔⊢⊤⊥⊨⋀⋁⋅⋮⋯◌⟨⟩⟦⟧"]
SHAPES = [ord(it) for it in "■□▢▣▤▥▦▧▨▪▫▲△▶▸▼◀◆◇○●✓✗"]
LINES = span(0x2500, 0x2503) + [ord(it) for it in "┌┐└┘├┤┬┴┼═║█░▒▓"]
MATH = (GREEK + [0x3D5, 0x3F5] + span(0x1D434, 0x1D467) + span(0x1D6E2, 0x1D71B) + [0x210E] + span(0x1D400, 0x1D433)
        + span(0x1D49C, 0x1D4CF) + [0x212C, 0x2130, 0x2131, 0x210B, 0x2110, 0x2112, 0x2133, 0x211B, 0x1D539]
        + span(0x1D5A0, 0x1D5D3) + [0x302, 0x303, 0x304, 0x305, 0x332, 0x2061, 0x2062, 0x2063]
        + [ord(it) for it in "¬±·×÷‖…′⁄†ℕℤℝℓ←↑→↓↔↦⇒⇔⟶⟹⟺∀∃∄∅∈∉∋∏∑−∖∗∘√∞∣∥∧∨∩∪∷∼≈≔≠≡≢≤≥≺≼⊂⊃⊆⊇⊎⊑⊢⊤⊥⊨⋀⋁⋅⋆⋮⋯⌈⌉⌊⌋□■⟦⟧⟨⟩⩽⩾⧺⨌‾"])

TEXT_FEATURES = "kern mark mkmk ccmp locl liga smcp c2sc onum pnum lnum tnum sups subs frac numr dnom case".split()


def cut(source, target, characters, features, family=None):
    font = TTFont(source)
    options = subset.Options()
    options.flavor = "woff2"
    options.layout_features = features
    options.hinting = False
    options.glyph_names = False
    options.notdef_outline = True
    options.name_IDs = [0, 1, 2, 3, 4, 5, 6, 13, 14]
    cutter = subset.Subsetter(options)
    cutter.populate(unicodes=characters)
    cutter.subset(font)
    if family:
        for record in font["name"].names:
            if record.nameID in (1, 3, 4, 6):
                record.string = family.replace(" ", "") if record.nameID == 6 else family
    subset.save_font(font, str(target), options)
    print(target.name, target.stat().st_size)


def main():
    stix, julia, out = map(Path, sys.argv[1:4])
    everything = ASCII + LATIN + MARKS + GREEK + SMALL + ARROWS + SIGNS + SHAPES
    cut(stix / "STIXTwoText.ttf", out / "lemma-text.woff2", everything, TEXT_FEATURES)
    cut(stix / "STIXTwoText-Italic.ttf", out / "lemma-text-italic.woff2", ASCII + LATIN + MARKS + GREEK + SMALL, TEXT_FEATURES)
    cut(stix / "STIXTwoMath.otf", out / "lemma-math.woff2", ASCII + MATH, ["ssty", "dtls", "flac", "ccmp", "kern"])
    for weight, name in ((400, "lemma-mono"), (600, "lemma-mono-bold")):
        cut(julia / f"juliamono-latin-{weight}-normal.woff2", out / f"{name}.woff2", everything + LINES,
            ["kern", "mark", "mkmk", "zero"], "Lemma Mono")


if __name__ == "__main__":
    main()
