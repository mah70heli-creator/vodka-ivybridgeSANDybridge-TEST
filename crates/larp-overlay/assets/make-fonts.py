"""Rebuild the overlay fonts from the launcher's Archivo. Requires fonttools[woff] (tested with 4.66.0)."""

from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont, newTable
from fontTools.ttLib.reorderGlyphs import reorderGlyphs
from fontTools.ttLib.tables._k_e_r_n import KernTable_format_0
from fontTools.varLib.instancer import instantiateVariableFont

HERE = Path(__file__).resolve().parent
SOURCE = HERE.parents[2] / "launcher/src/fonts"
FACES = [
    ("Regular", 500, 100),
    ("SemiBold", 600, 100),
    ("Bold", 700, 100),
    ("Heading", 800, 108),
    ("ItalicBold", 800, 112),
    ("ItalicBlack", 900, 118),
]
CHARS = [*range(32, 127), *range(160, 256), *map(ord, "…‘’“”–↑↓−")]


def lookups(font, table, feature):
    layout = font[table].table
    record = next(item for item in layout.FeatureList.FeatureRecord if item.FeatureTag == feature)
    return [layout.LookupList.Lookup[index] for index in record.Feature.LookupListIndex]


def tabular_digits(font):
    # ab_glyph reads the cmap directly, without applying GSUB.
    [lookup] = lookups(font, "GSUB", "tnum")
    [table] = lookup.SubTable
    digits = {d: table.mapping[font.getBestCmap()[d]] for d in range(ord("0"), ord("9") + 1)}
    for cmap in font["cmap"].tables:
        if cmap.isUnicode():
            cmap.cmap.update(digits)
    assert len({font["hmtx"][g][0] for g in table.mapping.values()}) == 1


def legacy_kern(font):
    # Archivo has one PairPos lookup. Explicit pairs (even zeroes) take
    # precedence over the class pairs in the following subtable.
    [lookup] = lookups(font, "GPOS", "kern")
    assert lookup.LookupType == 2
    pairs = {}
    for table in lookup.SubTable:
        assert table.ValueFormat1 == 4 and table.ValueFormat2 == 0
        for i, left in enumerate(table.Coverage.glyphs):
            if table.Format == 1:
                for pair in table.PairSet[i].PairValueRecord:
                    pairs.setdefault((left, pair.SecondGlyph), pair.Value1.XAdvance)
            else:
                assert table.Format == 2
                row = table.Class1Record[table.ClassDef1.classDefs.get(left, 0)]
                for right in font.getBestCmap().values():
                    value = row.Class2Record[table.ClassDef2.classDefs.get(right, 0)].Value1
                    pairs.setdefault((left, right), value.XAdvance)
    kern = KernTable_format_0()
    kern.version = 0
    kern.coverage = 1
    kern.kernTable = {pair: amount for pair, amount in pairs.items() if amount}
    font["kern"] = newTable("kern")
    font["kern"].version = 0
    font["kern"].kernTables = [kern]


def make_face(face, weight, width):
    source = "archivo-italic-latin.woff2" if face.startswith("Italic") else "archivo-latin.woff2"
    font = TTFont(SOURCE / source, recalcTimestamp=False)
    font.flavor = None
    instantiateVariableFont(font, {"wght": weight, "wdth": width}, inplace=True)
    tabular_digits(font)
    options = subset.Options(hinting=False, layout_features=["kern"], name_IDs=[0, 13, 14])
    options.drop_tables += ["STAT", "gasp"]
    keep = subset.Subsetter(options=options)
    keep.populate(unicodes=CHARS)
    keep.subset(font)
    legacy_kern(font)
    for tag in ("GPOS", "GDEF", "GSUB"):
        del font[tag]

    # Give each static instance its own name instead of the variable font's default.
    family = f"Overlay {face}"
    for key, value in [(1, family), (2, "Regular"), (4, family), (6, f"Overlay-{face}")]:
        font["name"].setName(value, key, 3, 1, 0x409)
    # Consecutive glyph IDs let the cmap encode whole ranges at once.
    order = [".notdef", *font.getBestCmap().values(), *font.getGlyphOrder()]
    reorderGlyphs(font, list(dict.fromkeys(order)))
    assert font["head"].unitsPerEm == 1000 and font["OS/2"].sCapHeight == 686
    font.save(HERE / f"{face}.ttf")


if __name__ == "__main__":
    lines = (SOURCE / "OFL.txt").read_text(encoding="utf-8").splitlines()
    (HERE / "OFL.txt").write_text("".join(line.rstrip() + "\n" for line in lines), encoding="utf-8", newline="\n")
    for face in FACES:
        make_face(*face)
