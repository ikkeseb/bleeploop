# Run with: uv run --with fonttools python fontmetrics.py out
# Writes out/fonts.json: per weight, advances of A-Z a-z space, unitsPerEm, capHeight.
import json, sys
from fontTools.ttLib import TTFont
out = sys.argv[1]
res = {}
for w in ("Medium", "SemiBold"):
    f = TTFont(f"{out}/InstrumentSans-{w}.ttf")
    cm, hm = f.getBestCmap(), f["hmtx"]
    res[w] = {"upm": f["head"].unitsPerEm, "cap": f["OS/2"].sCapHeight,
              "adv": {chr(c): hm[cm[c]][0] for c in list(range(65, 91)) + list(range(97, 123)) + [32]}}
json.dump(res, open(f"{out}/fonts.json", "w"))
print({k: (v["upm"], v["cap"]) for k, v in res.items()})
