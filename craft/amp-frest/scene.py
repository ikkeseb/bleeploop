"""BleepLoop Amp editor, direction Frest: Blender draft.

Scene units: Blender metres, 1 px of the final image = 1 mm. Camera is orthographic, looking
down -Z at a wall in the z=0 plane; pixel (x, y) is world (x, -y) mm. Everything is built from
pixel numbers divided by 1000.

  blender --background --python scene.py -- --draft [--samples N] [--only on|off] [--amp N] [--dry]
  blender --background --python scene.py -- --bake [--samples 512]   (then bake.py)
"""
import bpy, bmesh, sys, os, json, math, time
from mathutils import Vector, Matrix
from bpy_extras.object_utils import world_to_camera_view
import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "out")
W, H = 1280, 720
ORANGE = "#ff8a2a"


# ----------------------------------------------------------------------------- helpers
def lin(c):
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def hexc(h, a=1.0):
    h = h.lstrip("#")
    return (lin(int(h[0:2], 16) / 255), lin(int(h[2:4], 16) / 255), lin(int(h[4:6], 16) / 255), a)



def S(x):  # px/mm -> metres
    return x / 1000.0


def set_in(node, name, val):
    if name in node.inputs:
        node.inputs[name].default_value = val


class Mats:
    def __init__(self):
        self.d = {}

    def new(self, name):
        m = bpy.data.materials.new(name)
        m.use_nodes = True
        m.node_tree.nodes.clear()
        self.d[name] = m
        return m

    def principled(self, name, base, metallic=0.0, rough=0.5, **kw):
        m = self.new(name)
        nt = m.node_tree
        out = nt.nodes.new("ShaderNodeOutputMaterial")
        p = nt.nodes.new("ShaderNodeBsdfPrincipled")
        nt.links.new(p.outputs["BSDF"], out.inputs["Surface"])
        p.inputs["Base Color"].default_value = hexc(base) if isinstance(base, str) else base
        p.inputs["Metallic"].default_value = metallic
        p.inputs["Roughness"].default_value = rough
        for k, v in kw.items():
            set_in(p, k.replace("_", " "), hexc(v) if isinstance(v, str) else v)
        return m, p

    def emission(self, name, col, strength=1.0):
        m = self.new(name)
        nt = m.node_tree
        out = nt.nodes.new("ShaderNodeOutputMaterial")
        e = nt.nodes.new("ShaderNodeEmission")
        e.inputs["Color"].default_value = hexc(col)
        e.inputs["Strength"].default_value = strength
        nt.links.new(e.outputs["Emission"], out.inputs["Surface"])
        return m


def link_noise_bump(m, p, scale, strength, dist=0.0008, detail=6.0, stretch=None, rough_amt=0.0):
    nt = m.node_tree
    tc = nt.nodes.new("ShaderNodeTexCoord")
    n = nt.nodes.new("ShaderNodeTexNoise")
    n.inputs["Scale"].default_value = scale
    n.inputs["Detail"].default_value = detail
    src = tc.outputs["Object"]
    if stretch:
        mp = nt.nodes.new("ShaderNodeMapping")
        mp.inputs["Scale"].default_value = stretch
        nt.links.new(src, mp.inputs["Vector"])
        src = mp.outputs["Vector"]
    nt.links.new(src, n.inputs["Vector"])
    if strength:
        b = nt.nodes.new("ShaderNodeBump")
        b.inputs["Strength"].default_value = strength
        b.inputs["Distance"].default_value = dist
        nt.links.new(n.outputs["Fac"], b.inputs["Height"])
        nt.links.new(b.outputs["Normal"], p.inputs["Normal"])
    if rough_amt:
        base = p.inputs["Roughness"].default_value
        mr = nt.nodes.new("ShaderNodeMapRange")
        mr.inputs["To Min"].default_value = base - rough_amt
        mr.inputs["To Max"].default_value = base + rough_amt
        nt.links.new(n.outputs["Fac"], mr.inputs["Value"])
        nt.links.new(mr.outputs["Result"], p.inputs["Roughness"])


# ----------------------------------------------------------------------------- geometry
def rrect(x0, x1, y0, y1, r, na=10, k=2):
    """Rounded rectangle, CCW, mm, y up. Same vertex count for every r (k extra points per edge)."""
    return rrect4(x0, x1, y0, y1, (r, r, r, r), na, k)


def rrect4(x0, x1, y0, y1, radii, na=10, k=2):
    """rrect with one radius per corner, world y up: (bottom-right, top-right, top-left, bottom-left)."""
    rb, rt, rl, rbl = (max(r, 0.3) for r in radii)
    pts = []
    corners = [((x1 - rb, y0 + rb), -90, rb), ((x1 - rt, y1 - rt), 0, rt), ((x0 + rl, y1 - rl), 90, rl),
               ((x0 + rbl, y0 + rbl), 180, rbl)]
    for (cx, cy), a0, r in corners:
        for i in range(na + 1):
            a = math.radians(a0 + 90 * i / na)
            pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
        pts.extend([None] * k)
    # fill straight-edge points by interpolation between the arc end and the next arc start
    n = len(pts)
    out = []
    for i in range(n):
        if pts[i] is not None:
            out.append(pts[i])
            continue
        j0 = i
        while pts[(j0 - 1) % n] is None:
            j0 -= 1
        j1 = i
        while pts[j1 % n] is None:
            j1 += 1
        a = pts[(j0 - 1) % n]
        b = pts[j1 % n]
        t = (i - j0 + 1) / (j1 - j0 + 1)
        out.append((a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t))
    return out



def round_rings(outer, D, rad, e=8.0, n=8):
    """Rings (bottom to front) of a slab whose front edge is rounded over with radius e (a tolex-covered
    box). Ends at offset e, z=D."""
    out = [ring_of(rrect(*outer, rad), 0.0), ring_of(rrect(*outer, rad), D - e)]
    for i in range(1, n + 1):
        th = math.radians(90 * i / n)
        d = e * (1 - math.cos(th))
        out.append(ring_of(rrect(outer[0] + d, outer[1] - d, outer[2] + d, outer[3] - d, rad - d), D - e + e * math.sin(th)))
    return out


def prect(x0, x1, ypx0, ypx1):
    """pixel rect (y down) -> (x0, x1, ymin, ymax) in world mm (y up)."""
    return (x0, x1, -ypx1, -ypx0)


def circle(r, z, n=120, off=None):
    return [(r * math.cos(2 * math.pi * i / n), r * math.sin(2 * math.pi * i / n), z) for i in range(n)]


def ring_of(pts2, z):
    return [(x, y, z) for x, y in pts2]


def finish_mesh(me, angle=40, matfn=None):
    bm = bmesh.new()
    bm.from_mesh(me)
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    for f in bm.faces:
        f.smooth = True
        if matfn:
            c = f.calc_center_median() * 1000.0
            f.material_index = matfn(c, f.normal)
    ang = math.radians(angle)
    for e in bm.edges:
        if len(e.link_faces) == 2:
            e.smooth = e.calc_face_angle(0) < ang
    bm.to_mesh(me)
    bm.free()


def loft(name, rings, mats, loc=(0, 0, 0), rot=(0, 0, 0), cap_start=True, cap_end=True,
         matfn=None, angle=40):
    """Closed mesh from rings (lists of (x,y,z) mm, equal length, CCW seen from +z)."""
    n = len(rings[0])
    verts, faces = [], []
    for r in rings:
        assert len(r) == n, (name, len(r), n)
        verts.extend((S(x), S(y), S(z)) for x, y, z in r)
    for k in range(len(rings) - 1):
        a, b = k * n, (k + 1) * n
        for i in range(n):
            j = (i + 1) % n
            faces.append((a + i, a + j, b + j, b + i))
    if cap_start:
        faces.append(tuple(reversed(range(n))))
    if cap_end:
        base = (len(rings) - 1) * n
        faces.append(tuple(base + i for i in range(n)))
    me = bpy.data.meshes.new(name)
    me.from_pydata(verts, [], faces)
    me.update()
    for m in mats:
        me.materials.append(m)
    finish_mesh(me, angle, matfn)
    ob = bpy.data.objects.new(name, me)
    bpy.context.scene.collection.objects.link(ob)
    ob.location = (S(loc[0]), S(loc[1]), S(loc[2]))
    ob.rotation_euler = tuple(math.radians(a) for a in rot)
    return ob


def lathe(name, prof, mats, loc=(0, 0, 0), rot=(0, 0, 0), n=96, matfn=None, angle=40, knurl=None, caps=(True, True)):
    """prof: list of (r, z) from bottom to top, mm. knurl: set of indices of rings that alternate radius."""
    rings = []
    for idx, (r, z) in enumerate(prof):
        if knurl and idx in knurl:
            amp = knurl[idx]
            rings.append([((r - (amp if i % 2 else 0)) * math.cos(2 * math.pi * i / n),
                           (r - (amp if i % 2 else 0)) * math.sin(2 * math.pi * i / n), z) for i in range(n)])
        else:
            rings.append(circle(r, z, n))
    return loft(name, rings, mats, loc, rot, caps[0], caps[1], matfn, angle)


def poly_ring(pts2, z):
    return [(x, y, z) for x, y in pts2]


def hexagon(r, rot=0.0):
    return [(r * math.cos(math.radians(rot + 60 * i)), r * math.sin(math.radians(rot + 60 * i))) for i in range(6)]


def flat_mesh(name, verts, faces, mat, uv=None):
    me = bpy.data.meshes.new(name)
    me.from_pydata([(S(x), S(y), S(z)) for x, y, z in verts], [], faces)
    me.update()
    me.materials.append(mat)
    if uv:
        l = me.uv_layers.new(name="UV")
        for poly in me.polygons:
            for li, vi in zip(poly.loop_indices, poly.vertices):
                l.data[li].uv = uv[vi]
    ob = bpy.data.objects.new(name, me)
    bpy.context.scene.collection.objects.link(ob)
    return ob


def rect_plane(name, x0, x1, ypx0, ypx1, z, mat, uv=False):
    v = [(x0, -ypx1, z), (x1, -ypx1, z), (x1, -ypx0, z), (x0, -ypx0, z)]
    return flat_mesh(name, v, [(0, 1, 2, 3)], mat, [(0, 0), (1, 0), (1, 1), (0, 1)] if uv else None)


def annulus(name, cx, cy, r_in, r_out, z, mat, n=120):
    verts, faces = [], []
    for i in range(n):
        a = 2 * math.pi * i / n
        verts.append((cx + r_in * math.cos(a), -cy + r_in * math.sin(a), z))
        verts.append((cx + r_out * math.cos(a), -cy + r_out * math.sin(a), z))
    for i in range(n):
        j = (i + 1) % n
        faces.append((2 * i, 2 * i + 1, 2 * j + 1, 2 * j))
    return flat_mesh(name, verts, faces, mat)


# ----------------------------------------------------------------------------- text
class Type:
    def __init__(self):
        self.m = json.load(open(os.path.join(OUT, "fonts.json")))
        self.fonts = {w: bpy.data.fonts.load(os.path.join(OUT, f"InstrumentSans-{w}.ttf")) for w in self.m}
        self.k1 = None

    def calib(self):
        c = bpy.data.curves.new("calib", "FONT")
        c.body = "H"
        c.font = self.fonts["Medium"]
        c.size = 1.0
        ob = bpy.data.objects.new("calib", c)
        bpy.context.scene.collection.objects.link(ob)
        bpy.context.view_layer.update()
        cap1 = ob.dimensions.y
        bpy.data.objects.remove(ob)
        bpy.data.curves.remove(c)
        w = self.m["Medium"]
        self.k1 = cap1 / (w["cap"] / w["upm"])  # em length (m) at size 1

    def text(self, s, x, ybase, mat, weight="Medium", px=None, cap=None, track=0.0, align="center",
             z=0.0, tracked=True):
        """px = font-size in px; cap = cap height in px (overrides px). x,ybase in px, z in mm."""
        m = self.m[weight]
        if cap is not None:
            px = cap / (m["cap"] / m["upm"])
        em = px  # px of em
        adv = [m["adv"][ch] / m["upm"] * em for ch in s]
        tr = track * em
        width = sum(adv) + tr * (len(s) - 1)
        pen = {"center": x - width / 2, "left": x, "right": x - width}[align]
        objs = []
        for ch, a in zip(s, adv):
            if ch != " ":
                c = bpy.data.curves.new("t_" + ch, "FONT")
                c.body = ch
                c.font = self.fonts[weight]
                c.size = S(em) / self.k1
                c.align_x = "LEFT"
                c.align_y = "BOTTOM_BASELINE" if "BOTTOM_BASELINE" in c.bl_rna.properties["align_y"].enum_items else "BOTTOM"
                ob = bpy.data.objects.new("t_" + ch, c)
                bpy.context.scene.collection.objects.link(ob)
                ob.location = (S(pen), S(-ybase), S(z))
                ob.data.materials.append(mat)
                objs.append(ob)
            pen += a + tr
        return objs

    def fitted(self, s, font_path, cx, ybase, width, mat, z=0.0, track=1.0, size=None):
        """One kerned text object in any font, scaled to `width` px (or set at `size`, Blender units),
        centred on cx, baseline at ybase. The size used is left in self.last_size."""
        c = bpy.data.curves.new("name_" + s, "FONT")
        c.body = s
        c.font = bpy.data.fonts.load(font_path)
        c.size = 1.0
        c.space_character = track
        c.align_x = "CENTER"
        ob = bpy.data.objects.new("name_" + s, c)
        bpy.context.scene.collection.objects.link(ob)
        bpy.context.view_layer.update()
        c.size = size if size else S(width) / ob.dimensions.x
        self.last_size = c.size
        ob.location = (S(cx), S(-ybase), S(z))
        ob.data.materials.append(mat)
        return [ob]

    def word(self, s, x, ybase, mat, weight="Medium", px=22.0, z=0.0, align="left"):
        """Untracked: one text object (keeps kerning)."""
        m = self.m[weight]
        c = bpy.data.curves.new("w_" + s, "FONT")
        c.body = s
        c.font = self.fonts[weight]
        c.size = S(px) / self.k1
        c.align_x = "LEFT"
        ob = bpy.data.objects.new("w_" + s, c)
        bpy.context.scene.collection.objects.link(ob)
        ob.location = (S(x), S(-ybase), S(z))
        ob.data.materials.append(mat)
        return [ob]


# ----------------------------------------------------------------------------- faces and layout
# One amp face = one dict of parameters; build(amp=...) picks it. AMPS is the plugin's parameter order;
# SCREEN is the selector strip left to right, as parameter indices (CLEAN, CRUNCH, LEAD, CLASSIC).
AMPS = ["CLASSIC", "CLEAN", "CRUNCH", "LEAD"]
SCREEN = [1, 2, 3, 0]
# Every face: the same construction, knobs and type; only material and colour differ, and all of it lives
# inside the head's rect (the cab keeps CLASSIC's hardware), so the head can be cut as one layer.
_DARK_STRIP = {"strip": "#0e0f11", "sel_dim": "#7d848d", "sel_on": "#f6f7f8"}
FACES = {
    "CLASSIC": dict(_DARK_STRIP,
        shell="#0b0c0d",          # tolex covering of the head
        trim="#94989e", trim_rough=0.32,   # piping round the head's front opening (silver)
        corners="#3c3e42",        # corner protectors (satin metal)
        screws="#55575c",         # black-oxide pan heads
        panel="#2b2d31", panel_metal=0.9, panel_rough=0.3, brush=0.35,  # satin black anodised, brushed
        panel_tint="#8d9298",
        panel_edge="#b9bcc1",     # the diamond-cut chamfer round each plate
        label="#c9ced4", wordmark="#eef0f2", ink_emit=0.42),
    "CLEAN": dict(_DARK_STRIP,     # natural brushed aluminium, dark ink
        shell="#0b0c0d", trim="#94989e", trim_rough=0.32, corners="#55585d", screws="#8e9196",
        panel="#9da1a6", panel_metal=1.0, panel_rough=0.3, brush=0.16, panel_tint="#e8eaec",
        panel_edge="#e2e4e7", label="#16181b", wordmark="#0f1113", ink_emit=0.0),
    "CRUNCH": dict(_DARK_STRIP,    # brushed brass-gold, dark ink, warm metal piping
        shell="#0b0c0d", trim="#b48c4c", trim_rough=0.3, corners="#2f2b26", screws="#8c6d3c",
        panel="#ad8a4a", panel_metal=1.0, panel_rough=0.3, brush=0.18, panel_tint="#e9d3a2",
        panel_edge="#ecd49c", label="#21180c", wordmark="#1a1209", ink_emit=0.0),
    "LEAD": dict(_DARK_STRIP,      # deep crimson anodised, pale ink, dark hardware
        shell="#0b0c0d", trim="#2b2c30", trim_rough=0.26, corners="#1e1f22", screws="#2a2b2f",
        panel="#6e1019", panel_metal=0.9, panel_rough=0.3, brush=0.2, panel_tint="#d9a3a8",
        panel_edge="#d0b6b9", label="#f0e3e1", wordmark="#fbf0ee", ink_emit=0.3),
}

# px rects (x0, x1, y0, y1), y down. Outer margins 60 left and right, 60 between the columns.
OVB = (60, 280, 187, 617)          # Overbite, centred on the right column's centre (y 402)
HEAD = (340, 950, 150, 346)
HEAD_OPEN = (366, 924, 172, 324)   # the recess holding the faceplate and the selector strip
FACEPLATE = (369, 921, 175, 279)
STRIP = (369, 921, 285, 321)
CABR = (328, 962, 358, 760)        # runs off the bottom edge
DLY = (1010, 1220, 150, 390)       # Callback: top aligned with the head
REV = (1010, 1220, 414, 654)       # Hangtime
AMP_KNOBS = (("GAIN", 568), ("BASS", 648), ("MID", 728), ("TREBLE", 808))
CABX, AMP_KY, AMP_LBL = 878, 216, 260


# ----------------------------------------------------------------------------- the scene
def build(od, cab, amp, delay, reverb, samples, path):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    sc = bpy.context.scene
    M = Mats()
    reg = {}  # name -> (kind, [objects])
    ty = Type()
    ty.calib()
    F = FACES[AMPS[amp]]

    # ---- render setup
    sc.render.engine = "CYCLES"
    sc.render.resolution_x, sc.render.resolution_y = W, H
    sc.render.resolution_percentage = 100
    sc.render.dither_intensity = 1.0
    sc.view_settings.view_transform = "Standard"
    sc.view_settings.look = "None"
    sc.view_settings.exposure = 0.4
    cy = sc.cycles
    cy.samples = samples
    cy.use_denoising = True
    cy.denoiser = "OPENIMAGEDENOISE"
    cy.denoising_prefilter = "ACCURATE"
    cy.denoising_quality = "BALANCED"
    cy.denoising_input_passes = "RGB_ALBEDO_NORMAL"
    try:
        cy.denoising_use_gpu = True
    except Exception:
        pass
    cy.max_bounces = 6
    cy.glossy_bounces = 4
    cy.transparent_max_bounces = 8
    sc.render.filter_size = 1.0
    prefs = bpy.context.preferences.addons["cycles"].preferences
    prefs.compute_device_type = "HIP"
    prefs.get_devices()
    for d in prefs.devices:
        d.use = d.type == "HIP"
    cy.device = "GPU"

    # ---- camera
    cam_d = bpy.data.cameras.new("cam")
    cam_d.type = "ORTHO"
    cam_d.ortho_scale = S(W)
    cam_d.sensor_fit = "HORIZONTAL"
    cam_d.clip_start, cam_d.clip_end = 0.1, 5.0
    cam = bpy.data.objects.new("cam", cam_d)
    sc.collection.objects.link(cam)
    cam.location = (S(W / 2), S(-H / 2), 2.0)
    sc.camera = cam

    # ---- world: soft studio ambient
    wd = bpy.data.worlds.new("w")
    wd.use_nodes = True
    bg = wd.node_tree.nodes["Background"]
    bg.inputs["Color"].default_value = hexc("#7d8591")
    bg.inputs["Strength"].default_value = WORLDS
    sc.world = wd

    # ---- materials
    wall_m, wp = M.principled("wall", WALL_COL, 0.0, 1.0, Specular_IOR_Level=0.03)
    # the pool: the wall's albedo is graded round a point behind and above the amp (an ellipse, px radii
    # POOL_R), bright in the middle, falling off smoothly to darker corners
    nt = wall_m.node_tree
    tc = nt.nodes.new("ShaderNodeTexCoord")
    mp = nt.nodes.new("ShaderNodeVectorMath")
    mp.operation = "SUBTRACT"
    mp.inputs[1].default_value = (S(POOL_C[0]), -S(POOL_C[1]), 0)
    nt.links.new(tc.outputs["Object"], mp.inputs[0])
    md = nt.nodes.new("ShaderNodeVectorMath")
    md.operation = "DIVIDE"
    md.inputs[1].default_value = (S(POOL_R[0]), S(POOL_R[1]), 1)
    nt.links.new(mp.outputs["Vector"], md.inputs[0])
    vl = nt.nodes.new("ShaderNodeVectorMath")
    vl.operation = "LENGTH"
    nt.links.new(md.outputs["Vector"], vl.inputs[0])
    mr = nt.nodes.new("ShaderNodeMapRange")
    mr.inputs["From Min"].default_value = 0.0
    mr.inputs["From Max"].default_value = 1.0
    mr.inputs["To Min"].default_value = WALLK * POOL_K[0]
    mr.inputs["To Max"].default_value = WALLK * POOL_K[1]
    mr.interpolation_type = "SMOOTHERSTEP"
    nt.links.new(vl.outputs["Value"], mr.inputs["Value"])
    sv = nt.nodes.new("ShaderNodeVectorMath")
    sv.operation = "SCALE"
    sv.inputs[0].default_value = hexc(WALL_COL)[:3]
    nt.links.new(mr.outputs["Result"], sv.inputs["Scale"])
    nt.links.new(sv.outputs["Vector"], wp.inputs["Base Color"])
    link_noise_bump(wall_m, wp, 900, 0.1, dist=0.0003)

    # painted contact shadows: a dark decal on the surface under an object (a rounded rect or a disc,
    # px), opaque under it and fading out over `spread` px, nudged away from the upper-left key
    shadow_mats = {}

    def contact(name, rect, rad, spread, strength, z, off=(2.0, 3.0)):
        x0, x1, y0, y1 = rect
        cx_, cy_ = (x0 + x1) / 2 + off[0], (y0 + y1) / 2 + off[1]
        hx, hy = (x1 - x0) / 2, (y1 - y0) / 2
        key = (round(hx, 2), round(hy, 2), rad, spread, strength)
        m = shadow_mats.get(key)
        if m is None:
            m = M.new(f"contact_{len(shadow_mats)}")
            nt = m.node_tree
            o_ = nt.nodes.new("ShaderNodeOutputMaterial")
            t_ = nt.nodes.new("ShaderNodeTexCoord")
            ab = nt.nodes.new("ShaderNodeVectorMath"); ab.operation = "ABSOLUTE"
            nt.links.new(t_.outputs["Object"], ab.inputs[0])
            sb_ = nt.nodes.new("ShaderNodeVectorMath"); sb_.operation = "SUBTRACT"
            sb_.inputs[1].default_value = (S(hx - rad), S(hy - rad), 0)
            nt.links.new(ab.outputs["Vector"], sb_.inputs[0])
            mx_ = nt.nodes.new("ShaderNodeVectorMath"); mx_.operation = "MAXIMUM"
            mx_.inputs[1].default_value = (0, 0, 0)
            nt.links.new(sb_.outputs["Vector"], mx_.inputs[0])
            ln = nt.nodes.new("ShaderNodeVectorMath"); ln.operation = "LENGTH"
            nt.links.new(mx_.outputs["Vector"], ln.inputs[0])
            mr_ = nt.nodes.new("ShaderNodeMapRange")
            mr_.inputs["From Min"].default_value = S(rad) - S(spread) * 0.25
            mr_.inputs["From Max"].default_value = S(rad + spread)
            mr_.inputs["To Min"].default_value = strength
            mr_.inputs["To Max"].default_value = 0.0
            nt.links.new(ln.outputs["Value"], mr_.inputs["Value"])
            pw = nt.nodes.new("ShaderNodeMath"); pw.operation = "POWER"  # a tight core, a long soft tail
            pw.inputs[1].default_value = 1.8
            nt.links.new(mr_.outputs["Result"], pw.inputs[0])
            dk = nt.nodes.new("ShaderNodeBsdfDiffuse")
            dk.inputs["Color"].default_value = (0, 0, 0, 1)
            tr_ = nt.nodes.new("ShaderNodeBsdfTransparent")
            mx2 = nt.nodes.new("ShaderNodeMixShader")
            nt.links.new(pw.outputs["Value"], mx2.inputs["Fac"])
            nt.links.new(tr_.outputs["BSDF"], mx2.inputs[1])
            nt.links.new(dk.outputs["BSDF"], mx2.inputs[2])
            nt.links.new(mx2.outputs["Shader"], o_.inputs["Surface"])
            shadow_mats[key] = m
        e_ = spread + 2
        v = [(-hx - e_, -hy - e_, 0), (hx + e_, -hy - e_, 0), (hx + e_, hy + e_, 0), (-hx - e_, hy + e_, 0)]
        o = flat_mesh(name, v, [(0, 1, 2, 3)], m)
        o.location = (S(cx_), S(-cy_), S(z))
        for a in ("shadow", "glossy"):
            setattr(o, "visible_" + a, False)
        return o

    # bead-blasted titanium: warm light base, fine noise in roughness only (no bump, no colour mottle)
    ti_m, tp = M.principled("titanium", "#9a9a98", 1.0, TI_ROUGH)
    link_noise_bump(ti_m, tp, 1500, 0.0, detail=8.0, rough_amt=0.06)

    def anodised(name, col, edge, rough=None):
        """Dyed oxide over bead-blasted aluminium: tinted reflectance, a paler grazing edge (the clear oxide,
        Specular Tint) so a rolled edge goes silvery instead of saturated, satin grain in the bump."""
        m, p = M.principled(name, col, 1.0, rough or ANOD_ROUGH, Specular_Tint=edge, Coat_Weight=ANOD_COAT,
                            Coat_Roughness=0.22)
        link_noise_bump(m, p, 6000, 0.04, dist=0.00008, detail=4.0, rough_amt=0.05)
        return m
    teal_m = anodised("anod_teal", ANOD["delay"], ANOD_EDGE["delay"])
    indigo_m = anodised("anod_indigo", ANOD["reverb"], ANOD_EDGE["reverb"])

    knob_skirt, ksp = M.principled("knob_skirt", "#121214", 0.85, 0.34)
    knob_chamfer, _kc = M.principled("knob_chamfer", "#b8babe", 1.0, 0.14)
    knob_top, ktp = M.principled("knob_top", "#1a1b1e", 0.7, 0.32, Anisotropic=0.7, Coat_Weight=0.15, Coat_Roughness=0.25)
    nt = knob_top.node_tree
    tg = nt.nodes.new("ShaderNodeTangent")
    tg.direction_type = "RADIAL"
    tg.axis = "Z"
    nt.links.new(tg.outputs["Tangent"], ktp.inputs["Tangent"])
    # concentric machined finish: very fine rings as a bump
    tcw = nt.nodes.new("ShaderNodeTexCoord")
    wv = nt.nodes.new("ShaderNodeTexWave")
    wv.wave_type = "RINGS"
    wv.rings_direction = "Z"
    wv.wave_profile = "SIN"
    wv.inputs["Scale"].default_value = 1100.0
    wv.inputs["Distortion"].default_value = 1.5
    wv.inputs["Detail"].default_value = 1.0
    nt.links.new(tcw.outputs["Object"], wv.inputs["Vector"])
    bw = nt.nodes.new("ShaderNodeBump")
    bw.inputs["Strength"].default_value = 0.25
    bw.inputs["Distance"].default_value = 0.00005
    nt.links.new(wv.outputs["Fac"], bw.inputs["Height"])
    nt.links.new(bw.outputs["Normal"], ktp.inputs["Normal"])
    # soft sheen across the knob top, brighter to the upper left (the key's side): colour gradient on object coords
    sp = nt.nodes.new("ShaderNodeSeparateXYZ")
    nt.links.new(tcw.outputs["Object"], sp.inputs["Vector"])
    gx = nt.nodes.new("ShaderNodeMath"); gx.operation = "SUBTRACT"
    nt.links.new(sp.outputs["Y"], gx.inputs[0]); nt.links.new(sp.outputs["X"], gx.inputs[1])
    gm = nt.nodes.new("ShaderNodeMapRange")
    gm.inputs["From Min"].default_value = -0.045
    gm.inputs["From Max"].default_value = 0.045
    nt.links.new(gx.outputs["Value"], gm.inputs["Value"])
    gr = nt.nodes.new("ShaderNodeValToRGB")
    gr.color_ramp.elements[0].color = hexc("#121316")
    gr.color_ramp.elements[1].color = hexc(KNOBTOP_HI)
    nt.links.new(gm.outputs["Result"], gr.inputs["Fac"])
    nt.links.new(gr.outputs["Color"], ktp.inputs["Base Color"])

    # tolex: a pebbled grain (voronoi cells broken up by noise) in the bump, a little sheen from a thin coat
    def tolex(name, col):
        m, p = M.principled(name, col, 0.0, 0.6, Specular_IOR_Level=TOLEX_SPEC, Coat_Weight=0.08, Coat_Roughness=0.5)
        nt = m.node_tree
        tc_ = nt.nodes.new("ShaderNodeTexCoord")
        vo = nt.nodes.new("ShaderNodeTexVoronoi")
        vo.feature = "F1"
        vo.inputs["Scale"].default_value = TOLEX_SCALE
        vo.inputs["Randomness"].default_value = 1.0
        nt.links.new(tc_.outputs["Object"], vo.inputs["Vector"])
        no = nt.nodes.new("ShaderNodeTexNoise")
        no.inputs["Scale"].default_value = 180.0
        no.inputs["Detail"].default_value = 3.0
        nt.links.new(tc_.outputs["Object"], no.inputs["Vector"])
        mx = nt.nodes.new("ShaderNodeMath"); mx.operation = "MULTIPLY_ADD"
        nt.links.new(vo.outputs["Distance"], mx.inputs[0])
        mx.inputs[1].default_value = 1.0
        nt.links.new(no.outputs["Fac"], mx.inputs[2])
        b = nt.nodes.new("ShaderNodeBump")
        b.inputs["Strength"].default_value = TOLEX_BUMP
        b.inputs["Distance"].default_value = 0.0005
        b.invert = True
        nt.links.new(mx.outputs["Value"], b.inputs["Height"])
        nt.links.new(b.outputs["Normal"], p.inputs["Normal"])
        # the grain's cell walls catch a little less sheen than the cell tops
        rr = nt.nodes.new("ShaderNodeMapRange")
        rr.inputs["To Min"].default_value = 0.48
        rr.inputs["To Max"].default_value = 0.66
        nt.links.new(vo.outputs["Distance"], rr.inputs["Value"])
        nt.links.new(rr.outputs["Result"], p.inputs["Roughness"])
        return m
    head_m = tolex("head", F["shell"])
    cab_m = tolex("cab", CAB_SHELL)
    edge_m, _ed = M.principled("edge", EDGE_BASE, 1.0, 0.3)
    head_cham = tolex("head_cham", F["shell"])
    head_wall, _ = M.principled("head_wall", "#2a2b2f", 0.7, 0.38, Coat_Weight=0.25, Coat_Roughness=0.3)
    head_floor, hfp = M.principled("head_floor", "#0b0c0d", 0.3, 0.6)
    baffle_m, _ = M.principled("baffle", "#040405", 0.0, 0.8, Specular_IOR_Level=0.1)
    # the driver: pressed-paper cone with fine concentric ribs, a rubber surround, a satin cast basket
    cone_m, cnp = M.principled("cone", DRV["cone"], 0.0, 0.85, Specular_IOR_Level=0.25)
    nt = cone_m.node_tree
    tcc = nt.nodes.new("ShaderNodeTexCoord")
    wvc = nt.nodes.new("ShaderNodeTexWave"); wvc.wave_type = "RINGS"; wvc.rings_direction = "Z"
    wvc.inputs["Scale"].default_value = 60.0; wvc.inputs["Distortion"].default_value = 0.0
    nt.links.new(tcc.outputs["Object"], wvc.inputs["Vector"])
    bwc = nt.nodes.new("ShaderNodeBump"); bwc.inputs["Strength"].default_value = 0.5; bwc.inputs["Distance"].default_value = 0.0006
    nt.links.new(wvc.outputs["Fac"], bwc.inputs["Height"]); nt.links.new(bwc.outputs["Normal"], cnp.inputs["Normal"])
    surround_m, _ = M.principled("surround", DRV["surround"], 0.0, 0.5, Specular_IOR_Level=0.5)
    dustcap_m, _ = M.principled("dustcap", DRV["cap"], 0.0, 0.55, Specular_IOR_Level=0.5)
    basket_m, _ = M.principled("basket", DRV["basket"], 1.0, 0.38)
    # the cab's frame round the grille: satin black paint over the baffle board
    frame_m, _ = M.principled("frame", "#0f1012", 0.0, 0.55, Specular_IOR_Level=0.1)
    steel_m, stp = M.principled("stainless", "#c4c6c9", 1.0, 0.045)
    nut_m, _ = M.principled("nut", "#b5b7ba", 1.0, 0.2)
    chrome_m, _ = M.principled("chrome", "#d8d9dc", 1.0, 0.08)
    bezel_m, _ = M.principled("bezel", "#c7c8cb", 1.0, 0.1)
    rubber_m, _ = M.principled("rubber", "#0b0b0c", 0.0, 0.8)
    smoked_m, _ = M.principled("smoked", "#2a2420", 0.0, 0.25, Specular_IOR_Level=0.8)
    # the head's hardware follows the face; the cab keeps CLASSIC's (the cab is the same for every amp)
    C0 = FACES["CLASSIC"]
    screw_m, _ = M.principled("screw", F["screws"], 1.0, 0.22)
    cab_screw_m, _ = M.principled("cab_screw", C0["screws"], 1.0, 0.22)
    corner_m, _ = M.principled("corners", F["corners"], 1.0, 0.24, Anisotropic=0.3)
    cab_corner_m, _ = M.principled("cab_corners", C0["corners"], 1.0, 0.24, Anisotropic=0.3)
    trim_m, _ = M.principled("trim", F["trim"], 1.0, F["trim_rough"])
    cab_trim_m, _ = M.principled("cab_trim", C0["trim"], 1.0, C0["trim_rough"])
    plate_edge_m, _ = M.principled("plate_edge", F["panel_edge"], 1.0, 0.2)
    # faceplate: aluminium brushed along x (anisotropic, tangent +x): fine streaks in the roughness, the
    # bump and the colour, stretched 200:1 along x so the brushing reads at 100 %
    panel_m, pp = M.principled("panel", F["panel"], F["panel_metal"], F["panel_rough"], Anisotropic=0.6,
                               Specular_Tint=F.get("panel_tint", "#ffffff"))
    nt = panel_m.node_tree
    cx_ = nt.nodes.new("ShaderNodeCombineXYZ"); cx_.inputs["X"].default_value = 1.0
    nt.links.new(cx_.outputs["Vector"], pp.inputs["Tangent"])
    link_noise_bump(panel_m, pp, 900, 0.12, dist=0.00012, detail=12.0, stretch=(0.005, 1.0, 1.0), rough_amt=0.09)
    # a second, coarser streak layer darkens and lightens the colour a little (what makes brushing visible)
    tcb = nt.nodes.new("ShaderNodeTexCoord")
    mpb = nt.nodes.new("ShaderNodeMapping"); mpb.inputs["Scale"].default_value = (0.004, 1.0, 1.0)
    nt.links.new(tcb.outputs["Object"], mpb.inputs["Vector"])
    nb = nt.nodes.new("ShaderNodeTexNoise"); nb.inputs["Scale"].default_value = 420.0; nb.inputs["Detail"].default_value = 8.0
    nt.links.new(mpb.outputs["Vector"], nb.inputs["Vector"])
    cb_ = nt.nodes.new("ShaderNodeMix"); cb_.data_type = "RGBA"; cb_.blend_type = "MULTIPLY"
    cb_.inputs["Factor"].default_value = 1.0
    nbr = nt.nodes.new("ShaderNodeMapRange")
    nbr.inputs["To Min"].default_value = 1.0 - F["brush"]
    nbr.inputs["To Max"].default_value = 1.0 + F["brush"]
    nt.links.new(nb.outputs["Fac"], nbr.inputs["Value"])
    cb_.inputs["A"].default_value = hexc(F["panel"])
    nt.links.new(nbr.outputs["Result"], cb_.inputs["B"])
    nt.links.new(cb_.outputs["Result"], pp.inputs["Base Color"])
    strip_m, spp = M.principled("strip", F["strip"], 0.8, 0.36)
    ink_dark, _ = M.principled("ink_dark", "#141517", 0.0, 0.6, Specular_IOR_Level=0.15)
    ink_name, _ = M.principled("ink_name", "#141517", 0.0, 0.6, Specular_IOR_Level=0.15)
    dark_well, _ = M.principled("dark_well", "#070606", 0.0, 0.7, Specular_IOR_Level=0.1)

    def ink(name, col, emit, spec=0.5, rough=0.55):
        m, p = M.principled(name, col, 0.0, rough, Specular_IOR_Level=spec)
        p.inputs["Emission Color"].default_value = hexc(col)
        p.inputs["Emission Strength"].default_value = emit
        m.cycles.emission_sampling = "NONE"  # a glow, not a light: keeps the light tree the same for every face
        return m
    # printed ink: pale ink glows a little (stays legible in shade); dark ink is matte (no sheen to grey it)
    dark_ink = F["ink_emit"] == 0
    ink_mark = ink("ink_mark", F["wordmark"], F["ink_emit"] * 1.2, *((0.05, 0.8) if dark_ink else ()))
    ink_lbl = ink("ink_lbl", F["label"], F["ink_emit"], *((0.05, 0.8) if dark_ink else ()))
    ink_sel = ink("ink_sel", F["sel_on"], 0.9)
    ink_dim = ink("ink_dim", F["sel_dim"], 0.3)
    ink_pale = ink("ink_pale", PALE_INK, 0.12)
    em_on = M.emission("light_on", ORANGE, 1.7)
    # the chosen amp's lens: lit, but outside the light tree (emission sampling off), so the frame's
    # sampling, and with it the noise outside the head, is the same for every amp
    sel_on_m = M.emission("sel_on", ORANGE, 2.2)
    sel_on_m.cycles.emission_sampling = "NONE"
    sel_off_m, _ = M.principled("sel_off", "#1c1512", 0.0, 0.12, Specular_IOR_Level=0.9, Coat_Weight=0.6,
                                Coat_Roughness=0.05)
    # an off light keeps a vanishing emission (invisible) so the light list, and with it the sampling
    # noise of the whole frame, is the same in every state
    smoked_pin = smoked_m.copy()
    _sp = smoked_pin.node_tree.nodes["Principled BSDF"].inputs
    _sp["Emission Color"].default_value = hexc(ORANGE)
    _sp["Emission Strength"].default_value = 1e-4
    cab_ring_m = em_on if cab else smoked_pin
    bar_m = M.emission("bar", "#111316", 1.0)
    barline_m = M.emission("barline", "#262a2f", 1.0)
    outline_m = M.emission("outline", "#4a4f56", 1.0)
    slot_m = M.emission("slot", "#0b0c0e", 1.0)
    t_label = M.emission("t_label", "#8b9097", 1.0)

    def point(name, x, y, z, on, energy):
        pl = bpy.data.lights.new(name, "POINT")
        pl.color = hexc(ORANGE)[:3]
        pl.energy = energy if on else energy * 1e-5
        pl.shadow_soft_size = S(3)
        po = bpy.data.objects.new(name, pl)
        po.visible_glossy = False  # a diffuse tint only: no specular sparkles on knob skirts and chamfers
        sc.collection.objects.link(po)
        po.location = (S(x), S(-y), S(z))
        return po

    def screw(x, y, z, r=4.0, rot=0.0, mat=None):
        """Pan-head screw with a hex socket: a dome lathe and a dark hexagon on its crown."""
        h = r * 0.5
        prof = [(r, 0), (r, h * 0.3), (r * 0.9, h * 0.7), (r * 0.68, h * 0.95), (r * 0.38, h * 1.08), (0.05, h * 1.12)]
        lathe("screw", prof, [mat or screw_m], loc=(x, -y, z), n=40, angle=50)
        hx = [(x + px, -y + py, z + h * 1.02) for px, py in hexagon(r * 0.36, rot)]
        flat_mesh("socket", hx, [tuple(range(6))], dark_well)

    def bead(name, x0, x1, y0, y1, rad, z, r, mat):
        """Piping: a half-round bead of radius r along a rounded-rect outline (px rect), on the plane z."""
        rings = []
        for i in range(13):
            th = math.pi * i / 12
            d = r * math.cos(th)
            rings.append(ring_of(rrect(*prect(x0 - d, x1 + d, y0 - d, y1 + d), rad + d), z + r * math.sin(th) * 0.9))
        return loft(name, rings, [mat], cap_start=False, cap_end=False, angle=60)

    def corner(name, x, y, sx, sy, z0, z1, size=34.0, r_out=16.0, mat=None, over=1.5):
        """Corner protector over the shell corner at px (x, y); sx/sy = +1 grows right/down into the box."""
        xa, xb = sorted((x - over * sx, x + size * sx))   # `over`: px it wraps past the shell's edge
        ya, yb = sorted((y - over * sy, y + size * sy))
        # radii (bottom-right, top-right, top-left, bottom-left), world y up: px "down" = world bottom
        key = (sx, sy)
        rr = {(1, 1): (5, 5, r_out, 5), (-1, 1): (5, r_out, 5, 5), (1, -1): (5, 5, 5, r_out), (-1, -1): (r_out, 5, 5, 5)}[key]
        b = 7.0
        rings = [ring_of(rrect4(*prect(xa, xb, ya, yb), rr), 0.0), ring_of(rrect4(*prect(xa, xb, ya, yb), rr), z1 - z0 - b)]
        for th in [90 * i / 8 for i in range(1, 9)]:
            d = b * (1 - math.cos(math.radians(th)))
            rings.append(ring_of(rrect4(*prect(xa + d, xb - d, ya + d, yb - d), tuple(max(q - d, 0.3) for q in rr)),
                                 z1 - z0 - b + b * math.sin(math.radians(th))))
        return loft(name, rings, [mat or corner_m], loc=(0, 0, z0), angle=40)

    # ---- backdrop wall and top bar
    wall = bpy.data.objects.new("wall", bpy.data.meshes.new("wall"))
    wall.data.from_pydata([(-S(300), S(-1000), 0), (S(1600), S(-1000), 0), (S(1600), S(300), 0), (-S(300), S(300), 0)], [], [(0, 1, 2, 3)])
    wall.data.materials.append(wall_m)
    sc.collection.objects.link(wall)
    rect_plane("bar", 0, W, 0, 84, S(0.0) + 0.0008, bar_m)
    rect_plane("barline", 0, W, 83, 84, 1.6, barline_m)
    for nm, x in (("INPUT", 64), ("GATE", 164), ("OUTPUT", W - 64)):
        o = annulus("ring_" + nm, x, 36, 16.25, 17.75, 2.4, outline_m)
        reg["knobring_" + nm] = ("ring", [o])
        lb = ty.text(nm, x, 74, t_label, "Medium", px=10, track=0.18, z=2.4)
        reg["label_" + nm] = ("textrect", lb)
    for nm, x0 in (("meterL", 22), ("meterR", W - 28)):
        o = rect_plane(nm, x0, x0 + 6, 14, 70, 2.0, slot_m)
        reg[nm] = ("rect", [o])

    # Callback's knob tops: the same finish, its colour ramp scaled by CB_KNOB_TOP (see there)
    knob_top_cb = knob_top.copy()
    knob_top_cb.name = "knob_top_cb"
    for n_ in knob_top_cb.node_tree.nodes:
        if n_.type == "VALTORGB":
            for e_ in n_.color_ramp.elements:
                e_.color = tuple(c_ * CB_KNOB_TOP for c_ in e_.color[:3]) + (1.0,)

    def knob(name, cx, cy, R, hgt, zbase, top=None):
        # skirt flares out toward the base (so the knurl shows from above), 1.5 mm 45 deg chamfer, flat top
        t = hgt
        taper = 4.0
        prof = [(R, 0), (R - taper * 0.25, t * 0.25), (R - taper, t - 1.5), (R - taper - 1.5, t)]
        kn = lathe(name, prof, [knob_skirt, top or knob_top, knob_chamfer], loc=(cx, -cy, zbase), n=144,
                   matfn=lambda c, nrm: 1 if nrm.z > 0.99 and c[2] > 0.5 * t else (2 if c[2] > t - 1.6 else 0), angle=38,
                   knurl={0: 0.6, 1: 0.6})
        reg["knob_" + name] = ("circle", [kn])
        # its contact shadow on the plate: what parts a dark knob from a dark face
        contact(name + "_sh", (cx - R, cx + R, cy - R, cy + R), R, KNOB_SH[0], KNOB_SH[1], zbase + 0.05, off=(1.5, 2.5))
        return kn

    # ---- pedals: one construction for all three (lofted rounded box with a rolled front edge, the same
    # knob, LED ring in a bezel, hex nut and stainless footswitch, optional top jacks)
    def pedal(rect, finish, ink_l, ink_n, rad, depth, knobs, knob_r, knob_h, lbl_base, name, ring_y, fs_y, on, tags,
              jacks=(), z0=PEDAL_Z0):
        """knobs: (name, label, label reg, kx, ky, label baseline), px from the pedal's top-left; knob_r a
        number or one per knob. jacks: ("top", x) or ("left"|"right", y), px from the pedal's edge."""
        x0, x1, y0, y1 = rect
        cxp = (x0 + x1) / 2
        PB = 5.0
        contact(tags["body"] + "_sh", rect, rad, BODY_SH[0], BODY_SH[1], 0.3)
        rings = [ring_of(rrect(*prect(x0, x1, y0, y1), rad), 0.0), ring_of(rrect(*prect(x0, x1, y0, y1), rad), depth - PB)]
        for th in [90 * i / 10 for i in range(1, 11)]:
            d = PB * (1 - math.cos(math.radians(th)))
            z = depth - PB + PB * math.sin(math.radians(th))
            rings.append(ring_of(rrect(*prect(x0 + d, x1 - d, y0 + d, y1 - d), rad - d), z))
        body = loft(tags["body"], rings, [finish], loc=(0, 0, z0), angle=40)
        reg[tags["body"]] = ("rect", [body])
        front = z0 + depth
        jz = z0 + depth / 2 + 4
        for i, (side, off) in enumerate(jacks):
            # a jack's lathe runs along its local +z; turned to point up (top) or out of a side
            loc, rot = {"top": ((x0 + off, -y0, jz), (-90, 0, 0)), "left": ((x0, -(y0 + off), jz), (0, -90, 0)),
                        "right": ((x1, -(y0 + off), jz), (0, 90, 0))}[side]
            prof = [(7.5, 0), (7.5, 6.5), (6.8, 7.4), (5.0, 7.8)]
            o = lathe("jack", prof, [chrome_m], loc=loc, rot=rot, n=48)
            reg[tags["jack"].format(x=int(x0 + off), i=i)] = ("circle", [o])
            loft("jacknut", [poly_ring(hexagon(9.5), 0), poly_ring(hexagon(9.5), 3.5), poly_ring(hexagon(8.7), 4.0)],
                 [nut_m], loc=loc, rot=rot, angle=30)
        for k, (kname, label, lreg, kx, ky, lb) in enumerate(knobs):
            kr = knob_r[k] if isinstance(knob_r, tuple) else knob_r
            knob(kname, x0 + kx, y0 + ky, kr, knob_h, front,
                 knob_top_cb if kname in ("TIME", "FEEDBACK", "DMIX") else None)
            o = ty.text(label, x0 + kx, y0 + lb, ink_l, "SemiBold", px=11, track=0.2, z=front + 0.35)
            reg[lreg] = ("textrect", o)
        text, base, kw = name
        nm = ty.fitted(text, NAME["font"], cxp, y0 + base, kw.get("width"), ink_n, z=front + 0.35, track=NAME["track"],
                       size=kw.get("size"))
        reg[tags["name"]] = ("textrect", nm)
        # crisp ring: emission only on the annulus, dark recessed well inside, thin polished bezel round it
        ry = y0 + ring_y
        ring = annulus(tags["ring"], cxp, ry, 5.5, 8.0, front + 0.35, em_on if on else smoked_pin)
        reg[tags["ring"]] = ("circle", [ring])
        lathe("pedal_well", [(8.8, 0.1), (8.8, 0.2)], [dark_well], loc=(cxp, -ry, front), n=96)
        rgb = [circle(r, z, 96) for r, z in [(9.9, 0), (9.9, 0.9), (9.4, 1.3), (8.9, 1.3), (8.5, 0.9), (8.2, 0.3), (8.1, 0.15)]]
        loft("bezel", rgb, [bezel_m], loc=(cxp, -ry, front), cap_start=False, cap_end=False, angle=40)
        point(tags["ring"] + "_pt", cxp, ry, front + 10, on, 0.04)
        fy = y0 + fs_y
        nut = loft("fs_nut", [poly_ring(hexagon(28, 30), 0), poly_ring(hexagon(28, 30), 5.0), poly_ring(hexagon(26.3, 30), 6.5)],
                   [nut_m], loc=(cxp, -fy, front), angle=30)
        reg[tags["nut"]] = ("circle", [nut])
        # stepped stainless profile: ring step (r 23.5) on the nut, then the domed cap (r 20)
        prof = [(23.5, 5.0), (23.5, 8.6), (22.8, 9.6), (21.4, 10.0), (20.0, 10.3), (20.0, 14.5), (19.4, 16.6),
                (17.6, 18.6), (14.0, 20.2), (9.0, 21.1), (4.0, 21.5), (0.05, 21.6)]
        fs = lathe("fs", prof, [steel_m], loc=(cxp, -fy, front), n=96, angle=50)
        reg[tags["fs"]] = ("circle", [fs])
        return body

    # Overbite: as accepted (titanium, dark ink, name width 162), only moved down
    pedal(OVB, ti_m, ink_dark, ink_name, 20, 55.0,
          (("PDRIVE", "DRIVE", "label_DRIVE", 58, 88, 136), ("PLEVEL", "LEVEL", "label_LEVEL", 162, 88, 136),
           ("PTONE", "TONE", "label_TONE", 110, 182, 238)), 31, 20, None,
          (NAME["text"], NAME["base"], {"width": NAME["width"]}), 338, 386, od,
          {"body": "pedal", "jack": "jack_{x}", "name": "name_OVERBITE", "ring": "loopring_pedal",
           "nut": "footswitch_nut", "fs": "footswitch"}, jacks=(("top", 40), ("top", 180)))
    small = ty.last_size * SMALL_NAME
    # the compact pair, 210x240, Overbite's parts at Overbite's sizes: Hangtime's knobs at r 31 like DRIVE and
    # LEVEL, Callback's three at r 24 (the most the row holds with FEEDBACK's label clear). Both share one
    # label row, then the name, the LED and the footswitch on the centre axis in Overbite's rhythm
    # (name baseline -> LED -> footswitch: 28 / 48 px there, CP_RY-CP_NB / CP_FY-CP_RY here)
    KLB = CP_KY + 31 + 17
    pedal(DLY, teal_m, ink_pale, ink_pale, 18, 52.0,
          (("TIME", "TIME", "label_TIME", 105 - CP_DX3, KLB - 41, KLB),
           ("FEEDBACK", "FEEDBACK", "label_FEEDBACK", 105, KLB - 41, KLB),
           ("DMIX", "MIX", "label_DMIX", 105 + CP_DX3, KLB - 41, KLB)), 24, 18, None,
          ("Callback", CP_NB, {"size": small}), CP_RY, CP_FY, delay,
          {"body": "pedal_delay", "jack": "jack_delay_{i}", "name": "name_CALLBACK", "ring": "loopring_delay",
           "nut": "footswitch_nut_delay", "fs": "footswitch_delay"}, jacks=PEDAL_JACKS)
    pedal(REV, indigo_m, ink_pale, ink_pale, 18, 52.0,
          (("SIZE", "SIZE", "label_SIZE", 105 - CP_DX2, CP_KY, KLB), ("RMIX", "MIX", "label_RMIX", 105 + CP_DX2, CP_KY, KLB)),
          31, 20, None,
          ("Hangtime", CP_NB, {"size": small}), CP_RY, CP_FY, reverb,
          {"body": "pedal_reverb", "jack": "jack_reverb_{i}", "name": "name_HANGTIME", "ring": "loopring_reverb",
           "nut": "footswitch_nut_reverb", "fs": "footswitch_reverb"}, jacks=PEDAL_JACKS)

    # ---- amp head: tolex shell with a chamfered front, piping round one recess that holds two plates:
    # the faceplate (wordmark, four knobs, CAB toggle) and the selector strip (four amps, one LED each)
    HZ0, HD, RD = 4.0, HEAD_D, 10.0
    head_front = HZ0 + HD
    contact("head_sh", HEAD, 14, BODY_SH[0] * 1.4, BODY_SH[1], 0.3, off=(3, 5))
    ch = prect(*HEAD_OPEN)
    chx0, chx1, chy0, chy1 = ch
    outer = prect(*HEAD)
    rings = round_rings(outer, HD, 14, SHELL_EDGE)
    cb = 1.2
    rings.append(ring_of(rrect(chx0 - cb, chx1 + cb, chy0 - cb, chy1 + cb, 9 + cb), HD))
    rings.append(ring_of(rrect(*ch, 9), HD - cb))
    rings.append(ring_of(rrect(*ch, 9), HD - RD))

    def head_mat(c, n):
        inside = chx0 - 3 <= c[0] <= chx1 + 3 and chy0 - 3 <= c[1] <= chy1 + 3
        if inside and c[2] > HD - RD - 0.3 and abs(n.z) < 0.95:
            return 1
        if inside and abs(c[2] - (HD - RD)) < 0.2 and n.z > 0.9:
            return 2
        return 0
    head = loft("head", rings, [head_m, head_wall, head_floor, head_cham, edge_m], loc=(0, 0, HZ0), matfn=head_mat, angle=38)
    reg["head"] = ("rect", [head])
    e = cb + 1.0  # the bead rides the opening's outer bevel edge, half on the tolex
    # the parts whose finish changes with the face stay out of other objects' reflections (Overbite's edge
    # would mirror them), so everything outside the head's rect is the same picture for every amp
    face_parts = [bead("head_piping", HEAD_OPEN[0] - e, HEAD_OPEN[1] + e, HEAD_OPEN[2] - e, HEAD_OPEN[3] + e, 9 + e,
                       head_front, 2.0, trim_m)]
    hx0, hx1, hy0, hy1 = HEAD
    for (x, y, sx, sy) in ((hx0, hy0, 1, 1), (hx1, hy0, -1, 1), (hx0, hy1, 1, -1), (hx1, hy1, -1, -1)):
        # flush with the shell (no wrap past it), so the head's parts stay inside its rect
        face_parts.append(corner("head_corner", x, y, sx, sy, HZ0 + 4, head_front + 3.0, size=26, r_out=15.0, over=0.0))
    for o in face_parts:
        o.visible_glossy = False  # (and every other object finished in a face material: see before the render)
    floor_z = head_front - RD
    PT = 2.5  # plate thickness

    def plate(name, rect, r, mat):
        x0, x1, y0, y1 = rect
        b = 1.1
        rings = [ring_of(rrect(*prect(x0, x1, y0, y1), r), 0.0), ring_of(rrect(*prect(x0, x1, y0, y1), r), PT - b),
                 ring_of(rrect(*prect(x0 + b, x1 - b, y0 + b, y1 - b), r - b), PT)]
        o = loft(name, rings, [mat, plate_edge_m], loc=(0, 0, floor_z),
                 matfn=lambda c, nrm: 0 if nrm.z > 0.999 else 1, angle=30)
        reg[name] = ("rect", [o])
        return o
    plate("faceplate", FACEPLATE, 6, panel_m)
    plate("selector_strip", STRIP, 5, strip_m)
    pz = floor_z + PT
    for x, y in ((FACEPLATE[0] + 10, FACEPLATE[2] + 10), (FACEPLATE[1] - 10, FACEPLATE[2] + 10),
                 (FACEPLATE[0] + 10, FACEPLATE[3] - 10), (FACEPLATE[1] - 10, FACEPLATE[3] - 10)):
        screw(x, y, pz, rot=(x * 7 + y * 3) % 60)
    sy_ = (STRIP[2] + STRIP[3]) / 2
    for x in (STRIP[0] + 10, STRIP[1] - 10):
        screw(x, sy_, pz, r=3.4, rot=(x * 11) % 60)
    def spread_ink(objs):
        """Dark ink on a light plate reads thinner than pale ink on a dark one: spread it a hair."""
        if dark_ink:
            for ob in objs:
                ob.data.offset = S(INK_SPREAD)
    for nm, x in AMP_KNOBS:
        knob("A" + nm, x, AMP_KY, 27, 18.5, pz)
        o = ty.text(nm, x, AMP_LBL, ink_lbl, "SemiBold", px=11, track=0.2, z=pz + 0.35)
        spread_ink(o)
        reg["label_" + nm] = ("textrect", o)
    # wordmark: cap height centred on the knob-and-label group
    wm = ty.word("BleepLoop", FACEPLATE[0] + 27, 232, ink_mark, "SemiBold", px=22, z=pz + 0.35)
    spread_ink(wm)
    reg["wordmark"] = ("textrect", wm)
    o = ty.text("CAB", CABX, AMP_LBL, ink_lbl, "SemiBold", px=11, track=0.2, z=pz + 0.35)
    spread_ink(o)
    reg["label_CAB"] = ("textrect", o)
    cring = annulus("cab_ring", CABX, AMP_KY, 12, 15, pz + 0.35, cab_ring_m)
    reg["loopring_cab"] = ("circle", [cring])
    lathe("cab_well", [(16.0, 0.1), (16.0, 0.2)], [dark_well], loc=(CABX, -AMP_KY, pz), n=96)
    rgb = [circle(r, z, 96) for r, z in [(18.0, 0), (18.0, 0.9), (17.5, 1.3), (17.0, 1.3), (16.6, 0.9), (16.2, 0.3), (16.1, 0.15)]]
    loft("cab_bezel", rgb, [bezel_m], loc=(CABX, -AMP_KY, pz), cap_start=False, cap_end=False, angle=40)
    point("cab_pt", CABX, AMP_KY, pz + 10, cab, 0.03)
    # toggle: nut + bushing + bat
    tnut = loft("t_nut", [poly_ring(hexagon(9.5, 30), 0), poly_ring(hexagon(9.5, 30), 3.0), poly_ring(hexagon(8.6, 30), 3.6)],
                [nut_m], loc=(CABX, -AMP_KY, pz), angle=30)
    lathe("t_bush", [(5.0, 3.0), (5.0, 7.0), (4.2, 7.6), (3.4, 7.8)], [chrome_m], loc=(CABX, -AMP_KY, pz), n=48)
    reg["toggle"] = ("circle", [tnut])
    tilt = -58 if cab else 58
    lever = lathe("t_lever", [(2.8, 0), (2.7, 1.5), (2.4, 6), (2.0, 11), (1.7, 14), (1.35, 15.3), (0.7, 15.9), (0.05, 16.1)],
                  [chrome_m], loc=(CABX, -AMP_KY, pz + 7.4), rot=(tilt, 0, 0), n=40, angle=60)
    reg["toggle_lever"] = ("circle", [lever])
    # selector strip: per slot a tiny lens sunk in a dark hole left of the amp's name; the four units (lens +
    # name) sit with equal gaps between them across SEL_SPAN, centred on the strip
    madv = ty.m["SemiBold"]
    lr, gap = SEL_LENS, 7.0
    tws = [sum(madv["adv"][c] for c in AMPS[p]) / madv["upm"] * 11 + 0.2 * 11 * (len(AMPS[p]) - 1) for p in SCREEN]
    units = [2 * lr + gap + tw for tw in tws]
    pitch_gap = (SEL_SPAN - sum(units)) / 3
    x0 = (STRIP[0] + STRIP[1]) / 2 - SEL_SPAN / 2
    spill_m = None
    for s, p in enumerate(SCREEN):
        nm = AMPS[p]
        dx = x0 + lr
        lit = p == amp
        lathe("sel_hole", [(lr + 1.0, -0.4), (lr + 1.0, 0.02)], [dark_well], loc=(dx, -sy_, pz), n=48)
        lens = lathe("sel_led", [(lr, -0.3), (lr, 0.0), (lr * 0.8, 0.35), (lr * 0.45, 0.55), (0.05, 0.6)],
                     [sel_on_m if lit else sel_off_m], loc=(dx, -sy_, pz), n=48, angle=60)
        reg[f"selector_led_{p}"] = ("circle", [lens])
        if lit:
            # the lens's faint spill on the plate: an emissive disc fading out from the lens (not sampled as a light)
            spill_m = M.new("spill")
            nt = spill_m.node_tree
            o_ = nt.nodes.new("ShaderNodeOutputMaterial")
            t_ = nt.nodes.new("ShaderNodeTexCoord")
            ln = nt.nodes.new("ShaderNodeVectorMath"); ln.operation = "LENGTH"
            nt.links.new(t_.outputs["Object"], ln.inputs[0])
            mr_ = nt.nodes.new("ShaderNodeMapRange")
            mr_.inputs["From Min"].default_value = S(lr + 0.6)
            mr_.inputs["From Max"].default_value = S(SPILL_R)
            mr_.inputs["To Min"].default_value = 1.0
            mr_.inputs["To Max"].default_value = 0.0
            nt.links.new(ln.outputs["Value"], mr_.inputs["Value"])
            pw = nt.nodes.new("ShaderNodeMath"); pw.operation = "POWER"; pw.inputs[1].default_value = 2.6
            nt.links.new(mr_.outputs["Result"], pw.inputs[0])
            em_ = nt.nodes.new("ShaderNodeEmission"); em_.inputs["Color"].default_value = hexc(ORANGE)
            sm = nt.nodes.new("ShaderNodeMath"); sm.operation = "MULTIPLY"; sm.inputs[1].default_value = SPILL_K
            nt.links.new(pw.outputs["Value"], sm.inputs[0])
            nt.links.new(sm.outputs["Value"], em_.inputs["Strength"])
            tr_ = nt.nodes.new("ShaderNodeBsdfTransparent")
            ad = nt.nodes.new("ShaderNodeAddShader")
            nt.links.new(tr_.outputs["BSDF"], ad.inputs[0]); nt.links.new(em_.outputs["Emission"], ad.inputs[1])
            nt.links.new(ad.outputs["Shader"], o_.inputs["Surface"])
            spill_m.cycles.emission_sampling = "NONE"
            sp = flat_mesh("sel_spill", [(-SPILL_R, -SPILL_R, 0), (SPILL_R, -SPILL_R, 0), (SPILL_R, SPILL_R, 0),
                                         (-SPILL_R, SPILL_R, 0)], [(0, 1, 2, 3)], spill_m)
            sp.location = (S(dx), S(-sy_), S(pz + 0.05))
            for a in ("shadow", "glossy", "diffuse"):
                setattr(sp, "visible_" + a, False)
        o = ty.text(nm, x0 + 2 * lr + gap, sy_ + 4.0, ink_sel if lit else ink_dim, "SemiBold", px=11, track=0.2,
                    align="left", z=pz + 0.35)
        reg[f"selector_{p}"] = ("textrect", o)
        x0 += units[s] + pitch_gap
    # feet between head and cab
    for x in (hx0 + 44, hx1 - 44):
        for zf in (HZ0 + HD - 25, HZ0 + 28):
            lathe("foot", [(9.5, 0), (9.5, 9.0), (8.2, 10.0), (0.05, 10.0)], [rubber_m], loc=(x, -hy1, zf), rot=(90, 0, 0), n=40)

    # ---- cabinet: tolex shell, piping round the front opening, a perforated steel grille screwed to the
    # baffle frame 14 mm behind the front, the speaker deep behind it
    CZ0, CD = 2.0, CAB_D
    contact("cab_sh", CABR, 14, BODY_SH[0] * 1.4, BODY_SH[1], 0.3, off=(3, 5))
    cab_o = prect(*CABR)
    OPC = (CABR[0] + 28, CABR[1] - 28, CABR[2] + 28, CABR[3] - 28)   # the grille
    FI = CAB_FRAME                                                     # the frame's visible width
    OPF = (OPC[0] - FI, OPC[1] + FI, OPC[2] - FI, OPC[3] + FI)       # the front opening
    op, of = prect(*OPC), prect(*OPF)
    BV = CAB_BEVEL_D
    # the frame round the grille: a 45-ish degree bevel from the front opening down to the grille plane
    # (seen from the front, the lower bevel faces the key and lights up, the upper one falls into shade),
    # then the baffle's walls straight down to the driver
    rings = round_rings(cab_o, CD, 14, SHELL_EDGE) + [
             ring_of(rrect(*of, 6 + FI), CD), ring_of(rrect(*of, 6 + FI), CD - 1.0)]
    for i in range(1, 7):
        t = i / 6
        d = FI * t
        rings.append(ring_of(rrect(of[0] + d, of[1] - d, of[2] + d, of[3] - d, 6 + FI - d), CD - 1.0 - (BV - 1.0) * t))
    rings += [ring_of(rrect(*op, 6), CD - BV - 0.5), ring_of(rrect(*op, 6), CD - DRV_D - 60)]

    def cab_mat(c, n):
        inside = of[0] - 2 <= c[0] <= of[1] + 2 and of[2] - 2 <= c[1] <= of[3] + 2
        if inside and c[2] < CD - BV - 0.2:
            return 1
        if inside and c[2] < CD - 0.5:
            return 2
        return 0
    cabo = loft("cab", rings, [cab_m, baffle_m, frame_m, edge_m], loc=(0, 0, CZ0), matfn=cab_mat, angle=30)
    reg["cab"] = ("rect", [cabo])
    bead("cab_piping", OPF[0] - 1, OPF[1] + 1, OPF[2] - 1, OPF[3] + 1, 7.0 + FI, CZ0 + CD, 2.0, cab_trim_m)
    for (x, y, sx, sy) in ((CABR[0], CABR[2], 1, 1), (CABR[1], CABR[2], -1, 1)):
        corner("cab_corner", x, y, sx, sy, CZ0 + 4, CZ0 + CD + 3.0, size=28, r_out=15.0, mat=cab_corner_m)
    # the driver on the baffle, DRV_D behind the front: a cast basket rim with four bolts, a rubber roll
    # surround, a ribbed paper cone dished toward the middle, a domed dust cap. Lit by its own key (light
    # linked to these parts only) so it reads through the grille
    ccx, ccy = (op[0] + op[1]) / 2, (op[2] + op[3]) / 2
    bz = CZ0 + CD - DRV_D
    # the baffle board: the grille's rect with the driver's round cut-out (one ring of the rect lofted to a
    # circle at the same angles)
    bpts = rrect(*op, 6, na=30, k=8)
    bin_ = [(ccx + 150 * math.cos(math.atan2(y - ccy, x - ccx)), ccy + 150 * math.sin(math.atan2(y - ccy, x - ccx)))
            for x, y in bpts]
    drv = [loft("drv_baffle", [ring_of(bin_, bz - 0.5), ring_of(bpts, bz - 0.5)], [baffle_m],
                cap_start=False, cap_end=False)]
    drv.append(lathe("drv_rim", [(176, 0), (176, 2.5), (174, 4.0), (162, 4.0), (158, 3.0), (156, 1.0)],
                     [basket_m], loc=(ccx, ccy, bz), n=144, angle=35, caps=(False, False)))
    for k in range(4):
        a = math.radians(45 + 90 * k)
        drv.append(lathe("drv_bolt", [(5.5, 0), (5.5, 1.8), (4.6, 2.8), (2.5, 3.3), (0.05, 3.4)], [basket_m],
                         loc=(ccx + 167 * math.cos(a), ccy + 167 * math.sin(a), bz + 4.0), n=32, angle=50))
    sur = [(157, 1.0)] + [(146 + 10 * math.cos(math.pi * i / 10), 1.0 + 7 * math.sin(math.pi * i / 10)) for i in range(1, 10)] + [(135, 1.0)]
    drv.append(lathe("drv_surround", sur, [surround_m], loc=(ccx, ccy, bz), n=144, angle=50, caps=(False, False)))
    # cone: from the middle (closed under the dust cap) out and up to the surround
    cone_prof = [(0.05, -25.0)] + [(135 - 85 * t, 1.0 - 26 * t ** 0.85) for t in (1.0, 0.85, 0.7, 0.55, 0.4, 0.25, 0.1, 0.0)]
    drv.append(lathe("drv_cone", cone_prof, [cone_m], loc=(ccx, ccy, bz), n=144, angle=50, caps=(False, False)))
    cap = [(52, -25.0)] + [(52 * math.cos(math.radians(a)), -25.0 + 14 * math.sin(math.radians(a))) for a in (15, 30, 45, 60, 75)] + [(0.05, -11.0)]
    drv.append(lathe("drv_cap", cap, [dustcap_m], loc=(ccx, ccy, bz), n=96, angle=60))
    # perforated grille: hex mask image as alpha
    gw, gh = OPC[1] - OPC[0], OPC[3] - OPC[2]
    maskpath = os.path.join(OUT, f"grille-mask-{int(gw)}x{int(gh)}.png")
    if not os.path.exists(maskpath):
        make_mask(maskpath, gw, gh)
    img = bpy.data.images.load(maskpath)
    img.colorspace_settings.name = "Non-Color"
    grille_m = bpy.data.materials.new("grille")
    grille_m.use_nodes = True
    nt = grille_m.node_tree
    nt.nodes.clear()
    out = nt.nodes.new("ShaderNodeOutputMaterial")
    tex = nt.nodes.new("ShaderNodeTexImage")
    tex.image = img
    tex.interpolation = "Linear"
    tex.extension = "CLIP"
    pb = nt.nodes.new("ShaderNodeBsdfPrincipled")
    gsp = nt.nodes.new("ShaderNodeSeparateXYZ")
    gtc = nt.nodes.new("ShaderNodeTexCoord")
    nt.links.new(gtc.outputs["Object"], gsp.inputs["Vector"])
    gmr = nt.nodes.new("ShaderNodeMapRange")
    gmr.inputs["From Min"].default_value = -0.74
    gmr.inputs["From Max"].default_value = -0.40
    nt.links.new(gsp.outputs["Y"], gmr.inputs["Value"])
    gcr = nt.nodes.new("ShaderNodeValToRGB")
    gcr.color_ramp.elements[0].color = hexc("#232427")
    gcr.color_ramp.elements[1].color = hexc("#6a6c72")
    nt.links.new(gmr.outputs["Result"], gcr.inputs["Fac"])
    # the unperforated margin reads as part of the dark frame, not as a lit silver band: by its distance from
    # the grille's edge (UV over the grille's rect, in px), the base goes to the frame's satin black
    guv = nt.nodes.new("ShaderNodeSeparateXYZ")
    nt.links.new(gtc.outputs["UV"], guv.inputs["Vector"])
    def _mm(a, b, op_, k=None):
        n_ = nt.nodes.new("ShaderNodeMath"); n_.operation = op_
        for i_, v_ in enumerate((a, b)):
            if isinstance(v_, (int, float)):
                n_.inputs[i_].default_value = v_
            else:
                nt.links.new(v_, n_.inputs[i_])
        return n_.outputs["Value"]
    ex = _mm(_mm(guv.outputs["X"], gw, "MULTIPLY"), _mm(_mm(1.0, guv.outputs["X"], "SUBTRACT"), gw, "MULTIPLY"), "MINIMUM")
    ey = _mm(_mm(guv.outputs["Y"], gh, "MULTIPLY"), _mm(_mm(1.0, guv.outputs["Y"], "SUBTRACT"), gh, "MULTIPLY"), "MINIMUM")
    emr = nt.nodes.new("ShaderNodeMapRange")
    emr.inputs["From Min"].default_value = GRILLE_MARGIN_DARK[0]
    emr.inputs["From Max"].default_value = GRILLE_MARGIN_DARK[1]
    nt.links.new(_mm(ex, ey, "MINIMUM"), emr.inputs["Value"])
    gmx = nt.nodes.new("ShaderNodeMix"); gmx.data_type = "RGBA"
    gmx.inputs["A"].default_value = hexc("#141518")
    nt.links.new(emr.outputs["Result"], gmx.inputs["Factor"])
    nt.links.new(gcr.outputs["Color"], gmx.inputs["B"])
    nt.links.new(gmx.outputs["Result"], pb.inputs["Base Color"])
    grf = nt.nodes.new("ShaderNodeMapRange")
    grf.inputs["To Min"].default_value = 0.5
    grf.inputs["To Max"].default_value = 0.26
    nt.links.new(emr.outputs["Result"], grf.inputs["Value"])
    nt.links.new(grf.outputs["Result"], pb.inputs["Roughness"])
    pb.inputs["Metallic"].default_value = 0.95
    bump = nt.nodes.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 1.0
    bump.inputs["Distance"].default_value = 0.0006
    nt.links.new(tex.outputs["Color"], bump.inputs["Height"])
    nt.links.new(bump.outputs["Normal"], pb.inputs["Normal"])
    tr = nt.nodes.new("ShaderNodeBsdfTransparent")
    mixn = nt.nodes.new("ShaderNodeMixShader")
    inv = nt.nodes.new("ShaderNodeMath")
    inv.operation = "SUBTRACT"
    inv.inputs[0].default_value = 1.0
    nt.links.new(tex.outputs["Color"], inv.inputs[1])
    # mask: white = solid, black = hole. mix factor 1 = transparent
    nt.links.new(inv.outputs["Value"], mixn.inputs["Fac"])
    nt.links.new(pb.outputs["BSDF"], mixn.inputs[1])
    nt.links.new(tr.outputs["BSDF"], mixn.inputs[2])
    nt.links.new(mixn.outputs["Shader"], out.inputs["Surface"])
    gz = CZ0 + CD - BV - 0.3
    g = flat_mesh("grille", [(op[0], op[2], gz), (op[1], op[2], gz), (op[1], op[3], gz), (op[0], op[3], gz)],
                  [(0, 1, 2, 3)], grille_m, [(0, 0), (1, 0), (1, 1), (0, 1)])
    reg["grille"] = ("rect", [g])
    for x, y in ((OPC[0] + 5, OPC[2] + 5), (OPC[1] - 5, OPC[2] + 5), (OPC[0] + 5, 640), (OPC[1] - 5, 640)):
        screw(x, y, gz, r=3.4, rot=(x * 5) % 60, mat=cab_screw_m)

    # ---- lights (metres)
    def area(name, size, energy, loc, target, shape="RECTANGLE", sy=None, spread=None):
        l = bpy.data.lights.new(name, "AREA")
        l.shape = shape
        l.size = S(size)
        if sy:
            l.size_y = S(sy)
        l.energy = energy
        o = bpy.data.objects.new(name, l)
        sc.collection.objects.link(o)
        o.location = Vector(loc) * 0.001
        d = (Vector(target) * 0.001 - o.location)
        o.rotation_euler = d.to_track_quat("-Z", "Y").to_euler()
        o.visible_camera = False
        return o
    def only(emitter, receivers, blockers=None):
        """Light linking: `emitter` (a light or an emissive object) lights only `receivers`; with `blockers`,
        only those cast its shadows."""
        c = bpy.data.collections.new(emitter.name + "_rx")
        for o in receivers:
            c.objects.link(o)
        emitter.light_linking.receiver_collection = c
        if blockers is not None:
            b = bpy.data.collections.new(emitter.name + "_bl")
            for o in blockers:
                b.objects.link(o)
            emitter.light_linking.blocker_collection = b
    oy = (OVB[2] + OVB[3]) / 2 - 363  # Overbite's own key follows it down
    # key: a soft box high to the upper left, small enough to model (shadows fall down-right)
    area("key", KEY_SIZE, KEYW, KEY_POS, (645, -400, 0), sy=KEY_SIZE * 0.75)
    area("pedalkey", 460, PKEYW, (20, 300 - oy, 380), (170, -480 - oy, 40), sy=380)
    # the right column's key: high enough that Callback and Hangtime get the same light
    area("pedalkeyR", 600, PKEYW * RKEY * 2.2, (880, -150, 650), (1115, -400, 40), sy=600)
    area("fill", 2800, FILLW, (645, -360, 1800), (645, -360, 0), sy=1700)
    area("rim", 1600, RIMW, (645, 230, 330), (645, -250, 150), sy=160)
    area("sideL", 900, RIMW * 0.5, (-250, -360, 260), (300, -360, 150), sy=160)
    area("sideR", 900, RIMW * 0.3, (1530, -360, 260), (980, -360, 150), sy=160)
    # the driver's own key from the upper left, linked to the driver alone (the grille casts none of its
    # shadow), so rim, surround and cone read through the perforation
    dk = area("drvkey", 500, DRVKEYW, (200, -200, CZ0 + CD + 260), (645, -560, CZ0 + CD - DRV_D), sy=400)
    only(dk, drv, drv)

    # reflection cards: emissive planes the camera cannot see (and that cast no shadow), seen only by
    # glossy rays, so chrome and polished steel have something large and soft to reflect
    card_m = M.emission("card", "#ffffff", CARDW)

    def card(name, loc, w, h, rot, strength=1.0):
        me = bpy.data.meshes.new(name)
        me.from_pydata([(-S(w) / 2, -S(h) / 2, 0), (S(w) / 2, -S(h) / 2, 0), (S(w) / 2, S(h) / 2, 0), (-S(w) / 2, S(h) / 2, 0)], [], [(0, 1, 2, 3)])
        me.materials.append(card_m)
        o = bpy.data.objects.new(name, me)
        sc.collection.objects.link(o)
        o.location = tuple(S(v) for v in loc)
        o.rotation_euler = tuple(math.radians(a) for a in rot)
        o.visible_camera = False
        o.visible_shadow = False
        o.visible_diffuse = False
        o.visible_glossy = True
        o.visible_transmission = False
        o.visible_volume_scatter = False
        return o
    # large soft cards above / upper left, tilted toward the pedals (for the domes and the nuts)
    card("card_top", (420, 720, 330), 1500, 420, (-68, 0, 0))
    card("card_left", (-520, -290, 300), 420, 1000, (0, -68, 0))
    card("card_diag", (-300, 380, 380), 500, 500, (-55, -30, 0))
    # softboxes, seen only by glossy rays and light-linked to the flat plates under them: what a flat metal
    # face reflects (a normal facing the camera reflects straight up), a soft fall-off from the upper left so
    # it shows a gradient instead of black. Linked, so knob tops (one look everywhere) do not see them
    def softbox(name, cx, cy, w, h, z, k, lo, col, receivers, gw=(0.45, 1.0)):
        """k: emission at the box's upper-left; falls to k * lo along gw (x, y weights of the fall-off)."""
        m = M.new(name)
        nt = m.node_tree
        o_ = nt.nodes.new("ShaderNodeOutputMaterial")
        em = nt.nodes.new("ShaderNodeEmission")
        tc_ = nt.nodes.new("ShaderNodeTexCoord")
        sp_ = nt.nodes.new("ShaderNodeSeparateXYZ")
        nt.links.new(tc_.outputs["Generated"], sp_.inputs["Vector"])
        # generated x 0..1 left to right, y 0..1 (the card is flipped to face down: y runs top-down)
        f_ = nt.nodes.new("ShaderNodeMath"); f_.operation = "MULTIPLY_ADD"
        fy = nt.nodes.new("ShaderNodeMath"); fy.operation = "MULTIPLY"; fy.inputs[1].default_value = gw[1]
        nt.links.new(sp_.outputs["Y"], fy.inputs[0])
        nt.links.new(sp_.outputs["X"], f_.inputs[0]); f_.inputs[1].default_value = gw[0]
        nt.links.new(fy.outputs["Value"], f_.inputs[2])
        rr_ = nt.nodes.new("ShaderNodeMapRange")
        rr_.inputs["From Min"].default_value = 0.0
        rr_.inputs["From Max"].default_value = 0.8 * (gw[0] + gw[1])
        rr_.inputs["To Min"].default_value = k
        rr_.inputs["To Max"].default_value = k * lo
        rr_.interpolation_type = "SMOOTHSTEP"
        nt.links.new(f_.outputs["Value"], rr_.inputs["Value"])
        nt.links.new(rr_.outputs["Result"], em.inputs["Strength"])
        em.inputs["Color"].default_value = hexc(col)
        nt.links.new(em.outputs["Emission"], o_.inputs["Surface"])
        me = bpy.data.meshes.new(name)
        me.from_pydata([(-S(w) / 2, -S(h) / 2, 0), (S(w) / 2, -S(h) / 2, 0), (S(w) / 2, S(h) / 2, 0), (-S(w) / 2, S(h) / 2, 0)], [], [(0, 1, 2, 3)])
        me.materials.append(m)
        sb = bpy.data.objects.new(name, me)
        sc.collection.objects.link(sb)
        sb.location = (S(cx), S(-cy), S(z))
        sb.rotation_euler = (math.pi, 0, 0)
        for a in ("camera", "shadow", "diffuse", "transmission", "volume_scatter"):
            setattr(sb, "visible_" + a, False)
        only(sb, receivers)
        return sb
    R = lambda n: reg[n][1][0]
    # the head's plates: a mostly left-to-right fall-off; the grille: top to bottom
    softbox("softbox", 645, 236, 680, 300, 380, SOFTW, SOFT_LO, "#e4e8ec", [R("faceplate"), R("selector_strip")],
            gw=(1.0, 0.35))
    softbox("softbox_grille", 645, 560, 680, 460, 380, SOFTW, 0.08, "#e4e8ec", [R("grille")], gw=(0.25, 1.0))
    for tag, rect in (("delay", DLY), ("reverb", REV)):  # one per pedal, so both get the same gradient
        softbox("softbox_" + tag, (rect[0] + rect[1]) / 2, (rect[2] + rect[3]) / 2, 300, 330, 300, SOFTPW, 0.3,
                "#e6ebf0", [R(n) for n in ("pedal_" + tag, "footswitch_" + tag, "footswitch_nut_" + tag)])
    # edge strips at knob / chamfer height, facing the wall's inside: what 45 deg edges reflect
    # (a normal tilted 45 deg up reflects the camera ray straight up, parallel to the wall)
    card("strip_top", (645, 420, 190), 1900, 300, (90, 0, 0))
    card("strip_left", (-380, -360, 190), 300, 1300, (0, 90, 0))
    # the cab and head hide strip_left from the right column: its own strip in the gap left of it, linked to
    # the compact pedals' knobs and footswitches (not their bodies: a lit edge there goes saturated), so their
    # chamfers catch the same light as Overbite's
    sr = card("strip_right_col", (986, -400, 75), 110, 620, (0, 90, 0))
    only(sr, [R(n) for n in ("knob_TIME", "knob_FEEDBACK", "knob_DMIX", "knob_SIZE",
                             "knob_RMIX", "footswitch_delay", "footswitch_reverb")])

    # everything finished in a material that changes with the face stays out of other objects' reflections
    face_mats = {trim_m, corner_m, screw_m, panel_m, plate_edge_m, strip_m, ink_mark, ink_lbl, ink_sel, ink_dim,
                 sel_on_m, sel_off_m} | ({spill_m} if spill_m else set())
    for ob in sc.objects:
        if ob.type in ("MESH", "FONT") and any(sl.material in face_mats for sl in ob.material_slots):
            ob.visible_glossy = False

    # ---- render
    sc.cycles.seed = 0
    sc.render.filepath = path or ""
    sc.render.image_settings.file_format = "PNG"
    sc.render.image_settings.color_mode = "RGB"
    sc.render.image_settings.color_depth = "8"
    t0 = time.time()
    if path:
        bpy.ops.render.render(write_still=True)
    dt = time.time() - t0
    print(f"RENDER {dt:.1f}s -> {path}")
    return sc, cam, reg, dt


KEYW, FILLW, RIMW, WORLDS, WALLK = 3.0, 3.0, 4.0, 0.03, 0.34
KEY_SIZE, KEY_POS = 1000, (100, 520, 1300)   # the key: px size, position (x, world y, z) in mm
TI_ROUGH = 0.38
PKEYW = 4.0
CARDW = 5.5
EDGE_BASE = "#6c6e74"
KNOBTOP_HI = "#4a4c52"  # the knob top's sheen colour at its upper-left edge
# anodised finishes: deep petrol teal, deep indigo-violet; the edge (Specular Tint) is the oxide's paler sheen
ANOD = {"delay": "#123a42", "reverb": "#2e2766"}
ANOD_EDGE = {"delay": "#a9c4c8", "reverb": "#b4b0d0"}
ANOD_ROUGH = 0.42
ANOD_COAT = 0.15        # the clear oxide's faint sheen
HEAD_D, CAB_D = 120.0, 150.0  # box depths, mm: they set only the shadow lengths
PALE_INK = "#e3e6e9"     # names and labels on the anodised pedals
CAB_SHELL = "#0d0e0f"    # the cab's tolex (its own, not the amp face's)
TOLEX_SCALE, TOLEX_BUMP, TOLEX_SPEC = 300.0, 0.7, 0.1
SHELL_EDGE = 8.0         # radius of the tolex boxes' rounded front edge
SOFTW = 1.8              # the softbox over the amp column (emission at its bright corner)
SOFT_LO = 0.2            # the head softbox's far end, as a share of SOFTW
SOFTPW = 1.2             # the softbox over the compact pedals
WALL_COL = "#1b1e23"     # neutral-cool
POOL_C, POOL_R, POOL_K = (645, 240), (800, 560), (2.0, 0.5)  # the wall's pool: centre, radii (px), albedo in/out
BODY_SH = (16, 0.65)     # contact shadow under a pedal, head or cab: spread px, strength
KNOB_SH = (7, 0.75)      # contact shadow of a knob on its plate
PEDAL_Z0 = 1.0           # pedals sit on the surface
SMALL_NAME = 0.66        # the compact pedals' name size, as a share of Overbite's
# the compact pedals (px from the pedal's top-left): knob row, Callback's outer columns from the axis,
# Hangtime's columns from the axis, name baseline, LED, footswitch
CP_KY, CP_DX3, CP_DX2, CP_NB, CP_RY, CP_FY = 44, 70, 49, 132, 156, 199
PEDAL_JACKS = (("left", 44), ("right", 44))  # the compact pedals' jacks on their sides, level with the knobs
RKEY = 0.9               # the right column's key, as a share of Overbite's
CB_KNOB_TOP = 0.7        # Callback's knob tops, as a share of the knob top's colour: they sit closest under the
                         # right column's key and went greyer than every other knob (one knob look everywhere)
CAB_FRAME, CAB_BEVEL_D = 12, 12.0  # the bevelled frame round the grille: px wide, mm deep
GRILLE_MARGIN_DARK = (9.0, 16.0)   # px from the grille's edge: satin black inside the first, steel past the second
DRV_D = 46.0             # the driver's baffle behind the cab's front, mm
DRVKEYW = 6.0
DRV = {"cone": "#2a2a2c", "surround": "#18181a", "cap": "#202022", "basket": "#5a5c61"}
INK_SPREAD = 0.14        # px a dark ink spreads by on a light plate
SEL_LENS, SEL_SPAN = 2.4, 420.0  # the selector's lens radius; the span its four units spread over (px)
SPILL_R, SPILL_K = 9.0, 0.45     # the lit lens's spill on the strip: radius px, strength


def make_mask(path, w_mm, h_mm, ppm=4, pitch=11.0, across=9.0, margin=8.0):
    """Perforation mask: white = solid, black = hole. Pointy-top hex holes, across-flats `across`."""
    wpx, hpx = int(w_mm * ppm), int(h_mm * ppm)
    xs = (np.arange(wpx) + 0.5) / ppm
    ys = (np.arange(hpx) + 0.5) / ppm  # y measured from bottom of opening
    X, Y = np.meshgrid(xs, ys)
    row_h = pitch * math.sqrt(3) / 2
    j0 = np.round(Y / row_h)
    best = np.full(X.shape, 1e9, dtype=np.float32)
    for dj in (-1, 0, 1):
        j = j0 + dj
        off = (j % 2) * pitch / 2
        cx = np.round((X - off) / pitch) * pitch + off
        cy = j * row_h
        lx, ly = np.abs(X - cx), np.abs(Y - cy)
        sdf = np.maximum(lx, lx * 0.5 + ly * (math.sqrt(3) / 2)) - across / 2
        best = np.minimum(best, sdf.astype(np.float32))
    hole = np.clip(0.5 - best * ppm, 0, 1)
    edge = np.minimum(np.minimum(X, w_mm - X), np.minimum(Y, h_mm - Y))
    hole *= np.clip((edge - margin) * ppm + 0.5, 0, 1)
    solid = 1.0 - hole
    img = bpy.data.images.new("hexmask_tmp", wpx, hpx, alpha=False, float_buffer=False)
    img.colorspace_settings.name = "Non-Color"
    rgba = np.empty((hpx, wpx, 4), dtype=np.float32)
    rgba[..., 0] = rgba[..., 1] = rgba[..., 2] = solid
    rgba[..., 3] = 1.0
    img.pixels.foreach_set(rgba.ravel())
    img.filepath_raw = path
    img.file_format = "PNG"
    img.save()
    bpy.data.images.remove(img)


# ----------------------------------------------------------------------------- layout readback
def project(sc, cam, co):
    v = world_to_camera_view(sc, cam, Vector(co))
    return v.x * W, (1 - v.y) * H


def obj_screen_pts(sc, cam, objs):
    dg = bpy.context.evaluated_depsgraph_get()
    xs, ys = [], []
    for ob in objs:
        ev = ob.evaluated_get(dg)
        me = ev.to_mesh()
        mw = ev.matrix_world
        for v in me.vertices:
            px, py = project(sc, cam, mw @ v.co)
            xs.append(px)
            ys.append(py)
        ev.to_mesh_clear()
    return xs, ys


def obj_screen_bbox(sc, cam, objs):
    xs, ys = obj_screen_pts(sc, cam, objs)
    return min(xs), max(xs), min(ys), max(ys)


def layout(sc, cam, reg):
    out = {"frame": [W, H], "px_note": "all numbers in output px, y down"}
    for name, (kind, objs) in reg.items():
        x0, x1, y0, y1 = obj_screen_bbox(sc, cam, objs)
        e = {"cx": round((x0 + x1) / 2, 2), "cy": round((y0 + y1) / 2, 2)}
        if kind in ("circle", "ring"):
            e["r"] = round(((x1 - x0) + (y1 - y0)) / 4, 2)
        if kind == "ring":  # an annulus: its inner radius too, the nearest vertex to the centre
            xs, ys = obj_screen_pts(sc, cam, objs)
            e["r_in"] = round(min(math.hypot(x - e["cx"], y - e["cy"]) for x, y in zip(xs, ys)), 2)
        if kind not in ("circle", "ring"):
            e.update({"x0": round(x0, 2), "x1": round(x1, 2), "y0": round(y0, 2), "y1": round(y1, 2)})
        out[name] = e
    return out


# the pedal's name: base = baseline in px below the pedal's top edge
NAME = {"font": os.path.join(OUT, "InstrumentSerif-Italic.ttf"), "text": "Overbite", "width": 162.0, "base": 310.0,
        "track": 1.0}


def main():
    argv = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else []
    os.makedirs(OUT, exist_ok=True)
    samples = int(argv[argv.index("--samples") + 1]) if "--samples" in argv else 48
    only = argv[argv.index("--only") + 1] if "--only" in argv else None
    amp_arg = argv[argv.index("--amp") + 1] if "--amp" in argv else "0"
    amps_all = amp_arg == "all"
    amp = 0 if amps_all else int(amp_arg)
    global KEYW, FILLW, RIMW, WORLDS, WALLK, PKEYW, SOFTW, RKEY
    for nm in ("KEYW", "FILLW", "RIMW", "WORLDS", "WALLK", "PKEYW", "SOFTW", "RKEY"):
        if "--" + nm.lower() in argv:
            globals()[nm] = float(argv[argv.index("--" + nm.lower()) + 1])
    # the pedal's name in another font: --name-font <ttf> [--name-text S] [--name-width px] [--name-base px] [--name-track f]
    for k, conv in (("font", str), ("text", str), ("width", float), ("base", float), ("track", float)):
        if "--name-" + k in argv:
            NAME[k] = conv(argv[argv.index("--name-" + k) + 1])
    if "--bake" in argv:
        bake(samples)
        return
    times = {}
    lay, lay_on = None, False
    for a in (range(4) if amps_all else (amp,)):
        for on, tag in ((True, "on"), (False, "off")):
            if only and only != tag:
                continue
            name = f"draft-amp{a}.png" if on else ("draft-off.png" if a == 0 else f"draft-off-amp{a}.png")
            path = None if "--dry" in argv else os.path.join(OUT, name)
            sc, cam, reg, dt = build(on, on, a, on, on, samples, path)
            times[name] = dt
            if lay is None or (on and not lay_on):
                lay, lay_on = layout(sc, cam, reg), on  # the layout of the first all-on build
    lay["render_seconds"] = {k: round(v, 1) for k, v in times.items()}
    json.dump(lay, open(os.path.join(OUT, "layout.json"), "w"), indent=1)
    print("DONE")


def bake(samples):
    """Every state the plugin needs into out/bake/, same seed/samples/denoiser, plus layout-scene.json read
    back from `base`. bake.py cuts the layers and takes the window's size and every number from these."""
    d = os.path.join(OUT, "bake")
    os.makedirs(d, exist_ok=True)
    # (tag, od, cab, amp, delay, reverb)
    states = [("base", True, True, 0, True, True), ("od-off", False, True, 0, True, True),
              ("delay-off", True, True, 0, False, True), ("reverb-off", True, True, 0, True, False)]
    states += [(f"amp-{i}", True, True, i, True, True) for i in range(1, 4)]
    states += [(f"cab-off-{i}", True, False, i, True, True) for i in range(4)]
    states += [("composed-off", False, False, 0, False, False)]
    for tag, od, cab, amp, dly, rev in states:
        sc, cam, reg, dt = build(od, cab, amp, dly, rev, samples, os.path.join(d, tag + ".png"))
        if tag == "base":
            json.dump(layout(sc, cam, reg), open(os.path.join(d, "layout-scene.json"), "w"), indent=1)
    print("DONE")


main()
