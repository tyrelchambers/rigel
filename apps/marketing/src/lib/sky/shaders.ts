// GLSL for the Rigel sky (see sky.ts). WebGL2 only.

const NOISE = /* glsl */ `
uint pcg(uint v){ uint s = v * 747796405u + 2891336453u; uint w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u; return (w >> 22u) ^ w; }
float hash(ivec3 p){ return float(pcg(uint(p.x) + pcg(uint(p.y) + pcg(uint(p.z)))) >> 8) / 16777215.0; }
float noise(vec3 x){
  vec3 f = floor(x); ivec3 i = ivec3(f); f = x - f;
  vec3 u = f*f*f*(f*(f*6.-15.)+10.);
  return mix(mix(mix(hash(i),               hash(i+ivec3(1,0,0)),u.x), mix(hash(i+ivec3(0,1,0)),hash(i+ivec3(1,1,0)),u.x),u.y),
             mix(mix(hash(i+ivec3(0,0,1)),hash(i+ivec3(1,0,1)),u.x), mix(hash(i+ivec3(0,1,1)),hash(i+ivec3(1,1,1)),u.x),u.y),u.z);
}
const mat3 ROT = mat3(.00,.80,.60,-.80,.36,-.48,-.60,-.48,.64);
float fbm(vec3 p, int oct){ float a=.5, s=0., n=0.; for(int i=0;i<oct;i++){ s+=a*noise(p); n+=a; p=ROT*p*2.03; a*=.5; } return s/n; }
`;

export const QUAD_VS = /* glsl */ `#version 300 es
uniform vec4 uRect; // clip-space centre + half size
void main(){
  vec2 c = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 2. - 1.;
  gl_Position = vec4(uRect.xy + c * uRect.zw, 0., 1.);
}`;

/** The star itself: surface, limb, prominences, corona; a point of light when far. */
export const STAR_FS = /* glsl */ `#version 300 es
precision highp float; precision highp int;
uniform vec2 uC; uniform float uR, uT, uGain, uPoint, uPx;
out vec4 o;
${NOISE}
vec3 ramp(float h){
  vec3 c = mix(vec3(.10,.125,.33), vec3(.255,.315,.70), smoothstep(.0,.30,h));
  c = mix(c, vec3(.47,.56,.95), smoothstep(.22,.52,h));
  c = mix(c, vec3(.79,.85,1.0), smoothstep(.46,.80,h));
  return mix(c, vec3(1.04,1.05,1.08), smoothstep(.80,1.08,h));
}
void main(){
  vec2 d = gl_FragCoord.xy - uC;
  vec2 p = d / uR; float r = length(p);
  vec3 col = vec3(0.); float alpha = 0.;
  float aa = 1.2 / uR;

  if (uR > 3.) {
    vec2 dir = p / max(r, 1e-4);
    // Outside the limb: streamers, prominences and a broad halo.
    if (r > 1. - aa) {
      float h = r - 1.;
      float s = fbm(vec3(dir * 2.6, uT * .035 + h * .35), 4);
      float fine = fbm(vec3(dir * 11., h * 1.6 - uT * .05), 3);
      float stream = pow(s, 2.2) * 2.4 * mix(.55, 1.45, fine);
      float corona = stream * exp(-h * 3.1) + .30 * exp(-h * 7.5) + .055 * exp(-h * 1.15);
      float reach = .05 + .17 * pow(noise(vec3(dir * 3.2, uT * .03 + 7.)), 3.);
      vec3 pq = vec3(dir * 8., h * 13. - uT * .16);
      float arc = 1. - abs(2. * fbm(pq + 1.3 * fbm(pq * .6, 2), 3) - 1.);
      float prom = pow(arc, 7.) * exp(-h / reach) * 1.25;
      float rim = exp(-h * 30.) * .95;
      col = vec3(.42,.52,1.) * corona + vec3(.62,.72,1.) * prom + vec3(.80,.87,1.) * rim;
      col *= smoothstep(3.3, 1.6, r);
    }
    if (r < 1.) {
      float z = sqrt(max(0., 1. - r * r));
      vec3 n = vec3(p, z);
      float a = uT * .018 + .6, ca = cos(a), sa = sin(a);
      n.xy = mat2(.94,.342,-.342,.94) * n.xy;
      n = vec3(ca * n.x + sa * n.z, n.y, ca * n.z - sa * n.x);
      float tt = uT * .022;
      vec3 w = vec3(fbm(n * 2.1 + tt, 3), fbm(n * 2.1 + vec3(5.2,1.3,-tt), 3), fbm(n * 2.1 + vec3(-tt,9.1,3.7), 3)) - .5;
      vec3 q = n * 5.2 + w * 4.4;
      float big = fbm(q, 5);
      float fil = 1. - abs(2. * fbm(n * 15. + w * 10. + tt * 2., 4) - 1.);
      float gran = noise(n * 64. + w * 14.) * .5 + noise(n * 130. - w * 10.) * .5;
      float act = smoothstep(.30, .74, big);
      float spot = smoothstep(.60, .74, fbm(n * 2.3 + w * 1.6 + 31., 4));
      float h = .17 + act * .46 + pow(fil, 5.) * (.16 + .34 * act) + (gran - .5) * .30 - spot * .22;
      float limb = pow(1. - z, 2.4);
      vec3 s = ramp(clamp(h + limb * .30, 0., 1.));
      s = mix(s, vec3(.90,.94,1.06), pow(1. - z, 3.2) * .85);
      float cover = 1. - smoothstep(1. - aa, 1., r);
      col = mix(col, s, cover); alpha = cover;
    }
    col *= smoothstep(3., 14., uR);
    alpha *= smoothstep(3., 14., uR);
  }

  // From far away: a point, a soft halo, and a telescope's cross.
  float x = length(d) / uPx;
  float pt = exp(-x * x / 5.) * 1.7 + 1.1 / (1. + x * x * .16) * smoothstep(120., 10., x) + .10 * exp(-x / 34.);
  vec2 ad = abs(d) / uPx;
  float cross = (exp(-ad.y * 1.5) * exp(-ad.x / 24.) + exp(-ad.x * 1.5) * exp(-ad.y / 24.)) * .55;
  col += (pt * vec3(.79,.85,1.) + cross * vec3(.6,.71,1.)) * uPoint;

  col *= uGain;
  col += (hash(ivec3(gl_FragCoord.xy, 3)) - .5) / 255.;
  o = vec4(max(col, 0.), alpha * uGain);
}`;

export const FIELD_VS = /* glsl */ `#version 300 es
layout(location=0) in vec3 aPos; // parsecs, +z towards Rigel
layout(location=1) in vec2 aMag; // absolute magnitude, colour index (bytes)
uniform vec2 uC, uRes; uniform float uZ, uF, uPx, uT, uDim;
out vec4 vCol; out float vSize;
void main(){
  vec3 rel = aPos - vec3(0., 0., uZ);
  float dist = length(rel);
  float mag = aMag.x / 8. - 12. + 5. * (log(dist) / 2.302585 - 1.);
  float ci = aMag.y / 85. - .5;
  float flux = pow(10., -.4 * (mag - 2.));
  vec2 s = uC + rel.xy / max(rel.z, .01) * uF;
  gl_Position = rel.z < .4 ? vec4(2., 2., 2., 1.) : vec4(s / uRes * 2. - 1., 0., 1.);
  vSize = clamp(2.4 + 9.5 * pow(flux, .40), 2.4, 38.) * uPx;
  gl_PointSize = vSize;
  float tw = 1. + .16 * sin(uT * (1.1 + fract(float(gl_VertexID) * .618) * 2.) + float(gl_VertexID));
  vec3 c = mix(vec3(.62,.72,1.), vec3(.95,.96,1.), smoothstep(-.2,.45,ci));
  c = mix(c, vec3(1.,.70,.46), smoothstep(.6,1.7,ci));
  vCol = vec4(c, clamp(.13 + .95 * pow(flux, .34), .0, 1.15) * tw * uDim);
}`;

export const FIELD_FS = /* glsl */ `#version 300 es
precision highp float;
in vec4 vCol; in float vSize; out vec4 o;
void main(){
  float r = length(gl_PointCoord - .5) * 2.;
  float k = clamp(3.4 / vSize, .16, 1.); float core = smoothstep(k, k * .25, r), halo = pow(max(0., 1. - r), 2.4) * .8;
  o = vec4((mix(vCol.rgb, vec3(1.), core * .5) * core + vCol.rgb * halo) * vCol.a, 0.);
}`;

/** Baked once: the blue dust Rigel lights up (after the Witch Head Nebula) and faint background stars. */
export const NEBULA_FS = /* glsl */ `#version 300 es
precision highp float; precision highp int;
uniform vec2 uRes; out vec4 o;
${NOISE}
void main(){
  vec2 p = gl_FragCoord.xy / uRes.y; vec3 q = vec3(p * 1.7, 4.2);
  vec3 w = vec3(fbm(q, 5), fbm(q + 7.3, 5), 0.) - .5;
  float d = fbm(q * 1.25 + w * 2.6, 7);
  float band = exp(-pow((p.y - .5 - (p.x - .9) * .42 + w.x * .9) * 1.7, 2.));
  float dust = smoothstep(.36, .70, d) * band;
  float lane = smoothstep(.42, .66, fbm(q * 2.6 + w * 3.4 + 20., 6));
  dust *= 1. - .78 * lane;
  float wisp = pow(1. - abs(2. * fbm(q * 2.2 + w * 4., 6) - 1.), 5.) * band;
  vec3 c = vec3(.011,.013,.026) + vec3(.060,.076,.165) * dust * 1.7 + vec3(.40,.47,.80) * pow(dust, 2.4) + vec3(.10,.125,.25) * wisp * (.25 + dust);
  c += vec3(.10,.055,.085) * smoothstep(.52, .8, fbm(q * 1.1 + w * 1.5 + 40., 5)) * band * .5;
  // Unresolved background stars, one per few cells.
  for (int k = 0; k < 2; k++) {
    float cs = k == 0 ? 7. : 15.;
    vec2 g = gl_FragCoord.xy / cs; ivec2 id = ivec2(floor(g));
    float h = hash(ivec3(id, 40 + k));
    float on = step(k == 0 ? .955 : .965, h + .03 * d);
    vec2 at = vec2(hash(ivec3(id, 50 + k)), hash(ivec3(id, 60 + k))) * .6 + .2;
    float r = length((g - floor(g) - at) * cs);
    c += on * exp(-r * r * 1.6) * mix(.10, .42, hash(ivec3(id, 70 + k))) * vec3(.75,.82,1.);
  }
  o = vec4(sqrt(max(c, 0.)), 1.);
}`;

export const BACK_FS = /* glsl */ `#version 300 es
precision highp float; precision highp int;
uniform sampler2D uTex; uniform vec2 uRes, uShift; uniform float uZoom, uDim; out vec4 o;
${NOISE}
void main(){
  vec2 v = (gl_FragCoord.xy - .5 * uRes) / max(uRes.x * .5625, uRes.y);
  vec3 c = texture(uTex, .5 + v * vec2(.5625, 1.) * uZoom + uShift).rgb;
  c = c * c * uDim + (hash(ivec3(gl_FragCoord.xy, 9)) - .5) / 255.;
  o = vec4(c, 1.);
}`;

export const LINE_VS = /* glsl */ `#version 300 es
layout(location=0) in vec3 aPos; layout(location=1) in vec3 aFrom; layout(location=2) in float aOrder;
uniform vec2 uC, uRes; uniform float uZ, uF, uDraw;
void main(){
  float k = smoothstep(aOrder, aOrder + .35, uDraw);
  vec3 a = aFrom - vec3(0., 0., uZ), b = aPos - vec3(0., 0., uZ);
  vec2 s = uC + mix(a.xy / a.z, b.xy / b.z, k) * uF;
  gl_Position = vec4(s / uRes * 2. - 1., 0., 1.);
}`;
export const LINE_FS = /* glsl */ `#version 300 es
precision mediump float; uniform float uA; out vec4 o;
void main(){ o = vec4(vec3(.62,.72,1.) * uA, 0.); }`;

/** The flare that leaves Rigel: a hard point, a telescope's cross, wisps, and a tail. */
export const FLARE_FS = /* glsl */ `#version 300 es
precision highp float; precision highp int;
uniform vec2 uTail[12]; uniform float uT, uPx, uPower; out vec4 o;
${NOISE}
void main(){
  vec2 d = (gl_FragCoord.xy - uTail[0]) / uPx; vec2 ad = abs(d);
  float x = length(d);
  vec2 dir = d / max(x, 1e-3);
  float pt = exp(-x * x / 9.) * 2.2 + 1.5 / (1. + x * x * .07) * smoothstep(110., 8., x);
  float halo = .20 * exp(-x / 38.);
  float breathe = .9 + .1 * sin(uT * 2.3);
  float cross = exp(-ad.y * 1.1) * exp(-ad.x / 74.) + exp(-ad.x * 1.1) * exp(-ad.y / 50.);
  vec2 g = abs(vec2(d.x + d.y, d.x - d.y)) * .7071;
  cross += .5 * (exp(-g.y * 1.5) * exp(-g.x / 18.) + exp(-g.x * 1.5) * exp(-g.y / 18.));
  float wisp = pow(fbm(vec3(dir * 3.4, uT * .22 - x * .012), 4), 2.6) * 3.2 * exp(-x / 26.);
  float ring = exp(-pow((x - 62.) / 5., 2.)) * .045;
  vec3 c = vec3(.86,.91,1.) * pt + vec3(.55,.66,1.) * (halo + wisp) + vec3(.70,.79,1.) * cross * breathe + vec3(.5,.55,1.) * ring;

  // The tail, torn up by the same noise as the star's surface.
  float tail = 0.;
  for (int i = 0; i < 11; i++) {
    vec2 a = uTail[i], b = uTail[i + 1], ab = b - a, ap = gl_FragCoord.xy - a;
    float h = clamp(dot(ap, ab) / max(dot(ab, ab), 1e-3), 0., 1.);
    float k = 1. - (float(i) + h) / 11.;
    float w = (1.5 + 9. * k * (1. - k)) * uPx;
    tail = max(tail, exp(-length(ap - ab * h) / w) * k * k * step(1., dot(ab, ab)));
  }
  if (tail > .004) {
    // Stretched along the tail, so it tears into strands and never into beads.
    vec2 run = uTail[0] - uTail[11]; run /= max(length(run), 1e-3);
    vec2 q = gl_FragCoord.xy / uPx;
    float n = fbm(vec3(dot(q, vec2(-run.y, run.x)) / 9., dot(q, run) / 110., uT * .5), 4);
    c += vec3(.50,.62,1.) * tail * (.55 + 1.6 * smoothstep(.3, .75, n));
  }
  o = vec4(c * uPower, 0.);
}`;

/** A screenshot's border catching fire: the star's limb, wrapped around a rounded box. */
export const RIM_FS = /* glsl */ `#version 300 es
precision highp float; precision highp int;
uniform vec2 uHalf, uMid; // the frame, in device pixels
uniform float uPx, uT, uIn, uOut, uSpread, uKeep, uGain; out vec4 o;
${NOISE}
float around(vec2 q, vec2 b){ // distance along the border, clockwise from top left, 0 to 1
  vec2 e = b - abs(q); float s;
  if (e.y < e.x) s = q.y > 0. ? q.x + b.x : 2. * b.x + 2. * b.y + (b.x - q.x);
  else s = q.x > 0. ? 2. * b.x + (b.y - q.y) : 4. * b.x + 2. * b.y + (q.y + b.y);
  return s / (4. * (b.x + b.y));
}
float apart(float a, float b){ float d = abs(a - b); return 2. * min(d, 1. - d); }
void main(){
  o = vec4(0.);
  vec2 p = (gl_FragCoord.xy - uMid) / uPx, b = uHalf / uPx;
  float rad = 13.;
  vec2 k = abs(p) - (b - rad);
  float sd = length(max(k, 0.)) + min(max(k.x, k.y), 0.) - rad;
  if (sd < -26. || sd > 92.) return;

  vec2 n = max(k, 0.) + 1e-4; n = (max(k.x, k.y) > 0. ? normalize(n) : (k.x > k.y ? vec2(1., 0.) : vec2(0., 1.))) * sign(p);
  vec2 q = clamp(p, -b, b);
  float s = around(q, b), dIn = apart(s, uIn), dOut = apart(s, uOut);
  float lit = smoothstep(uSpread, uSpread - .10, dIn) * smoothstep(uKeep, uKeep - .16, dOut);
  float front = exp(-pow((dIn - uSpread + .03) / .028, 2.)) * step(uSpread, 1.05) * smoothstep(0., .05, uSpread);
  float draw_ = exp(-pow((dOut - uKeep + .05) / .04, 2.)) * step(uKeep, 1.05);
  float heat = max(lit, max(front, draw_ * .7) * 1.1);
  if (heat < .003) return;

  // Noise is read from the nearest point on the border, so flames stand up from it.
  vec2 at = (p - n * sd + n * 26.) / 34.;
  float h = max(sd, 0.);
  vec3 c;
  float reach = 7. + 40. * pow(noise(vec3(at * .55, uT * .12 + 7.)), 2.5) * (1. + front);
  vec3 pq = vec3(at * 1.15, h / 20. - uT * .55);
  float arc = 1. - abs(2. * fbm(pq + 1.3 * fbm(pq * .6, 2), 4) - 1.);
  float prom = pow(arc, 6.) * exp(-h / reach) * 1.5;
  float st = fbm(vec3(at * .8, uT * .14 + h * .012), 3);
  float corona = pow(st, 2.) * 1.5 * exp(-h / 21.) + .16 * exp(-h / 9.);
  float gran = .55 + .9 * fbm(vec3(at * 3.2, uT * .4), 3);
  float rim = exp(-abs(sd) * .75) * 1.35 * gran + exp(-h / 3.) * .35 * step(0., sd);
  c = vec3(.42,.52,1.) * corona + vec3(.62,.72,1.) * prom + vec3(.86,.91,1.) * rim;
  if (sd < 0.) c = vec3(.80,.87,1.) * rim + vec3(.42,.52,1.) * (.10 + .30 * st * st) * exp(sd / 8.);
  c += vec3(.86,.92,1.) * (front + draw_ * .5) * exp(-abs(sd) / 5.) * 1.2;
  c *= heat * uGain * smoothstep(92., 55., sd) * smoothstep(-26., -14., sd);
  float a = clamp(max(c.r, max(c.g, c.b)), 0., 1.);
  o = vec4(min(c, vec3(1.)), a);
}`;
