"""Regenerate the domus logo SVGs in this folder.

Lettering is Space Grotesk (600, brackets 400), converted to paths so the
SVGs need no font. Needs fonttools and the variable font file:

    curl -Lo SpaceGrotesk.ttf 'https://github.com/google/fonts/raw/main/ofl/spacegrotesk/SpaceGrotesk%5Bwght%5D.ttf'
    uv run --with fonttools python export.py SpaceGrotesk.ttf .
    # or: pip install fonttools && python export.py <font> <out dir>

social-preview.png comes from the SVG:
    rsvg-convert -w 1280 social-preview.svg -o social-preview.png
"""
import sys, io, copy
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.boundsPen import BoundsPen
FONT, OUT = sys.argv[1], sys.argv[2]
def inst(w):
    return instancer.instantiateVariableFont(TTFont(FONT), {"wght": w})
F = {600: inst(600), 400: inst(400)}
UPM = F[600]["head"].unitsPerEm
def glyph(ch, w, fs, x, base):
    f = F[w]; gs = f.getGlyphSet(); g = f.getBestCmap()[ord(ch)]
    s = fs / UPM; t = (s, 0, 0, -s, x, base)
    p = SVGPathPen(gs); gs[g].draw(TransformPen(p, t))
    b = BoundsPen(gs); gs[g].draw(TransformPen(b, t))
    return p.getCommands(), f["hmtx"][g][0] * s, b.bounds
def word(fs, x, base, ink, br):
    out = []; ls = -0.03 * fs; bb = None
    for ch, w, col in (("[",400,br),("d",600,ink),("o",600,ink),("m",600,ink),("u",600,ink),("s",600,ink),("]",400,br)):
        d, adv, b = glyph(ch, w, fs, x, base)
        out.append((col, d)); x += adv + ls
        if b: bb = b if bb is None else (min(bb[0],b[0]),min(bb[1],b[1]),max(bb[2],b[2]),max(bb[3],b[3]))
    x -= ls
    # merge paths by colour
    paths = {}
    for col, d in out: paths.setdefault(col, []).append(d)
    return "".join(f'<path fill="{c}" d="{" ".join(ds)}"/>' for c, ds in paths.items()), x, bb
HOLES = " ".join(f"M{x},102 L{x},63 A10,10 0 0 1 {x+20},63 L{x+20},102 Z" for x in (20,50,80))
def icon(struct, ground):
    return (f'<rect x="8" y="30" width="104" height="9" rx="4.5" fill="{struct}"/>'
            f'<path fill="{struct}" fill-rule="evenodd" d="M10,42 L110,42 L110,102 L10,102 Z {HOLES}"/>'
            f'<rect x="4" y="104" width="112" height="10" rx="3" fill="{ground}"/>')
ICON_BOX = (4, 30, 116, 114)   # visible extent in the 120 grid
SCHEMES = {
  "light": dict(struct="#2B2B2B", ground="#D2603F", ink="#16161D", br="#D2603F"),
  "dark":  dict(struct="#DDDDDD", ground="#E0754F", ink="#F4F4F7", br="#E0754F"),
  "mono":  dict(struct="#16161D", ground="#16161D", ink="#16161D", br="#16161D"),
  "mono-white": dict(struct="#FFFFFF", ground="#FFFFFF", ink="#FFFFFF", br="#FFFFFF"),
}
def svg(w, h, body, label, bg=None):
    r = f'<rect width="{w}" height="{h}" fill="{bg}"/>' if bg else ""
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{w:g}" height="{h:g}" viewBox="0 0 {w:g} {h:g}" role="img" aria-label="{label}">'
            f'<title>{label}</title>{r}{body}</svg>\n')
def r2(v): return round(v, 2)
for name, c in SCHEMES.items():
    open(f"{OUT}/icon-{name}.svg","w").write(svg(120,120,icon(c["struct"],c["ground"]),"domus"))
    # horizontal lockup: wordmark at fs, icon sized so its visible height ~= bracket height, centred on brackets
    fs = 72; base = 100
    wpaths, wend, bb = word(fs, 0, base, c["ink"], c["br"])
    bh = bb[3] - bb[1]; cy = (bb[1] + bb[3]) / 2
    k = bh / (ICON_BOX[3] - ICON_BOX[1])          # icon scale: visible height = bracket height
    iw = (ICON_BOX[2] - ICON_BOX[0]) * k; gap = fs * 0.22
    tx = -ICON_BOX[0] * k; ty = cy - (ICON_BOX[1] + ICON_BOX[3]) / 2 * k
    wx = iw + gap - bb[0]
    pad = 8
    top = min(ty + ICON_BOX[1]*k, bb[1]) - pad; bottom = max(ty + ICON_BOX[3]*k, bb[3]) + pad
    W = iw + gap + (wend - bb[0]) + 2*pad; H = bottom - top
    body = (f'<g transform="translate({r2(pad+tx)},{r2(ty-top)}) scale({round(k, 5)})">{icon(c["struct"],c["ground"])}</g>'
            f'<g transform="translate({r2(pad+wx)},{r2(-top)})">{wpaths}</g>')
    open(f"{OUT}/logo-{name}.svg","w").write(svg(r2(W),r2(H),body,"domus"))
    open(f"{OUT}/wordmark-{name}.svg","w").write(svg(r2(wend-bb[0]+2*pad),r2(bb[3]-bb[1]+2*pad),f'<g transform="translate({r2(pad-bb[0])},{r2(pad-bb[1])})">{wpaths}</g>',"domus"))
# social preview 1280x640 on dark
c = SCHEMES["dark"]; fs = 150
wpaths, wend, bb = word(fs, 0, 0, c["ink"], c["br"])
bh = bb[3]-bb[1]; k = bh/(ICON_BOX[3]-ICON_BOX[1]); iw=(ICON_BOX[2]-ICON_BOX[0])*k; gap=fs*0.22
total = iw + gap + (wend - bb[0]); x0 = (1280-total)/2; cy = 320
ty = cy - (ICON_BOX[1]+ICON_BOX[3])/2*k
body = (f'<g transform="translate({r2(x0-ICON_BOX[0]*k)},{r2(ty)}) scale({round(k, 5)})">{icon(c["struct"],c["ground"])}</g>'
        f'<g transform="translate({r2(x0+iw+gap-bb[0])},{r2(cy-(bb[1]+bb[3])/2)})">{wpaths}</g>')
open(f"{OUT}/social-preview.svg","w").write(svg(1280,640,body,"domus","#0D1117"))
print("ok")
