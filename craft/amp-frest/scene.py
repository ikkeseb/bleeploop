"""BleepLoop Amp editor, direction Frest: Blender draft.

Scene units: Blender metres, 1 px of the final image = 1 mm. Camera is orthographic, looking
down -Z at a wall in the z=0 plane; pixel (x, y) is world (x, -y) mm. Everything is built from
pixel numbers divided by 1000.

  blender --background --python scene.py -- --draft [--samples N] [--only on|off]
  blender --background --python scene.py -- --bake [--samples 512]   (then bake.py)
"""
import bpy, bmesh, sys, os, json, math, time
from mathutils import Vector, Matrix
from bpy_extras.object_utils import world_to_camera_view
import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "out")
W, H = 1100, 680
ORANGE = "#ff8a2a"


# ----------------------------------------------------------------------------- helpers
def lin(c):
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def hexc(h, a=1.0):
    h = h.lstrip("#")
    return (lin(int(h[0:2], 16) / 255), lin(int(h[2:4], 16) / 255), lin(int(h[4:6], 16) / 255), a)


def S_inv(v):  # world metres -> (x px, y px)
    return v.x * 1000.0, -v.y * 1000.0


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
    r = max(r, 0.3)
    pts = []
    corners = [((x1 - r, y0 + r), -90), ((x1 - r, y1 - r), 0), ((x0 + r, y1 - r), 90), ((x0 + r, y0 + r), 180)]
    for (cx, cy), a0 in corners:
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


def chamfer_rings(outer, D, rad, c=10.0, L=1.0):
    """Rings (bottom to front) of a slab with a c mm 45 deg chamfer whose two edges carry a small
    rounded fillet (leg L mm) so only a thin line of the chamfer catches light. Ends at offset c+L, z=D."""
    pts = [(0.0, 0.0), (0.0, D - c - L)]
    s = L / math.sqrt(2)
    A, K, C = (0.0, D - c - L), (0.0, D - c), (s, D - c + s)
    for t in (0.25, 0.5, 0.75, 1.0):
        pts.append(tuple((1 - t) ** 2 * A[i] + 2 * t * (1 - t) * K[i] + t * t * C[i] for i in range(2)))
    A, K, C = (c - L, D - L), (c, D), (c + L, D)
    for t in (0.0, 0.25, 0.5, 0.75, 1.0):
        pts.append(tuple((1 - t) ** 2 * A[i] + 2 * t * (1 - t) * K[i] + t * t * C[i] for i in range(2)))
    out = []
    for off, z in pts:
        out.append(ring_of(rrect(outer[0] + off, outer[1] - off, outer[2] + off, outer[3] - off, rad - off), z))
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


def lathe(name, prof, mats, loc=(0, 0, 0), rot=(0, 0, 0), n=96, matfn=None, angle=40, knurl=None):
    """prof: list of (r, z) from bottom to top, mm. knurl: set of indices of rings that alternate radius."""
    rings = []
    for idx, (r, z) in enumerate(prof):
        if knurl and idx in knurl:
            amp = knurl[idx]
            rings.append([((r - (amp if i % 2 else 0)) * math.cos(2 * math.pi * i / n),
                           (r - (amp if i % 2 else 0)) * math.sin(2 * math.pi * i / n), z) for i in range(n)])
        else:
            rings.append(circle(r, z, n))
    return loft(name, rings, mats, loc, rot, True, True, matfn, angle)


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

    def fitted(self, s, font_path, cx, ybase, width, mat, z=0.0, track=1.0):
        """One kerned text object in any font, scaled to `width` px, centred on cx, baseline at ybase."""
        c = bpy.data.curves.new("name_" + s, "FONT")
        c.body = s
        c.font = bpy.data.fonts.load(font_path)
        c.size = 1.0
        c.space_character = track
        c.align_x = "CENTER"
        ob = bpy.data.objects.new("name_" + s, c)
        bpy.context.scene.collection.objects.link(ob)
        bpy.context.view_layer.update()
        c.size = S(width) / ob.dimensions.x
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


# ----------------------------------------------------------------------------- the scene
def build(od, cab, preset, samples, path):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    sc = bpy.context.scene
    M = Mats()
    reg = {}  # name -> (kind, [objects])
    ty = Type()
    ty.calib()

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
    wall_m, wp = M.principled("wall", "#1b1d20", 0.0, 1.0, Specular_IOR_Level=0.03)
    # soft radial falloff of the wall colour: lighter behind the amp top, darker at corners
    nt = wall_m.node_tree
    tc = nt.nodes.new("ShaderNodeTexCoord")
    mp = nt.nodes.new("ShaderNodeMapping")
    mp.inputs["Location"].default_value = (-S(660), S(250), 0)
    mp.inputs["Scale"].default_value = (1 / 0.95, 1 / 0.62, 1)
    nt.links.new(tc.outputs["Object"], mp.inputs["Vector"])
    vl = nt.nodes.new("ShaderNodeVectorMath")
    vl.operation = "LENGTH"
    nt.links.new(mp.outputs["Vector"], vl.inputs[0])
    mr = nt.nodes.new("ShaderNodeMapRange")
    mr.inputs["From Min"].default_value = 0.0
    mr.inputs["From Max"].default_value = 1.0
    mr.inputs["To Min"].default_value = WALLK * 1.3
    mr.inputs["To Max"].default_value = WALLK * 0.9
    mr.interpolation_type = "SMOOTHSTEP"
    nt.links.new(vl.outputs["Value"], mr.inputs["Value"])
    sv = nt.nodes.new("ShaderNodeVectorMath")
    sv.operation = "SCALE"
    sv.inputs[0].default_value = hexc("#1b1d20")[:3]
    nt.links.new(mr.outputs["Result"], sv.inputs["Scale"])
    nt.links.new(sv.outputs["Vector"], wp.inputs["Base Color"])
    link_noise_bump(wall_m, wp, 900, 0.1, dist=0.0003)

    # bead-blasted titanium: warm light base, fine noise in roughness only (no bump, no colour mottle)
    ti_m, tp = M.principled("titanium", "#9a9a98", 1.0, TI_ROUGH)
    link_noise_bump(ti_m, tp, 1500, 0.0, detail=8.0, rough_amt=0.06)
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
    head_m, hp = M.principled("head", "#1d1e21", 0.7, 0.42, Coat_Weight=0.35, Coat_Roughness=0.3)
    link_noise_bump(head_m, hp, 1400, 0.12, dist=0.0002, detail=4.0)
    edge_m, _ed = M.principled("edge", EDGE_BASE, 1.0, 0.3)
    head_cham, _hc = M.principled("head_cham", "#0b0c0d", 0.0, 0.6, Specular_IOR_Level=0.15)
    cab_cham, _cc = M.principled("cab_cham", "#08090a", 0.0, 0.65, Specular_IOR_Level=0.08)
    head_wall, _ = M.principled("head_wall", "#2a2b2f", 0.7, 0.38, Coat_Weight=0.25, Coat_Roughness=0.3)
    head_floor, hfp = M.principled("head_floor", "#17181b", 0.6, 0.45, Coat_Weight=0.2, Coat_Roughness=0.35)
    cab_m, cp = M.principled("cab", "#121315", 0.0, 0.62, Specular_IOR_Level=0.3, Coat_Weight=0.1, Coat_Roughness=0.4)
    link_noise_bump(cab_m, cp, 900, 0.45, dist=0.0004, detail=5.0)
    baffle_m, _ = M.principled("baffle", "#040405", 0.0, 0.8, Specular_IOR_Level=0.1)
    cone_m, _ = M.principled("cone", "#0a0a0b", 0.0, 0.6, Specular_IOR_Level=0.2)
    steel_m, stp = M.principled("stainless", "#c4c6c9", 1.0, 0.045)
    nut_m, _ = M.principled("nut", "#b5b7ba", 1.0, 0.2)
    chrome_m, _ = M.principled("chrome", "#d8d9dc", 1.0, 0.08)
    bezel_m, _ = M.principled("bezel", "#c7c8cb", 1.0, 0.1)
    rubber_m, _ = M.principled("rubber", "#0b0b0c", 0.0, 0.8)
    smoked_m, _ = M.principled("smoked", "#2a2420", 0.0, 0.25, Specular_IOR_Level=0.8)
    ink_dark, _ = M.principled("ink_dark", "#141517", 0.0, 0.6, Specular_IOR_Level=0.15)
    ink_name, _ = M.principled("ink_name", "#141517", 0.0, 0.6, Specular_IOR_Level=0.15)
    dark_well, _ = M.principled("dark_well", "#070606", 0.0, 0.7, Specular_IOR_Level=0.1)
    ink_mark, _ = M.principled("ink_mark", "#cfd2d6", 0.0, 0.55)
    ink_mark.node_tree.nodes["Principled BSDF"].inputs["Emission Color"].default_value = hexc("#cfd2d6")
    ink_mark.node_tree.nodes["Principled BSDF"].inputs["Emission Strength"].default_value = 0.45
    ink_lbl, _ = M.principled("ink_lbl", "#9aa0a7", 0.0, 0.55)
    ink_lbl.node_tree.nodes["Principled BSDF"].inputs["Emission Color"].default_value = hexc("#9aa0a7")
    ink_lbl.node_tree.nodes["Principled BSDF"].inputs["Emission Strength"].default_value = 0.5
    em_on = M.emission("light_on", ORANGE, 1.7)
    # the off ring keeps a vanishing emission (invisible) so the light list, and with it the sampling
    # noise of the whole frame, is the same in every state
    smoked_pin = smoked_m.copy()
    _sp = smoked_pin.node_tree.nodes["Principled BSDF"].inputs
    _sp["Emission Color"].default_value = hexc(ORANGE)
    _sp["Emission Strength"].default_value = 1e-4
    od_ring_m = em_on if od else smoked_pin
    cab_ring_m = em_on if cab else smoked_pin
    bar_m = M.emission("bar", "#111316", 1.0)
    barline_m = M.emission("barline", "#262a2f", 1.0)
    outline_m = M.emission("outline", "#4a4f56", 1.0)
    slot_m = M.emission("slot", "#0b0c0e", 1.0)
    t_label = M.emission("t_label", "#8b9097", 1.0)
    t_cap = M.emission("t_cap", "#6b7077", 1.0)
    t_name = M.emission("t_name", "#9aa0a7", 1.0)
    t_sel = M.emission("t_sel", ORANGE, 1.0)

    # ---- backdrop wall and top bar
    wall = bpy.data.objects.new("wall", bpy.data.meshes.new("wall"))
    wall.data.from_pydata([(-S(200), S(-900), 0), (S(1300), S(-900), 0), (S(1300), S(300), 0), (-S(200), S(300), 0)], [], [(0, 1, 2, 3)])
    wall.data.materials.append(wall_m)
    sc.collection.objects.link(wall)
    rect_plane("bar", 0, W, 0, 84, S(0.0) + 0.0008, bar_m)
    rect_plane("barline", 0, W, 83, 84, 1.6, barline_m)
    for nm, x in (("INPUT", 64), ("GATE", 164), ("OUTPUT", 1036)):
        o = annulus("ring_" + nm, x, 36, 16.25, 17.75, 2.4, outline_m)
        reg["knobring_" + nm] = ("circle", [o])
        lb = ty.text(nm, x, 74, t_label, "Medium", px=10, track=0.18, z=2.4)
        reg["label_" + nm] = ("textrect", lb)
    for nm, x0 in (("meterL", 22), ("meterR", 1072)):
        o = rect_plane(nm, x0, x0 + 6, 14, 70, 2.0, slot_m)
        reg[nm] = ("rect", [o])
    ty.text("PRESETS", 550, 26, t_cap, "Medium", px=9, track=0.22, z=2.4)
    for i, (nm, x) in enumerate((("CLEAN", 400), ("CRUNCH", 500), ("LEAD", 600), ("CLASSIC", 700))):
        objs = ty.text(nm, x, 56, t_sel if i == preset else t_name, "Medium", px=14, track=0.14, z=2.4)
        reg["preset_" + nm] = ("textrect", objs)
        if i == preset:
            # 2 px underline 6 px below the baseline, spanning the name's ink width
            ink = [S_inv(ob.matrix_basis @ Vector(c)) for ob in objs for c in ob.bound_box]
            ux0, ux1 = min(p[0] for p in ink), max(p[0] for p in ink)
            rect_plane("preset_ul", ux0, ux1, 62, 64, 2.4, t_sel)

    # ---- pedal
    PZ0, PD, PB = 14.0, 55.0, 5.0
    pedal_front = PZ0 + PD
    rings = [ring_of(rrect(*prect(60, 280, 148, 578), 20), 0.0), ring_of(rrect(*prect(60, 280, 148, 578), 20), PD - PB)]
    for th in [90 * i / 10 for i in range(1, 11)]:
        d = PB * (1 - math.cos(math.radians(th)))
        z = PD - PB + PB * math.sin(math.radians(th))
        rings.append(ring_of(rrect(*prect(60 + d, 280 - d, 148 + d, 578 - d), 20 - d), z))
    pedal = loft("pedal", rings, [ti_m], loc=(0, 0, PZ0), angle=40)
    reg["pedal"] = ("rect", [pedal])
    # jacks: chrome nubs on the top edge, half visible
    for x in (100, 240):
        prof = [(7.5, 0), (7.5, 6.5), (6.8, 7.4), (5.0, 7.8), (0.0001, 7.8)]
        o = lathe("jack", [(r, z) for r, z in prof[:-1]], [chrome_m], loc=(x, -148 + 0.0, PZ0 + PD / 2 + 4), rot=(-90, 0, 0), n=48)
        reg[f"jack_{x}"] = ("circle", [o])
        nut = loft("jacknut", [poly_ring(hexagon(9.5), 0), poly_ring(hexagon(9.5), 3.5), poly_ring(hexagon(8.7), 4.0)],
                   [nut_m], loc=(x, -148 + 0.0, PZ0 + PD / 2 + 4), rot=(-90, 0, 0), angle=30)

    def knob(name, cx, cy, R, hgt, zbase):
        # skirt flares out toward the base (so the knurl shows from above), 1.5 mm 45 deg chamfer, flat top
        t = hgt
        taper = 4.0
        prof = [(R, 0), (R - taper * 0.25, t * 0.25), (R - taper, t - 1.5), (R - taper - 1.5, t)]
        kn = lathe(name, prof, [knob_skirt, knob_top, knob_chamfer], loc=(cx, -cy, zbase), n=144,
                   matfn=lambda c, nrm: 1 if nrm.z > 0.99 and c[2] > 0.5 * t else (2 if c[2] > t - 1.6 else 0), angle=38,
                   knurl={0: 0.6, 1: 0.6})
        reg["knob_" + name] = ("circle", [kn])
        return kn

    for nm, x, y in (("DRIVE", 118, 236), ("LEVEL", 222, 236), ("TONE", 170, 330)):
        knob("P" + nm, x, y, 31, 20, pedal_front)
        lb = ty.text(nm, x, 284 if nm != "TONE" else 386, ink_dark, "SemiBold", px=11, track=0.2, z=pedal_front + 0.35)
        reg["label_" + nm] = ("textrect", lb)
    if NAME["font"]:
        ov = ty.fitted(NAME["text"], NAME["font"], 170, NAME["base"], NAME["width"], ink_name,
                       z=pedal_front + 0.35, track=NAME["track"])
    else:
        ov = ty.text("OVERBITE", 170, 452, ink_name, "Medium", cap=26, track=0.05, z=pedal_front + 0.35)
    reg["name_OVERBITE"] = ("textrect", ov)
    # loop light ring on the pedal
    # crisp ring: emission only on the annulus, dark recessed well inside, thin polished bezel round it
    ring = annulus("pedal_ring", 170, 486, 5.5, 8.0, pedal_front + 0.35, od_ring_m)
    reg["loopring_pedal"] = ("circle", [ring])
    lathe("pedal_well", [(8.8, 0.1), (8.8, 0.2)], [dark_well], loc=(170, -486, pedal_front), n=96)
    rgb = [circle(r, z, 96) for r, z in [(9.9, 0), (9.9, 0.9), (9.4, 1.3), (8.9, 1.3), (8.5, 0.9), (8.2, 0.3), (8.1, 0.15)]]
    loft("bezel", rgb, [bezel_m], loc=(170, -486, pedal_front), cap_start=False, cap_end=False, angle=40)
    if True:  # always present (strength 0 when off) so the sampling noise matches across states
        pl = bpy.data.lights.new("loop_pt", "POINT")
        pl.color = hexc(ORANGE)[:3]
        pl.energy = 0.04 if od else 4e-7
        pl.shadow_soft_size = S(3)
        po = bpy.data.objects.new("loop_pt", pl)
        po.visible_glossy = False  # a diffuse tint only: no specular sparkles on knob skirts and chamfers
        sc.collection.objects.link(po)
        po.location = (S(170), S(-486), S(pedal_front + 10))
    # footswitch
    fx, fy = 170, 534
    nut = loft("fs_nut", [poly_ring(hexagon(28, 30), 0), poly_ring(hexagon(28, 30), 5.0), poly_ring(hexagon(26.3, 30), 6.5)],
               [nut_m], loc=(fx, -fy, pedal_front), angle=30)
    reg["footswitch_nut"] = ("circle", [nut])
    # stepped stainless profile: ring step (r 23.5) on the nut, then the domed cap (r 20)
    prof = [(23.5, 5.0), (23.5, 8.6), (22.8, 9.6), (21.4, 10.0), (20.0, 10.3), (20.0, 14.5), (19.4, 16.6),
            (17.6, 18.6), (14.0, 20.2), (9.0, 21.1), (4.0, 21.5), (0.05, 21.6)]
    fs = lathe("fs", prof, [steel_m], loc=(fx, -fy, pedal_front), n=96, angle=50)
    reg["footswitch"] = ("circle", [fs])

    # ---- amp head
    HZ0, HD = 30.0, 240.0
    head_front = HZ0 + HD
    ch = prect(428, 1032, 196, 306)
    chx0, chx1, chy0, chy1 = ch
    outer = prect(392, 1068, 150, 336)
    rings = chamfer_rings(outer, HD, 14)
    cb = 1.2
    rings.append(ring_of(rrect(chx0 - cb, chx1 + cb, chy0 - cb, chy1 + cb, 16 + cb), HD))
    rings.append(ring_of(rrect(*ch, 16), HD - cb))
    rings.append(ring_of(rrect(*ch, 16), HD - 8))

    def head_mat(c, n):
        inside = chx0 - 3 <= c[0] <= chx1 + 3 and chy0 - 3 <= c[1] <= chy1 + 3
        if inside and c[2] > HD - 8.3 and abs(n.z) < 0.95:
            return 1
        if inside and abs(c[2] - (HD - 8)) < 0.2 and n.z > 0.9:
            return 2
        if not inside and HD - 9.0 < c[2] < HD - 1.5:
            return 3
        if not inside and ((c[2] >= HD - 1.5 and n.z < 0.9995) or (HD - 12 < c[2] <= HD - 9.0 and n.z > 0.02)):
            return 4
        return 0
    head = loft("head", rings, [head_m, head_wall, head_floor, head_cham, edge_m], loc=(0, 0, HZ0), matfn=head_mat, angle=38)
    reg["head"] = ("rect", [head])
    floor_z = head_front - 8
    for nm, x in (("GAIN", 640), ("BASS", 740), ("MID", 840), ("TREBLE", 940)):
        knob("A" + nm, x, 238, 27, 18.5, floor_z)
        o = ty.text(nm, x, 290, ink_lbl, "Medium", px=11, track=0.2, z=floor_z + 0.35)
        reg["label_" + nm] = ("textrect", o)
    ty.word("BleepLoop", 452, 259, ink_mark, "Medium", px=22, z=floor_z + 0.35)
    ty.text("CAB", 1000, 290, ink_lbl, "Medium", px=11, track=0.2, z=floor_z + 0.35)
    cring = annulus("cab_ring", 1000, 238, 12, 15, floor_z + 0.35, cab_ring_m)
    reg["loopring_cab"] = ("circle", [cring])
    lathe("cab_well", [(16.0, 0.1), (16.0, 0.2)], [dark_well], loc=(1000, -238, floor_z), n=96)
    rgb = [circle(r, z, 96) for r, z in [(18.0, 0), (18.0, 0.9), (17.5, 1.3), (17.0, 1.3), (16.6, 0.9), (16.2, 0.3), (16.1, 0.15)]]
    loft("cab_bezel", rgb, [bezel_m], loc=(1000, -238, floor_z), cap_start=False, cap_end=False, angle=40)
    if True:
        pl = bpy.data.lights.new("cab_pt", "POINT")
        pl.color = hexc(ORANGE)[:3]
        pl.energy = 0.03 if cab else 3e-7
        pl.shadow_soft_size = S(3)
        po = bpy.data.objects.new("cab_pt", pl)
        po.visible_glossy = False
        sc.collection.objects.link(po)
        po.location = (S(1000), S(-238), S(floor_z + 10))
    # toggle: nut + bushing + bat
    tnut = loft("t_nut", [poly_ring(hexagon(9.5, 30), 0), poly_ring(hexagon(9.5, 30), 3.0), poly_ring(hexagon(8.6, 30), 3.6)],
                [nut_m], loc=(1000, -238, floor_z), angle=30)
    bush = lathe("t_bush", [(5.0, 3.0), (5.0, 7.0), (4.2, 7.6), (3.4, 7.8)], [chrome_m], loc=(1000, -238, floor_z), n=48)
    reg["toggle"] = ("circle", [tnut])
    tilt = -58 if cab else 58
    # bat lever: 16 mm from the nut, ~4.6 mm thick at the base tapering to a rounded tip
    lever = lathe("t_lever", [(2.8, 0), (2.7, 1.5), (2.4, 6), (2.0, 11), (1.7, 14), (1.35, 15.3), (0.7, 15.9), (0.05, 16.1)],
                  [chrome_m], loc=(1000, -238, floor_z + 7.4), rot=(tilt, 0, 0), n=40, angle=60)
    reg["toggle_lever"] = ("circle", [lever])
    # feet
    for x in (430, 1030):
        for zf in (HZ0 + 215, HZ0 + 28):
            lathe("foot", [(9.5, 0), (9.5, 9.0), (8.2, 10.0), (0.05, 10.0)], [rubber_m], loc=(x, -336, zf), rot=(90, 0, 0), n=40)

    # ---- cabinet
    CZ0, CD = 10.0, 300.0
    cab_o = prect(380, 1080, 350, 720)
    op = prect(404, 1056, 374, 696)
    rings = chamfer_rings(cab_o, CD, 14) + [
             ring_of(rrect(*op, 6), CD), ring_of(rrect(*op, 6), CD - 14.5), ring_of(rrect(*op, 6), CD - 90)]
    def cab_mat(c, n):
        inside = op[0] - 2 <= c[0] <= op[1] + 2 and op[2] - 2 <= c[1] <= op[3] + 2
        if inside and c[2] < CD - 14.4:
            return 1
        if not inside and CD - 9.0 < c[2] < CD - 1.5:
            return 2
        if not inside and ((c[2] >= CD - 1.5 and n.z < 0.9995) or (CD - 12 < c[2] <= CD - 9.0 and n.z > 0.02)):
            return 3
        return 0
    cab = loft("cab", rings, [cab_m, baffle_m, cab_cham, edge_m], loc=(0, 0, CZ0), matfn=cab_mat, angle=38)
    reg["cab"] = ("rect", [cab])
    # speaker cone on the baffle
    cx_, cy_ = (op[0] + op[1]) / 2, (op[2] + op[3]) / 2
    cone_prof = [(152, 0), (150, 2.0), (140, 4.0), (70, 24), (62, 27), (60, 31), (30, 33), (0.05, 38)]
    lathe("cone", cone_prof, [cone_m], loc=(cx_, cy_, CZ0 + CD - 90 + 1), n=96, angle=50)
    # perforated grille: hex mask image as alpha
    maskpath = os.path.join(OUT, "grille-mask.png")
    if not os.path.exists(maskpath):
        make_mask(maskpath, op[1] - op[0], op[3] - op[2])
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
    gmr.inputs["From Min"].default_value = -0.70
    gmr.inputs["From Max"].default_value = -0.38
    nt.links.new(gsp.outputs["Y"], gmr.inputs["Value"])
    gcr = nt.nodes.new("ShaderNodeValToRGB")
    gcr.color_ramp.elements[0].color = hexc("#232427")
    gcr.color_ramp.elements[1].color = hexc("#6a6c72")
    nt.links.new(gmr.outputs["Result"], gcr.inputs["Fac"])
    nt.links.new(gcr.outputs["Color"], pb.inputs["Base Color"])
    _unused = hexc("#34363a")
    pb.inputs["Metallic"].default_value = 0.95
    pb.inputs["Roughness"].default_value = 0.26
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
    gz = CZ0 + CD - 14
    g = flat_mesh("grille", [(op[0], op[2], gz), (op[1], op[2], gz), (op[1], op[3], gz), (op[0], op[3], gz)],
                  [(0, 1, 2, 3)], grille_m, [(0, 0), (1, 0), (1, 1), (0, 1)])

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
    # key: large soft box above-front, slightly left
    area("key", 1600, KEYW, (250, 560, 1300), (600, -330, 0), sy=1000)
    area("pedalkey", 460, PKEYW, (20, 300, 380), (170, -480, 40), sy=380)
    area("fill", 2600, FILLW, (550, -340, 1800), (550, -340, 0), sy=1700)
    area("rim", 1400, RIMW, (700, 230, 330), (700, -250, 150), sy=160)
    area("sideL", 900, RIMW * 0.5, (-250, -340, 260), (300, -340, 150), sy=160)
    area("sideR", 900, RIMW * 0.3, (1350, -340, 260), (800, -340, 150), sy=160)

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
    # large soft cards above / upper left, tilted toward the pedal (for the dome and the nuts)
    card("card_top", (250, 720, 330), 1000, 420, (-68, 0, 0))
    card("card_left", (-520, -250, 300), 420, 900, (0, -68, 0))
    card("card_diag", (-300, 420, 380), 500, 500, (-55, -30, 0))
    # edge strips at knob / chamfer height, facing the wall's inside: what 45 deg edges reflect
    # (a normal tilted 45 deg up reflects the camera ray straight up, parallel to the wall)
    card("strip_top", (550, 420, 190), 1500, 300, (90, 0, 0))
    card("strip_left", (-380, -340, 190), 300, 1200, (0, 90, 0))

    # ---- render
    sc.cycles.seed = 0
    sc.render.filepath = path
    sc.render.image_settings.file_format = "PNG"
    sc.render.image_settings.color_mode = "RGB"
    sc.render.image_settings.color_depth = "8"
    t0 = time.time()
    bpy.ops.render.render(write_still=True)
    dt = time.time() - t0
    print(f"RENDER {dt:.1f}s -> {path}")
    return sc, cam, reg, dt


KEYW, FILLW, RIMW, WORLDS, WALLK = 3.0, 3.0, 4.0, 0.03, 0.34
TI_ROUGH = 0.38
PKEYW = 4.0
CARDW = 7.0
EDGE_BASE = "#6c6e74"
KNOBTOP_HI = "#4a4c52"  # reflection-card emission strength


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


def obj_screen_bbox(sc, cam, objs):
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
    return min(xs), max(xs), min(ys), max(ys)


def layout(sc, cam, reg):
    out = {"frame": [W, H], "px_note": "all numbers in output px, y down"}
    for name, (kind, objs) in reg.items():
        x0, x1, y0, y1 = obj_screen_bbox(sc, cam, objs)
        e = {"cx": round((x0 + x1) / 2, 2), "cy": round((y0 + y1) / 2, 2)}
        if kind == "circle":
            e["r"] = round(((x1 - x0) + (y1 - y0)) / 4, 2)
        else:
            e.update({"x0": round(x0, 2), "x1": round(x1, 2), "y0": round(y0, 2), "y1": round(y1, 2)})
        out[name] = e
    return out


NAME = {"font": os.path.join(OUT, "InstrumentSerif-Italic.ttf"), "text": "Overbite", "width": 162.0, "base": 458.0,
        "track": 1.0}


def main():
    argv = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else []
    os.makedirs(OUT, exist_ok=True)
    samples = int(argv[argv.index("--samples") + 1]) if "--samples" in argv else 48
    only = argv[argv.index("--only") + 1] if "--only" in argv else None
    global KEYW, FILLW, RIMW, WORLDS, WALLK, PKEYW
    for nm in ("KEYW", "FILLW", "RIMW", "WORLDS", "WALLK", "PKEYW"):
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
    lay = None
    for on, tag in ((True, "on"), (False, "off")):
        if only and only != tag:
            continue
        sc, cam, reg, dt = build(on, on, 1, samples, os.path.join(OUT, f"draft-{tag}.png"))
        times[tag] = dt
        if on or lay is None:
            lay = layout(sc, cam, reg)
    lay["render_seconds"] = {k: round(v, 1) for k, v in times.items()}
    json.dump(lay, open(os.path.join(OUT, "layout.json"), "w"), indent=1)
    print("DONE")


def bake(samples):
    """Every state the plugin needs, same seed/samples/denoiser; see bake.py for the cut."""
    d = os.path.join(OUT, "bake")
    os.makedirs(d, exist_ok=True)
    states = [("base", True, True, None), ("od-off", False, True, None), ("cab-off", True, False, None)]
    states += [(f"preset-{i}", True, True, i) for i in range(4)]
    states += [("composed-on", True, True, 1), ("composed-off", False, False, None)]
    for tag, od, cab, preset in states:
        sc, cam, reg, dt = build(od, cab, preset, samples, os.path.join(d, tag + ".png"))
        if tag == "base":
            json.dump(layout(sc, cam, reg), open(os.path.join(d, "layout-scene.json"), "w"), indent=1)
    print("DONE")


main()
