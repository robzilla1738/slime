struct _pkg_pn_shade_Look {
    size: vec4<f32>,
    wall: vec4<f32>,
    pour: vec4<f32>,
    paper: vec4<f32>,
    hue: vec4<f32>,
    ink: vec4<f32>,
    say: vec4<f32>,
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
    sa: vec4<f32>,
    sb: vec4<f32>,
    sc: vec4<f32>,
    p: vec4<f32>,
    q: vec4<f32>,
    r: vec4<f32>,
    hand: vec4<f32>,
    said: vec4<f32>,
}

struct _pkg_pn_shade_Flat {
    @builtin(position) clip: vec4<f32>,
    @location(0) p: vec2<f32>,
}

@group(0) @binding(0) 
var<uniform> look_8: _pkg_pn_shade_Look;
@group(1) @binding(0) 
var tex0_: texture_2d<f32>;
@group(2) @binding(0) 
var samp0_: sampler;
@group(1) @binding(1) 
var tex1_: texture_2d<f32>;
@group(1) @binding(2) 
var tex2_: texture_2d<f32>;

fn _pkg_pn_shade_join(a: f32, b: f32, k: f32) -> f32 {
    var h: f32;

    h = (max((k - abs((a - b))), 0f) / k);
    let _e15 = h;
    let _e17 = h;
    let _e20 = h;
    return (min(a, b) - ((((_e15 * _e17) * _e20) * k) / 6f));
}

fn _pkg_pn_shade_blob(p_1: vec2<f32>, d_1: vec4<f32>, s_1: vec4<f32>) -> f32 {
    var q: vec2<f32>;
    var along: f32;
    var k_1: f32;
    var j: f32;
    var x_1: f32;
    var y_1: f32;

    q = (p_1 - d_1.xy);
    let _e6 = q;
    let _e12 = q;
    along = ((_e6.x * s_1.x) + (_e12.y * s_1.y));
    k_1 = (1f / (1f + s_1.z));
    j = (1f + (s_1.z * 0.7f));
    let _e34 = along;
    let _e36 = k_1;
    x_1 = (_e34 * _e36);
    let _e40 = q;
    let _e46 = q;
    let _e53 = j;
    y_1 = (((_e40.y * s_1.x) - (_e46.x * s_1.y)) * _e53);
    let _e57 = x_1;
    let _e59 = y_1;
    let _e66 = k_1;
    return ((length(vec2<f32>(_e57, _e59)) - d_1.z) * min(_e66, 1f));
}

fn _pkg_pn_shade_drops(look: _pkg_pn_shade_Look, p_2: vec2<f32>) -> f32 {
    var k_2: f32;

    k_2 = 46f;
    let _e7 = _pkg_pn_shade_blob(p_2, look.a, look.sa);
    let _e13 = _pkg_pn_shade_blob(p_2, look.b, look.sb);
    let _e15 = k_2;
    let _e16 = _pkg_pn_shade_join(_e7, _e13, _e15);
    let _e22 = _pkg_pn_shade_blob(p_2, look.c, look.sc);
    let _e24 = k_2;
    let _e25 = _pkg_pn_shade_join(_e16, _e22, _e24);
    return _e25;
}

fn _pkg_pn_shade_slab(p_3: vec2<f32>, b_1: vec4<f32>) -> f32 {
    var r: f32;
    var x_2: f32;
    var y_2: f32;

    r = min(b_1.z, b_1.w);
    let _e16 = r;
    x_2 = max(((abs((p_3.x - b_1.x)) - b_1.z) + _e16), 0f);
    let _e31 = r;
    y_2 = max(((abs((p_3.y - b_1.y)) - b_1.w) + _e31), 0f);
    let _e37 = x_2;
    let _e39 = y_2;
    let _e43 = r;
    return (length(vec2<f32>(_e37, _e39)) - _e43);
}

fn _pkg_pn_shade_pills(look_1: _pkg_pn_shade_Look, p_4: vec2<f32>) -> f32 {
    let _e3 = _pkg_pn_shade_slab(p_4, look_1.p);
    let _e7 = _pkg_pn_shade_slab(p_4, look_1.q);
    let _e12 = _pkg_pn_shade_slab(p_4, look_1.r);
    return min(min(_e3, _e7), _e12);
}

fn _pkg_pn_shade_glass(look_2: _pkg_pn_shade_Look, p_5: vec2<f32>) -> f32 {
    let _e2 = _pkg_pn_shade_drops(look_2, p_5);
    let _e5 = _pkg_pn_shade_pills(look_2, p_5);
    let _e7 = _pkg_pn_shade_join(_e2, _e5, 34f);
    return _e7;
}

fn _pkg_pn_shade_s01_(x_3: f32) -> f32 {
    return clamp(x_3, 0f, 1f);
}

fn _pkg_pn_shade_ramp(a_1: f32, b_2: f32, x_4: f32) -> f32 {
    var t_1: f32;

    let _e7 = _pkg_pn_shade_s01_(((x_4 - a_1) / (b_2 - a_1)));
    t_1 = _e7;
    let _e10 = t_1;
    let _e12 = t_1;
    let _e17 = t_1;
    return ((_e10 * _e12) * (3f - (2f * _e17)));
}

fn _pkg_pn_shade_pick(i_1: f32) -> vec4<f32> {
    return vec4<f32>(select(0f, 1f, (i_1 == 0f)), select(0f, 1f, (i_1 == 1f)), select(0f, 1f, (i_1 == 2f)), select(0f, 1f, (i_1 == 3f)));
}

fn _pkg_pn_shade_metal(look_3: _pkg_pn_shade_Look, at: vec2<f32>) -> f32 {
    var cw: f32;
    var ch: f32;
    var x_5: f32;
    var y_3: f32;
    var col: f32;
    var row: f32;
    var uv: vec2<f32>;
    var a_2: vec4<f32>;
    var b_3: vec4<f32>;
    var turn: f32;
    var k_3: f32;
    var now: f32;
    var n0_: f32;
    var n1_: f32;
    var value_1: f32;
    var f0_: f32;
    var value_2: f32;
    var f1_: f32;
    var near: f32;
    var hx: f32;
    var hy: f32;
    var swell: f32;

    cw = look_3.wall.z;
    let _e5 = cw;
    ch = (_e5 * 0.3625f);
    let _e16 = cw;
    x_5 = ((at.x - look_3.wall.x) / _e16);
    let _e26 = ch;
    y_3 = ((at.y - look_3.wall.y) / _e26);
    let _e30 = y_3;
    let _e34 = y_3;
    if ((_e30 < 0f) || (_e34 >= look_3.wall.w)) {
        return -(0.4f);
    }
    let _e43 = x_5;
    col = floor(_e43);
    let _e47 = y_3;
    row = floor(_e47);
    let _e51 = x_5;
    let _e53 = col;
    let _e56 = y_3;
    let _e58 = row;
    uv = vec2<f32>((_e51 - _e53), (_e56 - _e58));
    let _e63 = uv;
    let _e67 = textureSampleLevel(tex0_, samp0_, _e63, 0f);
    a_2 = _e67;
    let _e70 = uv;
    let _e74 = textureSampleLevel(tex1_, samp0_, _e70, 0f);
    b_3 = _e74;
    let _e80 = row;
    let _e85 = col;
    turn = ((look_3.pour.y + (_e80 * 1.27f)) + (_e85 * 2.41f));
    let _e93 = turn;
    let _e95 = turn;
    let _e98 = _pkg_pn_shade_ramp(0.8f, 1f, (_e93 - floor(_e95)));
    k_3 = _e98;
    let _e101 = turn;
    now = floor(_e101);
    let _e105 = now;
    let _e107 = now;
    n0_ = (_e105 - (floor((_e107 / 5f)) * 5f));
    let _e116 = now;
    let _e120 = now;
    n1_ = ((_e116 + 1f) - (floor(((_e120 + 1f) / 5f)) * 5f));
    value_1 = 0f;
    let _e133 = n0_;
    if (_e133 == 4f) {
        let _e138 = b_3;
        value_1 = _e138.w;
    } else {
        let _e142 = a_2;
        let _e144 = n0_;
        let _e145 = _pkg_pn_shade_pick(_e144);
        value_1 = dot(_e142, _e145);
    }
    let _e148 = value_1;
    f0_ = _e148;
    value_2 = 0f;
    let _e153 = n1_;
    if (_e153 == 4f) {
        let _e158 = b_3;
        value_2 = _e158.w;
    } else {
        let _e162 = a_2;
        let _e164 = n1_;
        let _e165 = _pkg_pn_shade_pick(_e164);
        value_2 = dot(_e162, _e165);
    }
    let _e168 = value_2;
    f1_ = _e168;
    let _e171 = f0_;
    let _e173 = f1_;
    let _e175 = f0_;
    let _e178 = k_3;
    let _e183 = k_3;
    let _e187 = k_3;
    let _e191 = f0_;
    let _e193 = f1_;
    near = ((_e171 + ((_e173 - _e175) * _e178)) + (((0.4f * _e183) * (1f - _e187)) * min(_e191, _e193)));
    hx = (at.x - look_3.hand.x);
    hy = (at.y - look_3.hand.y);
    let _e219 = hx;
    let _e221 = hx;
    let _e224 = hy;
    let _e226 = hy;
    let _e230 = cw;
    let _e232 = cw;
    swell = ((look_3.hand.z * 0.34f) * exp((0f - (((_e219 * _e221) + (_e224 * _e226)) / ((_e230 * _e232) * 0.02f)))));
    let _e242 = near;
    let _e244 = swell;
    let _e248 = near;
    let _e249 = _pkg_pn_shade_ramp(0.02f, 0.36f, _e248);
    return ((_e242 + (_e244 * _e249)) - look_3.pour.x);
}

fn _pkg_pn_shade_band(x_6: f32) -> f32 {
    var t_2: f32;
    var v: f32;

    t_2 = (x_6 - floor(x_6));
    let _e10 = t_2;
    let _e11 = _pkg_pn_shade_ramp(0f, 0.05f, _e10);
    v = (0.05f + (0.95f * _e11));
    let _e17 = v;
    let _e22 = t_2;
    let _e23 = _pkg_pn_shade_ramp(0.1f, 0.4f, _e22);
    v = (_e17 - (0.24f * _e23));
    let _e28 = v;
    let _e33 = t_2;
    let _e34 = _pkg_pn_shade_ramp(0.42f, 0.6f, _e33);
    v = (_e28 - (0.68f * _e34));
    let _e39 = v;
    let _e44 = t_2;
    let _e45 = _pkg_pn_shade_ramp(0.66f, 0.8f, _e44);
    v = (_e39 + (0.52f * _e45));
    let _e50 = v;
    let _e55 = t_2;
    let _e56 = _pkg_pn_shade_ramp(0.86f, 0.99f, _e55);
    v = (_e50 - (0.55f * _e56));
    let _e60 = v;
    return _e60;
}

fn _pkg_pn_shade_plain(look_4: _pkg_pn_shade_Look, at_1: vec2<f32>) -> f32 {
    let _e16 = textureSampleLevel(tex2_, samp0_, vec2<f32>((at_1.x / look_4.size.x), (at_1.y / look_4.size.y)), 0f);
    return _e16.x;
}

fn _pkg_pn_shade_scene(look_5: _pkg_pn_shade_Look, at_2: vec2<f32>) -> vec3<f32> {
    var e_1: f32;
    var l_1: f32;
    var r_1: f32;
    var u: f32;
    var d_2: f32;
    var f: f32;
    var gx_1: f32;
    var gy_1: f32;
    var c_1: vec3<f32>;
    var px_1: f32;
    var cover: f32;
    var unit: f32;
    var t_3: f32;
    var edge: f32;
    var sx: f32;
    var sy: f32;
    var drift: f32;
    var lean: f32;
    var phase: f32;
    var split: f32;
    var m: vec3<f32>;
    var steel: vec3<f32>;
    var bright: vec3<f32>;

    e_1 = (look_5.wall.z / 420f);
    let _e10 = e_1;
    let _e15 = _pkg_pn_shade_metal(look_5, vec2<f32>((at_2.x - _e10), at_2.y));
    l_1 = _e15;
    let _e21 = e_1;
    let _e26 = _pkg_pn_shade_metal(look_5, vec2<f32>((at_2.x + _e21), at_2.y));
    r_1 = _e26;
    let _e34 = e_1;
    let _e37 = _pkg_pn_shade_metal(look_5, vec2<f32>(at_2.x, (at_2.y - _e34)));
    u = _e37;
    let _e45 = e_1;
    let _e48 = _pkg_pn_shade_metal(look_5, vec2<f32>(at_2.x, (at_2.y + _e45)));
    d_2 = _e48;
    let _e51 = l_1;
    let _e53 = r_1;
    let _e56 = u;
    let _e59 = d_2;
    f = ((((_e51 + _e53) + _e56) + _e59) * 0.25f);
    let _e65 = r_1;
    let _e67 = l_1;
    let _e71 = e_1;
    gx_1 = ((_e65 - _e67) / (2f * _e71));
    let _e76 = d_2;
    let _e78 = u;
    let _e82 = e_1;
    gy_1 = ((_e76 - _e78) / (2f * _e82));
    c_1 = look_5.paper.xyz;
    px_1 = (1f / look_5.size.z);
    let _e97 = f;
    let _e99 = gx_1;
    let _e101 = gy_1;
    let _e105 = px_1;
    let _e112 = _pkg_pn_shade_s01_(((_e97 / ((length(vec2<f32>(_e99, _e101)) * _e105) + 0.00001f)) + 0.5f));
    cover = _e112;
    let _e115 = cover;
    if (_e115 > 0f) {
        unit = look_5.wall.z;
        t_3 = look_5.size.w;
        let _e129 = f;
        let _e130 = _pkg_pn_shade_ramp(0.34f, 0f, _e129);
        edge = _e130;
        let _e135 = unit;
        sx = (at_2.x / _e135);
        let _e141 = unit;
        sy = (at_2.y / _e141);
        let _e146 = sx;
        let _e150 = t_3;
        let _e158 = sy;
        let _e162 = t_3;
        let _e167 = sx;
        drift = ((0.16f * sin(((_e146 * 5.2f) + (_e150 * 0.34f)))) + (0.12f * sin((((_e158 * 9f) - (_e162 * 0.27f)) + (_e167 * 3f)))));
        let _e176 = gx_1;
        let _e180 = gy_1;
        let _e185 = unit;
        lean = ((((_e176 * 0.55f) + (_e180 * 0.83f)) * _e185) * 0.034f);
        let _e191 = sx;
        let _e195 = sy;
        let _e200 = drift;
        let _e203 = t_3;
        let _e212 = lean;
        let _e216 = edge;
        let _e222 = edge;
        phase = (((((((_e191 * 0.85f) + (_e195 * 2.3f)) + _e200) - (_e203 * 0.055f)) + look_5.pour.w) - (_e212 * (0.35f + (0.65f * _e216)))) - (_e222 * 0.06f));
        let _e233 = edge;
        split = (look_5.pour.z * (0.25f + (1f * _e233)));
        let _e239 = phase;
        let _e241 = split;
        let _e243 = _pkg_pn_shade_band((_e239 + _e241));
        let _e245 = phase;
        let _e246 = _pkg_pn_shade_band(_e245);
        let _e248 = phase;
        let _e250 = split;
        let _e252 = _pkg_pn_shade_band((_e248 - _e250));
        m = vec3<f32>(_e243, _e246, _e252);
        steel = vec3<f32>(0.06f, 0.065f, 0.075f);
        bright = vec3<f32>(0.985f, 0.99f, 1f);
        let _e267 = c_1;
        let _e269 = steel;
        let _e271 = bright;
        let _e273 = steel;
        let _e276 = m;
        let _e284 = f;
        let _e285 = _pkg_pn_shade_ramp(0f, 0.07f, _e284);
        let _e290 = cover;
        c_1 = mix(_e267, ((_e269 + ((_e271 - _e273) * _e276)) * (0.7f + (0.3f * _e285))), _e290);
    }
    let _e293 = c_1;
    let _e299 = _pkg_pn_shade_plain(look_5, at_2);
    return mix(_e293, look_5.ink.xyz, _e299);
}

fn _pkg_pn_shade_hello(look_6: _pkg_pn_shade_Look, at_3: vec2<f32>) -> f32 {
    var cw_1: f32;
    var x_7: f32;
    var y_4: f32;
    var v_1: f32;

    cw_1 = look_6.said.z;
    let _e11 = cw_1;
    x_7 = (((at_3.x - look_6.said.x) / _e11) + 0.4125f);
    let _e23 = cw_1;
    y_4 = ((((at_3.y - look_6.said.y) / (_e23 * 0.66f)) + 0.5f) + look_6.said.w);
    let _e35 = y_4;
    let _e37 = y_4;
    v_1 = ((((_e35 - floor(_e37)) - 0.5f) * 1.82f) + 0.565f);
    let _e48 = x_7;
    let _e52 = x_7;
    let _e57 = v_1;
    let _e62 = v_1;
    if ((((_e48 < 0f) || (_e52 > 1f)) || (_e57 < 0f)) || (_e62 > 1f)) {
        return -(0.4f);
    }
    let _e69 = x_7;
    let _e71 = v_1;
    let _e76 = textureSampleLevel(tex1_, samp0_, vec2<f32>(_e69, _e71), 0f);
    return (_e76.x - 0.4f);
}

fn _pkg_pn_shade_sense(look_7: _pkg_pn_shade_Look, at_4: vec2<f32>) -> vec3<f32> {
    var e_2: f32;
    var f_1: f32;
    var g_1: f32;
    var cover_1: f32;

    e_2 = (look_7.said.z / 500f);
    let _e8 = _pkg_pn_shade_hello(look_7, at_4);
    f_1 = _e8;
    let _e14 = e_2;
    let _e19 = _pkg_pn_shade_hello(look_7, vec2<f32>((at_4.x + _e14), at_4.y));
    let _e21 = f_1;
    let _e29 = e_2;
    let _e32 = _pkg_pn_shade_hello(look_7, vec2<f32>(at_4.x, (at_4.y + _e29)));
    let _e34 = f_1;
    let _e39 = e_2;
    g_1 = (length(vec2<f32>((_e19 - _e21), (_e32 - _e34))) / _e39);
    let _e43 = f_1;
    let _e45 = g_1;
    let _e55 = _pkg_pn_shade_s01_(((_e43 / ((_e45 / look_7.size.z) + 0.00001f)) + 0.5f));
    cover_1 = _e55;
    let _e64 = cover_1;
    let _e71 = _pkg_pn_shade_plain(look_7, at_4);
    return mix(look_7.hue.xyz, look_7.say.xyz, max((_e64 * look_7.say.w), _e71));
}

@vertex 
fn _pkg_pn_shade_v01_pane(@builtin(vertex_index) vi: u32) -> _pkg_pn_shade_Flat {
    var x: f32;
    var y: f32;

    x = select(-(1f), 3f, (vi == 1u));
    y = select(-(1f), 3f, (vi == 2u));
    let _e17 = x;
    let _e19 = y;
    let _e24 = x;
    let _e31 = look_8.size;
    let _e36 = y;
    let _e42 = look_8.size;
    return _pkg_pn_shade_Flat(vec4<f32>(_e17, _e19, 0f, 1f), vec2<f32>((((_e24 + 1f) * 0.5f) * _e31.x), (((1f - _e36) * 0.5f) * _e42.y)));
}

@fragment 
fn _pkg_pn_shade_f01_pane(i: _pkg_pn_shade_Flat) -> @location(0) vec4<f32> {
    var p: vec2<f32>;
    var px: f32;
    var g: f32;
    var e: f32;
    var gx: f32;
    var gy: f32;
    var n: vec2<f32>;
    var d: f32;
    var deep: f32;
    var c: vec3<f32>;
    var s: f32;
    var glow: f32;
    var wide: f32;
    var t: f32;
    var bend: f32;
    var pr: vec2<f32>;
    var pm: vec2<f32>;
    var pb: vec2<f32>;
    var rim: f32;
    var far: vec2<f32>;
    var o: vec3<f32>;
    var value: vec3<f32>;
    var l: f32;
    var in: f32;
    var line: f32;
    var soft: f32;
    var one: f32;
    var two: f32;
    var shine: f32;
    var out: vec3<f32>;

    p = i.p;
    let _e6 = look_8.size;
    px = (1f / _e6.z);
    let _e11 = look_8;
    let _e13 = p;
    let _e14 = _pkg_pn_shade_glass(_e11, _e13);
    g = _e14;
    e = 0.75f;
    let _e19 = look_8;
    let _e21 = p;
    let _e24 = e;
    let _e27 = p;
    let _e30 = _pkg_pn_shade_glass(_e19, vec2<f32>((_e21.x + _e24), _e27.y));
    let _e32 = look_8;
    let _e34 = p;
    let _e37 = e;
    let _e40 = p;
    let _e43 = _pkg_pn_shade_glass(_e32, vec2<f32>((_e34.x - _e37), _e40.y));
    gx = (_e30 - _e43);
    let _e47 = look_8;
    let _e49 = p;
    let _e52 = p;
    let _e55 = e;
    let _e58 = _pkg_pn_shade_glass(_e47, vec2<f32>(_e49.x, (_e52.y + _e55)));
    let _e60 = look_8;
    let _e62 = p;
    let _e65 = p;
    let _e68 = e;
    let _e71 = _pkg_pn_shade_glass(_e60, vec2<f32>(_e62.x, (_e65.y - _e68)));
    gy = (_e58 - _e71);
    let _e75 = gx;
    let _e77 = gy;
    let _e80 = gx;
    let _e82 = gy;
    n = (vec2<f32>(_e75, _e77) / vec2(max(length(vec2<f32>(_e80, _e82)), 0.0001f)));
    let _e91 = look_8;
    let _e93 = p;
    let _e94 = _pkg_pn_shade_drops(_e91, _e93);
    d = _e94;
    let _e99 = d;
    let _e101 = g;
    let _e103 = _pkg_pn_shade_ramp(16f, 1f, (_e99 - _e101));
    deep = _e103;
    c = vec3<f32>(0f, 0f, 0f);
    let _e111 = g;
    if (_e111 > 0.8f) {
        let _e116 = look_8;
        let _e118 = p;
        let _e119 = _pkg_pn_shade_scene(_e116, _e118);
        c = _e119;
        let _e121 = look_8;
        let _e123 = p;
        let _e126 = p;
        let _e131 = _pkg_pn_shade_glass(_e121, vec2<f32>(_e123.x, (_e126.y - 10f)));
        s = (_e131 + 10f);
        let _e137 = c;
        let _e143 = look_8.paper;
        let _e149 = s;
        let _e151 = s;
        c = (_e137 * (1f - ((0.13f + (0.25f * _e143.w)) * exp((0f - ((_e149 * _e151) / 420f))))));
        let _e161 = look_8;
        let _e163 = p;
        let _e166 = p;
        let _e171 = _pkg_pn_shade_drops(_e161, vec2<f32>(_e163.x, (_e166.y - 18f)));
        glow = (_e171 + 18f);
        let _e177 = c;
        let _e180 = look_8.hue;
        let _e185 = glow;
        let _e187 = glow;
        c = mix(_e177, _e180.xyz, (0.42f * exp((0f - ((_e185 * _e187) / 1100f)))));
    } else {
        let _e198 = deep;
        wide = (12f + (32f * _e198));
        let _e204 = g;
        let _e207 = wide;
        let _e209 = _pkg_pn_shade_s01_(((0f - _e204) / _e207));
        t = _e209;
        let _e215 = t;
        let _e219 = t;
        let _e228 = wide;
        bend = (((1f - sqrt(max((1f - ((1f - _e215) * (1f - _e219))), 0f))) * _e228) * 1.55f);
        let _e234 = p;
        let _e236 = n;
        let _e238 = bend;
        pr = (_e234 - (_e236 * (_e238 * 0.91f)));
        let _e245 = p;
        let _e247 = n;
        let _e249 = bend;
        pm = (_e245 - (_e247 * _e249));
        let _e254 = p;
        let _e256 = n;
        let _e258 = bend;
        pb = (_e254 - (_e256 * (_e258 * 1.09f)));
        let _e265 = deep;
        if (_e265 > 0f) {
            let _e270 = look_8;
            let _e272 = pr;
            let _e273 = _pkg_pn_shade_sense(_e270, _e272);
            let _e276 = look_8;
            let _e278 = pm;
            let _e279 = _pkg_pn_shade_sense(_e276, _e278);
            let _e282 = look_8;
            let _e284 = pb;
            let _e285 = _pkg_pn_shade_sense(_e282, _e284);
            c = vec3<f32>(_e273.x, _e279.y, _e285.z);
        }
        let _e291 = t;
        let _e292 = _pkg_pn_shade_ramp(0.62f, 0.1f, _e291);
        rim = (_e292 * 0.8f);
        let _e297 = deep;
        let _e301 = rim;
        if ((_e297 > 0f) && (_e301 > 0f)) {
            let _e306 = n;
            let _e308 = bend;
            far = (_e306 * (_e308 * 1.9f));
            let _e314 = look_8;
            let _e316 = p;
            let _e318 = far;
            let _e322 = _pkg_pn_shade_scene(_e314, (_e316 - (_e318 * 0.95f)));
            let _e325 = look_8;
            let _e327 = p;
            let _e329 = far;
            let _e331 = _pkg_pn_shade_scene(_e325, (_e327 - _e329));
            let _e334 = look_8;
            let _e336 = p;
            let _e338 = far;
            let _e342 = _pkg_pn_shade_scene(_e334, (_e336 - (_e338 * 1.05f)));
            o = vec3<f32>(_e322.x, _e331.y, _e342.z);
            let _e348 = c;
            let _e350 = o;
            let _e353 = look_8.hue;
            let _e364 = look_8.hue;
            let _e370 = rim;
            let _e372 = deep;
            c = mix(_e348, ((_e350 * mix(_e353.xyz, vec3<f32>(1f, 1f, 1f), 0.35f)) + (_e364.xyz * 0.1f)), (_e370 * _e372));
        }
        let _e376 = deep;
        if (_e376 < 1f) {
            let _e381 = look_8;
            let _e383 = pr;
            let _e384 = _pkg_pn_shade_scene(_e381, _e383);
            let _e387 = look_8;
            let _e389 = pm;
            let _e390 = _pkg_pn_shade_scene(_e387, _e389);
            let _e393 = look_8;
            let _e395 = pb;
            let _e396 = _pkg_pn_shade_scene(_e393, _e395);
            let _e400 = c;
            let _e402 = deep;
            c = mix(vec3<f32>(_e384.x, _e390.y, _e396.z), _e400, _e402);
        }
        value = vec3(0f);
        let _e409 = look_8.paper;
        if (_e409.w > 0.5f) {
            value = vec3<f32>(0.2f, 0.2f, 0.22f);
        } else {
            value = vec3<f32>(1f, 1f, 1f);
        }
        let _e425 = c;
        let _e427 = value;
        let _e431 = deep;
        c = mix(_e425, _e427, (0.5f * (1f - _e431)));
        let _e436 = n;
        let _e442 = n;
        l = ((_e436.x * -(0.6f)) + (_e442.y * -(0.8f)));
        let _e451 = g;
        in = (0f - _e451);
        let _e457 = in;
        let _e458 = _pkg_pn_shade_ramp(2.4f, 0.4f, _e457);
        line = _e458;
        let _e462 = in;
        let _e466 = deep;
        let _e475 = t;
        let _e476 = _pkg_pn_shade_ramp(1f, 0.5f, _e475);
        soft = (exp((0f - (_e462 / (3f + (6f * _e466))))) * _e476);
        let _e480 = l;
        one = pow(max(_e480, 0f), 1.6f);
        let _e488 = l;
        two = pow(max((0f - _e488), 0f), 2.2f);
        let _e497 = c;
        let _e503 = line;
        let _e507 = one;
        let _e512 = two;
        let _e517 = soft;
        let _e520 = one;
        let _e524 = two;
        c = (_e497 + (vec3<f32>(1f, 1f, 1f) * ((_e503 * ((0.18f + (0.95f * _e507)) + (0.75f * _e512))) + (_e517 * ((0.22f * _e520) + (0.26f * _e524))))));
        let _e533 = c;
        let _e537 = soft;
        let _e541 = one;
        let _e546 = two;
        c = (_e533 * (1f - (((0.16f * _e537) * (1f - _e541)) * (1f - _e546))));
        let _e554 = t;
        let _e555 = _pkg_pn_shade_ramp(0.1f, 0.34f, _e554);
        let _e559 = t;
        let _e560 = _pkg_pn_shade_ramp(0.62f, 0.4f, _e559);
        let _e563 = l;
        let _e570 = deep;
        shine = (((_e555 * _e560) * pow(max(_e563, 0f), 5f)) * _e570);
        let _e575 = c;
        let _e581 = shine;
        c = (_e575 + (vec3<f32>(1f, 1f, 1f) * (_e581 * 0.34f)));
        let _e587 = g;
        let _e590 = px;
        if (_e587 > (0f - _e590)) {
            let _e594 = look_8;
            let _e596 = p;
            let _e597 = _pkg_pn_shade_scene(_e594, _e596);
            out = _e597;
            let _e601 = c;
            let _e603 = out;
            let _e605 = g;
            let _e608 = px;
            let _e613 = _pkg_pn_shade_s01_(((_e605 / (2f * _e608)) + 0.5f));
            c = mix(_e601, _e603, _e613);
        }
    }
    let _e616 = c;
    let _e619 = c;
    let _e622 = c;
    return vec4<f32>(_e616.x, _e619.y, _e622.z, 1f);
}
