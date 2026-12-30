/**
 * The Tequila wordmark as solid chrome, drawn with plain WebGL2.
 *
 * The seven outlines at the end of this file follow `tequila-logo.png` to a
 * tenth of a pixel. They are swept along a bevel profile (lip, chamfer, fillet,
 * wall) into a real solid, set in a dark studio with a soft light of dusk behind
 * it, and orbited by a camera whose last position is the one the picture was drawn
 * from. The film can therefore end exactly on top of the flat logo of the page,
 * without a visible cut.
 *
 * Nothing is downloaded and nothing stays behind: `destroy()` stops the loop,
 * gives every buffer, texture and program back and drops the context.
 */

export interface LogoFilmHooks {
  /** Box of the flat logo the solid one has to land on, in viewport pixels. */
  landing(): DOMRect | null
  /** The first picture is on screen. */
  onStart(): void
  /** The solid logo leaves the middle, the page starts to show through. */
  onLanding(): void
  /** The solid logo covers the flat one. */
  onEnd(): void
  /** Shaders refused, context lost, or a machine that cannot keep up. */
  onFail(): void
}

export interface LogoFilm {
  /** Stops on the current picture. */
  freeze(): void
  /** Stops and gives everything back to the graphics card. */
  destroy(): void
}

/** Size of the flat logo. World units are its pixels, centred, y up. */
const LOGO_W = 560
const LOGO_H = 276
/** Width of the bevel around the letters. */
const TRIM = 3.25
/** Thickness of the letters in the flat logo. */
const DEPTH = 24
/** Where the flat logo was drawn from. */
const REST_YAW = 0.0405
const REST_PITCH = -0.2182
const REST_DIST = 1154
/** Seconds: the camera settles, the logo leaves the middle, it has landed. */
const SETTLED = 2
const LEAVE = 2.3
const LANDED = 2.9

/* ------------------------------------------------------------------ solid */

/**
 * Cross section of the letters, from the face outwards: distance to the outline,
 * height, tilt of the surface in degrees (0 faces the viewer, 90 faces out) and
 * band (0 lip, 1 chamfer, 2 fillet, 3 to 4 wall).
 */
const PROFILE: readonly (readonly [number, number, number, number])[] = [
  [-TRIM, 0, -48, 0],
  [-2.95, 0.34, -14, 0],
  [-2.62, 0.34, 20, 0],
  [-2.3, 0.1, 36, 1],
  [-0.8, -1.3, 50, 1],
  [-0.45, -1.62, 44, 2],
  [-0.12, -2, 66, 2],
  [0, -2.3, 90, 3],
  [0, 1 - DEPTH, 90, 4],
  [-1, -DEPTH, 140, 4],
]
const STRIDE = 20

interface Solid {
  /** Position (3 floats), then normal and band (4 signed shorts). */
  vertices: ArrayBuffer
  indices: Uint16Array
  /** First ring and number of rings of each outline. */
  loops: [number, number][]
  /** Slopes of the pillow shape of the faces, one pair per point of the sheet. */
  slopes: Float32Array
}

function readOutlines(): Float32Array[] {
  const digits = '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz-_'
  return OUTLINES.split('.').map(code => {
    const at = (i: number): number => digits.indexOf(code[i])
    const points = new Float32Array((code.length - 2) / 2)
    let x = at(0) * 4096 + at(1) * 64 + at(2)
    let y = at(3) * 4096 + at(4) * 64 + at(5)
    let n = 0
    points[n++] = x / 64
    points[n++] = y / 64
    for (let i = 6; i < code.length; i += 4) {
      x += at(i) * 64 + at(i + 1) - 2048
      y += at(i + 2) * 64 + at(i + 3) - 2048
      points[n++] = x / 64
      points[n++] = y / 64
    }
    return points
  })
}

function buildSolid(): Solid {
  const outlines = readOutlines()
  // Two rings per control point, and two numbers per control point.
  const rings = outlines.reduce((sum, points) => sum + points.length, 0)
  const px = new Float32Array(rings)
  const py = new Float32Array(rings)
  const nx = new Float32Array(rings)
  const ny = new Float32Array(rings)
  const loops: [number, number][] = []

  // Points of the closed cubic B-splines, and their outward normals.
  let ring = 0
  for (const points of outlines) {
    const count = points.length
    loops.push([ring, count])
    for (let i = 0; i < count; i += 2) {
      const a = (i + count - 2) % count
      const c = (i + 2) % count
      const d = (i + 4) % count
      const sum = (axis: number, wa: number, wb: number, wc: number, wd: number): number =>
        points[a + axis] * wa + points[i + axis] * wb + points[c + axis] * wc + points[d + axis] * wd
      for (let half = 0; half < 2; half++, ring++) {
        const at: [number, number, number, number] = half ? [1 / 48, 23 / 48, 23 / 48, 1 / 48] : [1 / 6, 4 / 6, 1 / 6, 0]
        const along: [number, number, number, number] = half ? [-0.125, -0.625, 0.625, 0.125] : [-0.5, 0, 0.5, 0]
        px[ring] = sum(0, ...at) - LOGO_W / 2
        py[ring] = LOGO_H / 2 - sum(1, ...at)
        const tx = sum(0, ...along)
        const ty = sum(1, ...along)
        const length = Math.hypot(tx, ty) || 1
        nx[ring] = -ty / length
        ny[ring] = -tx / length
      }
    }
  }

  // The bevel gets thinner where a letter is too narrow for it: the radius of
  // the largest disc that touches the outline there and stays inside the letter.
  const cell = (v: number): number => (v + 512) >> 3
  const grid = new Map<number, number[]>()
  for (let i = 0; i < rings; i++) {
    const key = cell(px[i]) * 256 + cell(py[i])
    const list = grid.get(key)
    if (list) list.push(i)
    else grid.set(key, [i])
  }
  const room = new Float32Array(rings).fill(1)
  for (let i = 0; i < rings; i++) {
    let radius = 99
    for (let gx = -1; gx < 2; gx++) {
      for (let gy = -1; gy < 2; gy++) {
        for (const j of grid.get((cell(px[i]) + gx) * 256 + cell(py[i]) + gy) ?? []) {
          const dx = px[j] - px[i]
          const dy = py[j] - py[i]
          const inwards = -(dx * nx[i] + dy * ny[i])
          if (inwards > 0.001) radius = Math.min(radius, (dx * dx + dy * dy) / (2 * inwards))
        }
      }
    }
    room[i] = Math.min(1, (radius * 0.86) / TRIM)
  }

  const steps = PROFILE.length
  const vertices = new ArrayBuffer(rings * steps * STRIDE)
  const floats = new Float32Array(vertices)
  const shorts = new Int16Array(vertices)
  const indices = new Uint16Array(rings * (steps - 1) * 6)
  let quad = 0
  for (const [first, count] of loops) {
    for (let i = 0; i < count; i++) {
      const r = first + i
      const before = first + ((i + count - 1) % count)
      const after = first + ((i + 1) % count)
      const width = (Math.min(room[r], room[before], room[after]) + room[before] + room[r] + room[after]) / 4
      const narrow = Math.min(width, room[r])
      for (let s = 0; s < steps; s++) {
        const [offset, height, tilt, band] = PROFILE[s]
        const front = band < 4
        const out = front ? offset * narrow : offset
        const at = (r * steps + s) * STRIDE
        floats[at / 4] = px[r] + nx[r] * out
        floats[at / 4 + 1] = py[r] + ny[r] * out
        floats[at / 4 + 2] = front && band < 3 ? height * narrow : height
        const angle = (tilt * Math.PI) / 180
        shorts[at / 2 + 6] = nx[r] * Math.sin(angle) * 32767
        shorts[at / 2 + 7] = ny[r] * Math.sin(angle) * 32767
        shorts[at / 2 + 8] = Math.cos(angle) * 32767
        shorts[at / 2 + 9] = (band / 4) * 32767
        if (s === steps - 1) continue
        const v = r * steps + s
        const w = after * steps + s
        indices.set([v, w, v + 1, v + 1, w, w + 1], quad)
        quad += 6
      }
    }
  }
  return { vertices, indices, loops, slopes: pillow(floats, loops) }
}

/** Logo pixels per point of the sheet below, and its size. */
const MESH = 2
const SHEET_W = LOGO_W / MESH
const SHEET_H = LOGO_H / MESH

/** The faces swell a little: slopes of a soap film stretched over the letters. */
function pillow(vertices: Float32Array, loops: [number, number][]): Float32Array {
  const slopes = new Float32Array(SHEET_W * SHEET_H * 2)
  const sheet = document.createElement('canvas')
  sheet.width = SHEET_W
  sheet.height = SHEET_H
  const ink = sheet.getContext('2d', { willReadFrequently: true })
  if (!ink) return slopes
  const stride = (PROFILE.length * STRIDE) / 4
  ink.beginPath()
  for (const [first, count] of loops) {
    for (let i = 0; i < count; i++) {
      const at = (first + i) * stride
      const x = (vertices[at] + LOGO_W / 2) / MESH
      const y = (LOGO_H / 2 - vertices[at + 1]) / MESH
      if (i === 0) ink.moveTo(x, y)
      else ink.lineTo(x, y)
    }
    ink.closePath()
  }
  ink.fill('evenodd')
  const pixels = ink.getImageData(0, 0, SHEET_W, SHEET_H).data
  const last = SHEET_W * (SHEET_H - 1)
  const inside: number[] = []
  for (let i = SHEET_W; i < last; i++) if (pixels[i * 4 + 3] > 127) inside.push(i)

  const film = new Float32Array(SHEET_W * SHEET_H)
  for (let pass = 0; pass < 18; pass++) {
    for (const i of inside) {
      const level = (film[i - 1] + film[i + 1] + film[i - SHEET_W] + film[i + SHEET_W] + MESH * MESH) / 4
      film[i] += 1.55 * (level - film[i])
    }
    inside.reverse()
  }
  const known = new Uint8Array(SHEET_W * SHEET_H)
  for (const i of inside) {
    known[i] = 1
    slopes[i * 2] = (film[i + 1] - film[i - 1]) / (18 * MESH)
    slopes[i * 2 + 1] = (film[i - SHEET_W] - film[i + SHEET_W]) / (18 * MESH)
  }

  // Carry the slopes a little over the edge, where the texture is still read...
  const around = [-1, 1, -SHEET_W, SHEET_W, -SHEET_W - 1, -SHEET_W + 1, SHEET_W - 1, SHEET_W + 1]
  const wide = inside.slice()
  let edge = inside
  for (let pass = 0; pass < 3; pass++) {
    const next: number[] = []
    for (const i of edge) {
      for (let side = 0; side < 4; side++) {
        const j = i + around[side]
        if (known[j] || j < SHEET_W || j >= last) continue
        known[j] = 2
        next.push(j)
      }
    }
    for (const j of next) {
      let sx = 0
      let sy = 0
      let n = 0
      for (const side of around) {
        const k = j + side
        if (known[k] !== 1) continue
        sx += slopes[k * 2]
        sy += slopes[k * 2 + 1]
        n++
      }
      slopes[j * 2] = sx / n
      slopes[j * 2 + 1] = sy / n
    }
    for (const j of next) {
      known[j] = 1
      wide.push(j)
    }
    edge = next
  }
  // ...and blur them: the sheet is made of squares, the chrome is not.
  for (let pass = 0; pass < 4; pass++) {
    const step = pass % 2 ? SHEET_W : 1
    const rough = slopes.slice()
    for (const i of wide) {
      if (!known[i - step] || !known[i + step]) continue
      for (let axis = 0; axis < 2; axis++) {
        slopes[i * 2 + axis] = (rough[(i - step) * 2 + axis] + 2 * rough[i * 2 + axis] + rough[(i + step) * 2 + axis]) / 4
      }
    }
  }
  return slopes
}

/** How far from the skyline the reflections go; the picture shows the first 96. */
const RAMP = 240

/** Reflection seen in the faces: colours by distance to the skyline. */
function skyRamp(): Uint8Array {
  const above: [number, number][] = [
    [0, 0xf1ecef], [4, 0xf1ecef], [12, 0xf3dce5], [20, 0xf2c7d6], [24, 0xf0bbcf], [28, 0xebafc7], [40, 0xeca7c1],
    [48, 0xe39cbc], [56, 0xd18fb7], [68, 0xd28db4], [76, 0xc089b4], [84, 0xae88b5], [96, 0xa387b9], [118, 0x7560a6], [146, 0x40408c], [186, 0x1c2660], [RAMP, 0x0d1333],
  ]
  const below: [number, number][] = [
    [0, 0x283763], [4, 0x283763], [8, 0x273f73], [12, 0x2c5596], [16, 0x3269af], [20, 0x417dbd], [24, 0x6495c7],
    [32, 0x79a3cf], [44, 0x90b1d5], [56, 0xb5c6dc], [68, 0xc7d4e3], [76, 0xd7dfea], [96, 0xececf0], [112, 0xbccfe8], [138, 0x6a94cf], [168, 0x274f92], [200, 0x14244f], [RAMP, 0x0f1737],
  ]
  const data = new Uint8Array(256 * 2 * 4)
  ;[above, below].forEach((stops, row) => {
    for (let i = 0; i < 256; i++) {
      const d = (i / 255) * RAMP
      let s = 0
      while (s < stops.length - 2 && stops[s + 1][0] < d) s++
      const [from, a] = stops[s]
      const [to, b] = stops[s + 1]
      const f = clamp((d - from) / (to - from))
      for (let c = 0; c < 3; c++) {
        const shift = 16 - c * 8
        data[(row * 256 + i) * 4 + c] = Math.round(mix((a >> shift) & 255, (b >> shift) & 255, f))
      }
      data[(row * 256 + i) * 4 + 3] = 255
    }
  })
  return data
}

/* ---------------------------------------------------------------- shaders */

// Pictures between two passes hold square roots, halved: 8 bits are then enough
// for the darks, and highlights may be twice as bright as white.
const COMMON = `#version 300 es
precision highp float;
vec3 pack(vec3 c) { return sqrt(clamp(c, 0., 2.) * .5); }
vec3 unpack(vec3 c) { return c * c * 2.; }
float hash(vec2 p) {
  vec3 q = fract(p.xyx * .1031);
  q += dot(q, q.yzx + 33.33);
  return fract((q.x + q.y) * q.z);
}
float noise(vec2 p) {
  vec2 i = floor(p), f = fract(p);
  f = f * f * (3. - 2. * f);
  return mix(mix(hash(i), hash(i + vec2(1, 0)), f.x), mix(hash(i + vec2(0, 1)), hash(i + vec2(1, 1)), f.x), f.y);
}
`

const SOLID_VS = `#version 300 es
layout(location = 0) in vec3 aPlace;
layout(location = 1) in vec4 aNormal;
uniform mat4 uCamera;
uniform float uDeep, uFace;
out vec3 vPlace;
centroid out vec4 vNormal;
void main() {
  vec3 p = aPlace;
  if (uFace > .5) p = vec3(vec2(gl_VertexID & 1, gl_VertexID >> 1) * vec2(576, 292) - vec2(288, 146), 0);
  else if (p.z < -2.4) p.z = (p.z + 2.3) * uDeep - 2.3;
  vPlace = p;
  vNormal = aNormal;
  gl_Position = uCamera * vec4(p, 1);
}`

const MASK_FS = `#version 300 es
precision mediump float;
out vec4 oColor;
void main() { oColor = vec4(0); }`

const CHROME_FS = `${COMMON}
in vec3 vPlace;
centroid in vec4 vNormal;
uniform vec3 uEye;
uniform float uFace, uDeep, uFront, uSweep, uDusk;
uniform vec2 uPillow;
uniform sampler2D uRamp, uSlopes;
out vec4 oColor;
const vec3 REST = vec3(45.7, -249.9, 1126.);
const vec3 KEY = vec3(-.6275, .7735, -.09);

vec3 sky(float w) {
  float soft = max(fwidth(w), .35) * .8;
  float x = clamp(abs(w) / 240., .002, .998);
  return mix(texture(uRamp, vec2(x, .75)).rgb, texture(uRamp, vec2(x, .25)).rgb, smoothstep(-soft, soft, w));
}

// What the bevel and the walls see: a large soft light on the upper left, night
// below, a rose light on the right and a blue one on the left.
vec3 studio(vec3 r) {
  vec3 c = mix(vec3(.010, .015, .042), vec3(.045, .075, .17), smoothstep(-.35, -1., r.y));
  c = mix(c, vec3(.3, .19, .35), smoothstep(.12, .75, r.y));
  c = mix(c, vec3(1.1, 1.07, 1.12), smoothstep(.12, .5, dot(r, KEY)));
  c += uDusk * vec3(1.35, .28, .5) * pow(max(dot(r, vec3(.94, -.1, .32)), 0.), 4.);
  c += uDusk * vec3(.08, .7, 1.15) * pow(max(dot(r, vec3(-.83, -.45, .33)), 0.), 4.);
  return c;
}

void main() {
  vec3 view = normalize(vPlace - uEye);
  float across = vPlace.x - .35 * vPlace.y;
  float band = vNormal.w * 4.;
  float shine;
  vec3 c;
  if (uFace > .5) {
    vec2 slope = texture(uSlopes, vec2(.5 + vPlace.x / 560., .5 - vPlace.y / 276.)).xy;
    slope *= uPillow.x + uPillow.y * min(dot(slope, slope), 1.6);
    vec3 r = reflect(view, normalize(vec3(-slope, 1)));
    // Seen from the resting place, a flat face shows the picture itself.
    vec2 turn = r.xy - normalize(vPlace - REST).xy;
    c = sky(vPlace.y - .2 * vPlace.x - 3.5 + 260. * (turn.y - .2 * turn.x));
    shine = .7;
  } else {
    vec3 n = normalize(vNormal.xyz);
    vec3 r = reflect(view, n);
    vec2 side = normalize(vNormal.xy + 1e-4);
    float upper = dot(side, vec2(-.62, .785));
    if (band < 2.6) {
      c = studio(r);
      c = mix(c, vec3(1., .95, 1.), smoothstep(.7, .15, band) * .82);
      vec3 rim = mix(vec3(.62, .64, .76), vec3(.13, .18, .3), smoothstep(-.1, .6, upper));
      c = mix(c, rim, smoothstep(1.25, 1.8, band) * .85);
      shine = 1.;
    } else {
      float depth = clamp((-2.3 - vPlace.z) / (21.7 * uDeep), 0., 1.);
      // Bent walls show the light as upright bars, straight ones a single tone.
      float turn = atan(side.y, side.x);
      float bars = .5 + .28 * sin(turn * 9. + 1.2) + .22 * sin(turn * 17. + depth * 1.5);
      c = mix(vec3(.007, .011, .031), vec3(.11, .16, .285), smoothstep(.04, .95, depth) * (.45 + .75 * bars));
      c += vec3(.3, .34, .44) * bars * bars * bars * bars * smoothstep(.1, .8, depth) * .55;
      c += studio(r) * uDusk * .3 * (.3 + .7 * depth);
      float graze = pow(1. - abs(dot(view, n)), 2.5);
      c += uDusk * graze * mix(vec3(.04, .5, .9), vec3(1., .2, .45), smoothstep(-.5, .5, n.x)) * .55;
      shine = .5;
    }
  }
  // The light runs over the letters from left to right: night before, lit behind.
  float ahead = uFront - across;
  float lit = smoothstep(0., 120., ahead);
  float crest = exp(-ahead * ahead / 900.);
  vec3 night = c * vec3(.016, .02, .045) + (1. - uFace) * uDusk * vec3(.02, .055, .11) * smoothstep(2.4, .3, band);
  c = mix(night, c, lit) + crest * shine * (c * vec3(1.25, .85, .9) + vec3(.2, .08, .1));
  // Then a narrow glint follows.
  float glint = (uSweep - across) / 15.;
  float second = (uSweep - 40. - across) / 5.;
  c += (exp(-glint * glint) * vec3(.85, .9, 1.) * .75 + exp(-second * second) * vec3(.2, .26, .35)) * shine;
  oColor = vec4(pack(c) + (hash(gl_FragCoord.xy) - .5) / 255., 1);
}`

const SCREEN_VS = `#version 300 es
out vec2 vAt;
void main() {
  vAt = vec2(gl_VertexID << 1 & 2, gl_VertexID & 2);
  gl_Position = vec4(vAt * 2. - 1., 0, 1);
}`

const SPRITE_VS = `#version 300 es
layout(location = 0) in vec4 aBox;
layout(location = 1) in vec4 aInk;
out vec2 vAt;
flat out vec4 vInk;
void main() {
  vAt = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 2. - 1.;
  vInk = aInk;
  gl_Position = vec4(aBox.xy + vAt * aBox.zw, 0, 1);
}`

const SPRITE_FS = `#version 300 es
precision highp float;
in vec2 vAt;
flat in vec4 vInk;
out vec4 oColor;
void main() {
  float r = length(vAt);
  float light;
  if (vInk.a < 0.) {
    vec2 a = abs(vAt), b = abs(vec2(vAt.x + vAt.y, vAt.x - vAt.y)) * .7071;
    float rays = exp(-a.x * 85.) * exp(-a.y * 3.6) + exp(-a.y * 85.) * exp(-a.x * 4.4)
      + .5 * (exp(-b.x * 110.) * exp(-b.y * 10.) + exp(-b.y * 110.) * exp(-b.x * 10.));
    light = (rays + exp(-r * r * 420.) * 1.6 + exp(-r * 13.) * .3) * pow(max(1. - r, 0.), 1.5);
  } else {
    light = smoothstep(1., 1. - vInk.a, r) * (.62 + .38 * smoothstep(.35, .95, r));
  }
  oColor = vec4(vInk.rgb * light, 0);
}`

const GLOW_FS = `#version 300 es
precision highp float;
in vec2 vAt;
uniform sampler2D uFrom;
uniform vec2 uStep;
uniform float uMode;
out vec4 oColor;
vec4 at(float x, float y) { return texture(uFrom, vAt + uStep * vec2(x, y)); }
void main() {
  if (uMode > 1.5) {
    oColor = (at(-1., 0.) + at(1., 0.) + at(0., -1.) + at(0., 1.) + 2. * (at(-.5, -.5) + at(.5, -.5) + at(-.5, .5) + at(.5, .5))) / 12.;
    return;
  }
  vec4 c = (4. * at(0., 0.) + at(-.5, -.5) + at(.5, -.5) + at(-.5, .5) + at(.5, .5)) / 8.;
  if (uMode < .5) c.rgb = max(c.rgb - .60, 0.) * 1.9;
  oColor = c;
}`

const FINAL_FS = `${COMMON}
in vec2 vAt;
uniform sampler2D uLogo, uLights, uGlow;
uniform vec2 uHeart;
uniform float uAspect, uTime, uDawn, uOpen, uShine;
out vec4 oColor;

vec3 srgb(vec3 c) { return mix(c * 12.92, 1.055 * pow(max(c, 1e-5), vec3(1. / 2.4)) - .055, step(.0031308, c)); }

// The studio: night blue that darkens towards the edges, and the last light of
// dusk as a haze behind the logo, rose at its heart and violet around it.
vec3 studio(vec2 at) {
  vec2 p = (at - uHeart) * vec2(uAspect, 1);
  vec3 c = mix(vec3(.0060, .0044, .0176), vec3(.0021, .0024, .0040), smoothstep(0., 1., length(p * vec2(.66, 1.))));
  float haze = noise(p * 1.7 + vec2(uTime * .09, 4.)) * .65 + noise(p * 3.6 - vec2(uTime * .07, 0)) * .35;
  vec2 violet = (p + vec2(.14, -.02)) * vec2(.62, 1.05);
  vec2 rose = (p - vec2(.13, .01)) * vec2(.70, 1.35);
  c += vec3(.013, .0045, .036) * exp(-dot(violet, violet) * 6.5) * uDawn;
  c += vec3(.088, .009, .040) * exp(-dot(rose, rose) * 10.) * (.70 + .60 * haze) * uDawn;
  return c;
}

void main() {
  vec4 e = texture(uLogo, vAt);
  vec3 c = e.a > .003 ? unpack(e.rgb / e.a) * e.a : vec3(0);
  float open = (1. - e.a) * uOpen;
  if (open > .002) c += (studio(vAt) + unpack(texture(uLights, vAt).rgb)) * open;
  float a = e.a + open;
  vec3 glow = unpack(texture(uGlow, vAt).rgb) * uShine;
  c = (a > .002 ? c / a : vec3(0)) + glow;
  c = mix(c, .9 + .1 * (1. - exp(-(c - .9) / .1)), step(.9, c));
  c = srgb(c) * a + srgb(min(glow, 1.)) * (1. - a);
  c += (hash(gl_FragCoord.xy + fract(uTime) * 61.) + hash(gl_FragCoord.yx + 17.) - 1.) * (1.6 / 255.) * uOpen;
  oColor = vec4(max(c, 0.), a);
}`

/* ------------------------------------------------------------------- film */

const clamp = (v: number, low = 0, high = 1): number => Math.min(high, Math.max(low, v))
const mix = (a: number, b: number, f: number): number => a + (b - a) * f
const ramp = (from: number, to: number, v: number): number => clamp((v - from) / (to - from))
const smooth = (from: number, to: number, v: number): number => {
  const f = ramp(from, to, v)
  return f * f * (3 - 2 * f)
}

/** Where the camera is, and where the middle of the logo lands on the screen. */
interface Pose {
  yaw: number
  pitch: number
  roll: number
  dist: number
  /** 0: the camera looks at the logo; 1: it looks straight ahead, like the picture. */
  shift: number
  /** Middle of the logo in pixels, y up, and pixels per world unit. */
  x: number
  y: number
  scale: number
}

/** Fills the column-major camera matrix and the position of the eye. */
function aim(pose: Pose, width: number, height: number, camera: Float32Array, eye: Float32Array): void {
  eye[0] = pose.dist * Math.sin(pose.yaw) * Math.cos(pose.pitch)
  eye[1] = pose.dist * Math.sin(pose.pitch)
  eye[2] = pose.dist * Math.cos(pose.yaw) * Math.cos(pose.pitch)
  const yaw = pose.yaw * (1 - pose.shift)
  const pitch = pose.pitch * (1 - pose.shift)
  const sy = Math.sin(yaw)
  const cy = Math.cos(yaw)
  const sp = Math.sin(pitch)
  const cp = Math.cos(pitch)
  const sr = Math.sin(pose.roll)
  const cr = Math.cos(pose.roll)
  const right = [cy * cr - sy * sp * sr, cp * sr, -sy * cr - cy * sp * sr]
  const up = [-sy * sp * cr - cy * sr, cp * cr, -cy * sp * cr + sy * sr]
  const back = [sy * cp, sp, cy * cp]
  const dot = (v: number[]): number => v[0] * eye[0] + v[1] * eye[1] + v[2] * eye[2]
  const depth = dot(back)
  const moveX = -dot(right)
  const moveY = -dot(up)
  const zoomX = (2 * pose.scale * depth) / width
  const zoomY = (2 * pose.scale * depth) / height
  const offX = (2 * (pose.x - pose.scale * moveX)) / width - 1
  const offY = (2 * (pose.y - pose.scale * moveY)) / height - 1
  const near = Math.max(20, depth - 700)
  const far = depth + 900
  const za = (far + near) / (far - near)
  const zb = (-2 * far * near) / (far - near)
  for (let i = 0; i < 3; i++) {
    camera[i * 4] = zoomX * right[i] - offX * back[i]
    camera[i * 4 + 1] = zoomY * up[i] - offY * back[i]
    camera[i * 4 + 2] = -za * back[i]
    camera[i * 4 + 3] = -back[i]
  }
  camera[12] = zoomX * moveX + offX * depth
  camera[13] = zoomY * moveY + offY * depth
  camera[14] = za * depth + zb
  camera[15] = depth
}

interface Target {
  frame: WebGLFramebuffer
  texture: WebGLTexture
  width: number
  height: number
}

interface Program {
  use: WebGLProgram
  at(name: string): WebGLUniformLocation | null
}

/**
 * A few lights far out of focus around the logo: place from its middle and radius
 * in heights of the window, how far they slide while the camera comes round
 * (behind the logo with it, close to the lens against it), strength, colour.
 */
const DISCS: readonly (readonly [number, number, number, number, number, number])[] = [
  [-0.74, 0.25, 0.046, 0.34, 0.17, 1], [-0.6, -0.3, 0.026, 0.3, 0.2, 2], [-0.52, 0.36, 0.017, 0.26, 0.2, 0],
  [0.62, 0.3, 0.03, 0.3, 0.2, 0], [0.77, 0.03, 0.042, 0.36, 0.16, 0], [0.57, -0.34, 0.021, 0.26, 0.2, 1],
  [0.18, -0.41, 0.015, 0.22, 0.18, 2],
  [-0.87, -0.12, 0.085, -0.22, 0.08, 2], [0.88, -0.25, 0.1, -0.26, 0.08, 1],
]
const DISC_INKS = [[1, 0.45, 0.72], [0.66, 0.42, 1], [0.4, 0.62, 1]]
/** The stars of the picture: place on the logo, size, turn, when they flash. */
const STARS: readonly (readonly [number, number, number, number])[] = [
  [-79, 86, 1, 1.28],
  [-2, 41, 0.62, 1.46],
  [253, 49, 0.9, 1.72],
]

/** Pixels the film may fill: more would not show, and would cost memory. */
const SCREEN_LIMIT = 2560 * 1440
const LOGO_LIMIT = 2560 * 1440
const GLOW_LEVELS = 4

export function playLogoFilm(canvas: HTMLCanvasElement, hooks: LogoFilmHooks): LogoFilm | null {
  const found = canvas.getContext('webgl2', {
    alpha: true,
    premultipliedAlpha: true,
    antialias: false,
    depth: false,
    stencil: false,
    powerPreference: 'default',
    failIfMajorPerformanceCaveat: true,
  })
  if (!found) return null
  const gl: WebGL2RenderingContext = found

  /* Everything created on the graphics card is written down here, and given back. */
  const bin: (() => void)[] = []
  let screenBin: (() => void)[] = []
  let loop = 0
  let over = false

  const parallel = gl.getExtension('KHR_parallel_shader_compile') as { COMPLETION_STATUS_KHR: number } | null
  const programs: WebGLProgram[] = []

  function program(vertex: string, fragment: string): Program {
    const use = gl.createProgram()
    for (const [kind, source] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]] as const) {
      const shader = gl.createShader(kind)
      if (!shader) continue
      gl.shaderSource(shader, source)
      gl.compileShader(shader)
      gl.attachShader(use, shader)
      bin.push(() => gl.deleteShader(shader))
    }
    gl.linkProgram(use)
    programs.push(use)
    bin.push(() => gl.deleteProgram(use))
    const places = new Map<string, WebGLUniformLocation | null>()
    return {
      use,
      at(name) {
        let place = places.get(name)
        if (place === undefined) {
          place = gl.getUniformLocation(use, name)
          places.set(name, place)
        }
        return place
      },
    }
  }

  const mask = program(SOLID_VS, MASK_FS)
  const chrome = program(SOLID_VS, CHROME_FS)
  const sprite = program(SPRITE_VS, SPRITE_FS)
  const glow = program(SCREEN_VS, GLOW_FS)
  const final = program(SCREEN_VS, FINAL_FS)

  function texture(filter: number, into: (() => void)[]): WebGLTexture {
    const made = gl.createTexture()
    into.push(() => gl.deleteTexture(made))
    gl.bindTexture(gl.TEXTURE_2D, made)
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filter)
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR)
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE)
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE)
    return made
  }

  function target(width: number, height: number, levels = 1): Target {
    const picture = texture(levels > 1 ? gl.LINEAR_MIPMAP_LINEAR : gl.LINEAR, screenBin)
    gl.texStorage2D(gl.TEXTURE_2D, levels, gl.RGBA8, width, height)
    const frame = gl.createFramebuffer()
    screenBin.push(() => gl.deleteFramebuffer(frame))
    gl.bindFramebuffer(gl.FRAMEBUFFER, frame)
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, picture, 0)
    return { frame, texture: picture, width, height }
  }

  /* ---- geometry and fixed pictures */

  let solid: { all: WebGLVertexArrayObject; faces: WebGLVertexArrayObject; none: WebGLVertexArrayObject; sprites: WebGLVertexArrayObject } | null = null
  let spriteStore: WebGLBuffer | null = null
  let loops: [number, number][] = []
  let count = 0
  let slopes: WebGLTexture | null = null
  let reflections: WebGLTexture | null = null
  const sprites = new Float32Array(24 * 8)

  function vertexArray(): WebGLVertexArrayObject {
    const made = gl.createVertexArray()
    bin.push(() => gl.deleteVertexArray(made))
    gl.bindVertexArray(made)
    return made
  }

  function store(kind: number, data: ArrayBufferView | ArrayBuffer | number, usage: number): WebGLBuffer {
    const made = gl.createBuffer()
    bin.push(() => gl.deleteBuffer(made))
    gl.bindBuffer(kind, made)
    if (typeof data === 'number') gl.bufferData(kind, data, usage)
    else gl.bufferData(kind, data as ArrayBuffer, usage)
    return made
  }

  function build(shape: Solid): void {
    loops = shape.loops
    count = shape.indices.length

    const all = vertexArray()
    const vertices = store(gl.ARRAY_BUFFER, shape.vertices, gl.STATIC_DRAW)
    store(gl.ELEMENT_ARRAY_BUFFER, shape.indices, gl.STATIC_DRAW)
    gl.enableVertexAttribArray(0)
    gl.vertexAttribPointer(0, 3, gl.FLOAT, false, STRIDE, 0)
    gl.enableVertexAttribArray(1)
    gl.vertexAttribPointer(1, 4, gl.SHORT, true, STRIDE, 12)

    // The rim of the faces is the first point of every ring.
    const faces = vertexArray()
    gl.bindBuffer(gl.ARRAY_BUFFER, vertices)
    gl.enableVertexAttribArray(0)
    gl.vertexAttribPointer(0, 3, gl.FLOAT, false, STRIDE * PROFILE.length, 0)

    const discs = vertexArray()
    spriteStore = store(gl.ARRAY_BUFFER, sprites.byteLength, gl.DYNAMIC_DRAW)
    for (const place of [0, 1]) {
      gl.enableVertexAttribArray(place)
      gl.vertexAttribPointer(place, 4, gl.FLOAT, false, 32, place * 16)
      gl.vertexAttribDivisor(place, 1)
    }
    solid = { all, faces, none: vertexArray(), sprites: discs }

    slopes = texture(gl.LINEAR, bin)
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RG16F, SHEET_W, SHEET_H, 0, gl.RG, gl.FLOAT, shape.slopes)
    reflections = texture(gl.LINEAR, bin)
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.SRGB8_ALPHA8, 256, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE, skyRamp())
  }

  /* ---- pictures the size of the window */

  let detail = 1
  let width = 0
  let height = 0
  let logo: Target | null = null
  let lights: Target | null = null
  let halo: Target[] = []
  let solidFrame: WebGLFramebuffer | null = null

  function fit(): void {
    const ratio = window.devicePixelRatio || 1
    const fullW = Math.max(16, canvas.clientWidth * ratio)
    const fullH = Math.max(16, canvas.clientHeight * ratio)
    const shrink = Math.min(1, Math.sqrt(SCREEN_LIMIT / (fullW * fullH))) * detail
    const w = Math.round(fullW * shrink)
    const h = Math.round(fullH * shrink)
    if (logo && w === width && h === height) return
    dropScreen()
    width = w
    height = h
    canvas.width = w
    canvas.height = h

    // The logo is drawn larger than the screen when there is room for it.
    const extra = clamp(Math.sqrt((LOGO_LIMIT * detail) / (w * h)), 1, 2)
    const logoW = Math.round(w * extra)
    const logoH = Math.round(h * extra)
    logo = target(logoW, logoH, 1 + Math.floor(Math.log2(Math.max(logoW, logoH))))
    const samples = Math.min(4, gl.getParameter(gl.MAX_SAMPLES) as number)
    solidFrame = gl.createFramebuffer()
    const frame = solidFrame
    screenBin.push(() => gl.deleteFramebuffer(frame))
    gl.bindFramebuffer(gl.FRAMEBUFFER, frame)
    for (const [format, slot] of [[gl.RGBA8, gl.COLOR_ATTACHMENT0], [gl.DEPTH24_STENCIL8, gl.DEPTH_STENCIL_ATTACHMENT]] as const) {
      const layer = gl.createRenderbuffer()
      screenBin.push(() => gl.deleteRenderbuffer(layer))
      gl.bindRenderbuffer(gl.RENDERBUFFER, layer)
      gl.renderbufferStorageMultisample(gl.RENDERBUFFER, samples, format, logoW, logoH)
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, slot, gl.RENDERBUFFER, layer)
    }
    lights = target(Math.ceil(w / 2), Math.ceil(h / 2))
    halo = []
    for (let i = 0; i < GLOW_LEVELS; i++) halo.push(target(Math.max(2, w >> (i + 2)), Math.max(2, h >> (i + 2))))
  }

  function dropScreen(): void {
    for (const drop of screenBin) drop()
    screenBin = []
    logo = null
    lights = null
    halo = []
    solidFrame = null
  }

  /* ---- one picture */

  const camera = new Float32Array(16)
  const eye = new Float32Array(3)
  const pose: Pose = { yaw: 0, pitch: 0, roll: 0, dist: REST_DIST, shift: 1, x: 0, y: 0, scale: 1 }

  /** Clip space position of a point of the logo. */
  function project(x: number, y: number, z: number): [number, number] {
    const w = camera[3] * x + camera[7] * y + camera[11] * z + camera[15]
    return [
      (camera[0] * x + camera[4] * y + camera[8] * z + camera[12]) / w,
      (camera[1] * x + camera[5] * y + camera[9] * z + camera[13]) / w,
    ]
  }

  function bind(unit: number, picture: WebGLTexture | null): void {
    gl.activeTexture(gl.TEXTURE0 + unit)
    gl.bindTexture(gl.TEXTURE_2D, picture)
  }

  function drawSprites(amount: number): void {
    if (!solid || !amount) return
    gl.bindVertexArray(solid.sprites)
    gl.bindBuffer(gl.ARRAY_BUFFER, spriteStore)
    gl.bufferSubData(gl.ARRAY_BUFFER, 0, sprites, 0, amount * 8)
    gl.useProgram(sprite.use)
    gl.enable(gl.BLEND)
    gl.blendFunc(gl.ONE, gl.ONE)
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, amount)
    gl.disable(gl.BLEND)
  }

  function draw(time: number): void {
    fit()
    if (!solid || !logo || !lights) return

    /* The camera comes round from the left while it steps back, then stands still. */
    const x = ramp(0, SETTLED, time)
    const settle = mix(x * x * (3 - 2 * x), 1 - Math.pow(1 - x, 3), 0.3)
    const leave = ramp(LEAVE, LANDED, time)
    const fly = leave * leave * leave * (leave * (leave * 6 - 15) + 10)
    const middle = Math.min((width * 0.52) / LOGO_W, (height * 0.46) / LOGO_H)
    pose.yaw = mix(-0.66, REST_YAW, settle)
    pose.pitch = mix(-0.045, REST_PITCH, smooth(0.1, 1, x))
    pose.roll = mix(-0.075, 0, settle)
    pose.dist = mix(760, REST_DIST, settle)
    pose.shift = smooth(0.35, 1, x)
    pose.scale = middle * mix(1.24, 1, settle)
    pose.x = width * mix(0.535, 0.5, settle)
    pose.y = height * mix(0.53, 0.575, settle)
    const heartX = pose.x / width
    const heartY = pose.y / height

    if (leave > 0) {
      const box = hooks.landing()
      if (box && box.width > 1) {
        const view = canvas.getBoundingClientRect()
        const unit = width / Math.max(1, view.width)
        pose.scale = Math.exp(mix(Math.log(pose.scale), Math.log(Math.min(box.width / LOGO_W, box.height / LOGO_H) * unit), fly))
        pose.x = mix(pose.x, (box.left + box.width / 2 - view.left) * unit, fly)
        pose.y = mix(pose.y, height - (box.top + box.height / 2 - view.top) * unit, fly)
      }
    }
    aim(pose, width, height, camera, eye)

    const dawn = smooth(0, 1.5, time)
    const aspect = width / height
    const open = 1 - smooth(LEAVE + 0.06, LANDED - 0.04, time)
    const rest = smooth(SETTLED - 0.5, SETTLED + 0.1, time)

    /* 1. the solid logo */
    gl.bindFramebuffer(gl.FRAMEBUFFER, solidFrame)
    gl.viewport(0, 0, logo.width, logo.height)
    gl.clearColor(0, 0, 0, 0)
    gl.clearStencil(0)
    gl.clearDepth(1)
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT | gl.STENCIL_BUFFER_BIT)
    const deep = mix(1.7, 1, smooth(0.2, 1, x))
    gl.useProgram(chrome.use)
    bind(0, reflections)
    bind(1, slopes)
    gl.uniform1i(chrome.at('uRamp'), 0)
    gl.uniform1i(chrome.at('uSlopes'), 1)
    gl.uniformMatrix4fv(chrome.at('uCamera'), false, camera)
    gl.uniform3fv(chrome.at('uEye'), eye)
    gl.uniform1f(chrome.at('uDeep'), deep)
    gl.uniform2f(chrome.at('uPillow'), mix(0.07, -0.006, rest), mix(0.08, 0.042, rest))
    gl.uniform1f(chrome.at('uFront'), mix(-430, 560, smooth(0.05, 1.2, time)))
    gl.uniform1f(chrome.at('uSweep'), mix(-420, 460, smooth(1.3, 2.15, time)))
    gl.uniform1f(chrome.at('uDusk'), 1 - rest * 0.85)
    gl.enable(gl.DEPTH_TEST)
    gl.depthFunc(gl.LEQUAL)
    gl.bindVertexArray(solid.all)
    gl.uniform1f(chrome.at('uFace'), 0)
    gl.drawElements(gl.TRIANGLES, count, gl.UNSIGNED_SHORT, 0)

    // Faces: every outline flips the pixels it goes round, what is left odd is ink.
    gl.disable(gl.DEPTH_TEST)
    gl.enable(gl.STENCIL_TEST)
    gl.colorMask(false, false, false, false)
    gl.stencilFunc(gl.ALWAYS, 0, 1)
    gl.stencilOp(gl.INVERT, gl.INVERT, gl.INVERT)
    gl.useProgram(mask.use)
    gl.uniformMatrix4fv(mask.at('uCamera'), false, camera)
    gl.uniform1f(mask.at('uFace'), 0)
    gl.uniform1f(mask.at('uDeep'), 1)
    gl.bindVertexArray(solid.faces)
    for (const [first, points] of loops) gl.drawArrays(gl.TRIANGLE_FAN, first, points)
    gl.colorMask(true, true, true, true)
    gl.stencilFunc(gl.EQUAL, 1, 1)
    gl.stencilOp(gl.KEEP, gl.KEEP, gl.KEEP)
    gl.enable(gl.DEPTH_TEST)
    gl.useProgram(chrome.use)
    gl.uniform1f(chrome.at('uFace'), 1)
    gl.bindVertexArray(solid.none)
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4)
    gl.disable(gl.STENCIL_TEST)
    gl.disable(gl.DEPTH_TEST)

    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, solidFrame)
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, logo.frame)
    gl.blitFramebuffer(0, 0, logo.width, logo.height, 0, 0, logo.width, logo.height, gl.COLOR_BUFFER_BIT, gl.NEAREST)
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, solidFrame)
    gl.invalidateFramebuffer(gl.READ_FRAMEBUFFER, [gl.COLOR_ATTACHMENT0, gl.DEPTH_STENCIL_ATTACHMENT])
    bind(0, logo.texture)
    gl.generateMipmap(gl.TEXTURE_2D)

    /* 2. the lights out of focus */
    if (open > 0) {
      gl.bindFramebuffer(gl.FRAMEBUFFER, lights.frame)
      gl.viewport(0, 0, lights.width, lights.height)
      gl.clear(gl.COLOR_BUFFER_BIT)
      let n = 0
      for (const [px, py, size, slide, strength, ink] of DISCS) {
        const pulse = (0.86 + 0.14 * Math.sin(time * 1.4 + px * 31)) * dawn * strength
        sprites.set([
          (heartX + (px + (pose.yaw - REST_YAW) * slide) / aspect) * 2 - 1,
          (heartY + py + Math.sin(time * 0.6 + px * 9) * 0.006) * 2 - 1,
          (size * 2) / aspect, size * 2,
          DISC_INKS[ink][0] * pulse, DISC_INKS[ink][1] * pulse, DISC_INKS[ink][2] * pulse, 0.9,
        ], n++ * 8)
      }
      drawSprites(n)
    }

    /* 3. the glow of the highlights */
    gl.useProgram(glow.use)
    gl.uniform1i(glow.at('uFrom'), 0)
    gl.bindVertexArray(solid.none)
    for (let i = 0; i < halo.length; i++) {
      const from = i ? halo[i - 1] : logo
      gl.bindFramebuffer(gl.FRAMEBUFFER, halo[i].frame)
      gl.viewport(0, 0, halo[i].width, halo[i].height)
      bind(0, from.texture)
      gl.uniform2f(glow.at('uStep'), (i ? 1 : 2) / halo[i].width, (i ? 1 : 2) / halo[i].height)
      gl.uniform1f(glow.at('uMode'), i ? 1 : 0)
      gl.drawArrays(gl.TRIANGLES, 0, 3)
    }
    gl.enable(gl.BLEND)
    gl.blendFunc(gl.ONE, gl.ONE)
    gl.uniform1f(glow.at('uMode'), 2)
    for (let i = halo.length - 1; i > 0; i--) {
      gl.bindFramebuffer(gl.FRAMEBUFFER, halo[i - 1].frame)
      gl.viewport(0, 0, halo[i - 1].width, halo[i - 1].height)
      bind(0, halo[i].texture)
      gl.uniform2f(glow.at('uStep'), 1 / halo[i].width, 1 / halo[i].height)
      gl.drawArrays(gl.TRIANGLES, 0, 3)
    }
    gl.disable(gl.BLEND)

    /* 4. everything together, on the page */
    gl.bindFramebuffer(gl.FRAMEBUFFER, null)
    gl.viewport(0, 0, width, height)
    gl.useProgram(final.use)
    bind(0, logo.texture)
    bind(1, lights.texture)
    bind(2, halo[0].texture)
    gl.uniform1i(final.at('uLogo'), 0)
    gl.uniform1i(final.at('uLights'), 1)
    gl.uniform1i(final.at('uGlow'), 2)
    gl.uniform2f(final.at('uHeart'), heartX, heartY)
    gl.uniform1f(final.at('uAspect'), aspect)
    gl.uniform1f(final.at('uTime'), time)
    gl.uniform1f(final.at('uDawn'), dawn)
    gl.uniform1f(final.at('uOpen'), open)
    gl.uniform1f(final.at('uShine'), mix(0.75, 0.12, fly))
    gl.bindVertexArray(solid.none)
    gl.drawArrays(gl.TRIANGLES, 0, 3)

    /* 5. three stars on the chrome, where the picture has them */
    let n = 0
    for (const [px, py, size, when] of STARS) {
      const since = time - when
      const flash = smooth(0, 0.1, since) * (0.34 + 0.66 * Math.exp(-Math.max(0, since - 0.1) * 4.2)) * (1 - smooth(0.4, 1, fly))
      if (flash <= 0.01) continue
      const [cx, cy] = project(px, py, 1)
      const reach = pose.scale * 120 * size * (0.7 + 0.5 * flash)
      sprites.set([cx, cy, (reach * 2) / width, (reach * 2) / height, flash, flash * 0.95, flash, -1], n++ * 8)
    }
    drawSprites(n)
  }

  /* ---- the loop */

  let shape: Solid | null = null
  let born = 0
  let last = 0
  let time = 0
  let running = false
  let landing = false
  let slow = 0

  function stop(): void {
    window.cancelAnimationFrame(loop)
    loop = 0
  }

  function give(up: () => void): void {
    stop()
    if (over) return
    over = true
    up()
  }

  function tick(now: number): void {
    loop = window.requestAnimationFrame(tick)
    if (!running) {
      born ||= now
      shape ??= buildSolid()
      // Shaders compile in the background: the page stays free in the meantime.
      if (parallel && !programs.every(p => gl.getProgramParameter(p, parallel.COMPLETION_STATUS_KHR))) {
        if (now - born > 1500) give(hooks.onFail)
        return
      }
      if (gl.isContextLost() || !programs.every(p => gl.getProgramParameter(p, gl.LINK_STATUS))) return give(hooks.onFail)
      build(shape)
      shape = null
      running = true
      last = now
      draw(0)
      hooks.onStart()
      return
    }
    const step = now - last
    last = now
    // A hitch slows the film down instead of cutting a piece out of it.
    time += Math.min(step, 40) / 1000
    slow = step > 24 ? slow + 1 : Math.max(0, slow - 0.5)
    if (slow > 6) {
      slow = 0
      if (detail > 0.5) detail *= 0.72
      else if (step > 90) return give(hooks.onFail)
    }
    if (!landing && time >= LEAVE) {
      landing = true
      hooks.onLanding()
    }
    draw(Math.min(time, LANDED))
    if (time >= LANDED) give(hooks.onEnd)
  }

  const lost = (event: Event): void => {
    event.preventDefault()
    give(hooks.onFail)
  }
  canvas.addEventListener('webglcontextlost', lost)
  loop = window.requestAnimationFrame(tick)

  let destroyed = false
  return {
    freeze() {
      over = true
      stop()
    },
    destroy() {
      if (destroyed) return
      destroyed = true
      over = true
      stop()
      canvas.removeEventListener('webglcontextlost', lost)
      dropScreen()
      for (const drop of bin) drop()
      bin.length = 0
      gl.getExtension('WEBGL_lose_context')?.loseContext()
    },
  }
}

/* --------------------------------------------------------------- outlines */

// "uila", the dot, "T" and its hole, "eq" and its two holes. For each outline a
// first point (3 + 3 digits, base 64), then steps (2 + 2 digits, offset by 2048),
// in 64ths of a logo pixel: control points of a closed cubic B-spline.
const OUTLINES = (
  '6_Z08EThWsT-XLUOXmUeX-UlY3UoY6UpY6UqY5UqY6UrY6UtY6UtY8UuY8UvY8UvY8UwY8UwY9UwY9UwY8UvY8UvY9UvY8UxY9UxY9UxY9UyY9UyYAUxY9UxYAUyY9UyYAUyYAU-YAUzYAU_YBU_YB' +
  'U_YCV0YBV0YCV0YCV2YCV3YDV4YEV6YEV5YEV1YDUyY9UoY3UdXzUWXuUPXpUNXmULXlULXkUKXjUJXiUIXhUHXgUIXgUIXiUIXiUHXiUAXcTnXITNW4VETYWHTRWQTaWTTfWYTiWgTjWpTlWvToW-' +
  'TpX2TrX4TrX4TtX5TtX5TsX5TtX5TuX6TuX8TvXATuXBTuX7ToWiTgVHTgUEUGTuUmToV3ThVNTYVfTYWKULXhUqYAU-YFU_YDUzYAUwY9UvY7UvY8UvY8UvY8UxYAUyYAUxY9UwY9UtY7UoY4UiY0' +
  'UgX_UdXzUdXzUcXyUXXtUQXmUIXfUCXaUAXYUAXYUCXbUFXeUJXhULXlUKXnUDXkTsXMTRVpVXTNW8TSWKTeWYThWjTlWtTmWyToW_TpX2TrX4TsX4TtX6TuX7TtX8TuX8TvXATwXCTwXDTxXCTwX8' +
  'TuW_ToWgTfVqTXUQU5TxUgTnV3TgVQTZVlTbWSUFXeUdY1UlY6UoY6UoY5UnY3UnY4UnY3UlY2UlY2UjY2UjY1UiY1UhY0UgX_UfX-UdXzUbXyUaXxUZXwUYXwUWXuUWXuUVXsUTXsUSXrUQXoUNXn' +
  'UMXkUMXlUMXlUOXnUOXpUJXoTzXXTPWMUlTkWDTRWUTaWbTgWiTkWoTmWvTnWzTpW_TqX2TrX2TrX2TsX3TsX4TsX4TtX6TtX8TuXATwXCTwXBTvX9TuX0TpWjTgV_TXUjTyTxUeU1UdTsUtTZVaTf' +
  'WkUGXgUaX_UjY3UoY5UqY5UtY7UvY8UwY9UxY9UxY9UxYAUyY9UyYAUzYAUzYAU_YBU-YBV0YCV1YCV3YDV6YEV8YGVDYGVJYJVOYKVUYMVcYOVjYPVsYPW0YRWDYQWWYPX1YCXoXkY5XJYIWsYPWQ' +
  'YRW0YPVhYKVMYFV7YBUxY6UpY1UhXxUbXtUUXpURXnUMXlULXhUHXcUDXUU8XKU2XCTzX9TxXETzXQU1XyUCYfVEWOYCVXYcVRYWVVYSVeYPVtYOWXYIXkXlY6XPYBX7YOWRYRVxYPVZYJVHYDV2Y7' +
  'UtY3UkX_UeXxUaXuUWXsUTXpUQXoUOXkULXhUIXaUDXTU7XMU0XKTvXYTwYFUrXvY2W8YcV4YKUoY9VoYHXFYAXYXzXxXWYCX4YMWeYQWDYRVqYOVWYIVEYCV0Y6UqY1UiX-UdXxUaXvUXXuUVXrUR' +
  'XnUPXjUKXcUEXVU9XQU3XQT-XgT_YKUpXZX-WDYcVzYYVzYUW3YSWKYNX5Y1YFX6YTWWYSW5YRVnYNVXYJVHYDV3Y6UrX_UgXxUYXsUTXrURXnUOXjUIXfUFXcUBXbUGXmUTYCUvYcVMXeXyWhYSW1' +
  'YSV_YLWoY0Y9XCYUWgYSWIYRV-YPVjYMVRYGVBYAUyY3UmX_UeXwUYXtUTXqURXnUOXlULXhUKXfUHXZUDXVU5XST-XcU2YLVOXRYOWAYeVWYLUkX_UrXxWQY5XxXhX_XcYEWxYPWOYSW2YQVlYMVU' +
  'YJVGYDV2Y8UuY4UnY0UgXzUdXxUZXuUWXtUUXqUSXqURXoUPXmUOXmUMXkULXhUJXgUHXeUGXeUFXeUFXgUEXhUDXbU5X2TqVLTYT-UOTWVcTbWVTrX6U6XTUGXgUMXmUPXqURXqURXpUOXnUNXmUL' +
  'XkUKXjUIXiUHXgUDXdU5XVTkX9TKV_V5TYWKTVWpTjWwTmWvToWtTmWrTmWqTmWsTnWwToW_TqX5TsX9TrX9TpWrThVWTgU6UOTiUtU4UlUzUAVfThVmTXVMTfUjT-UEUJTzUfTpV1ThVPTdVjTbVw' +
  'TbW5TcWGTeWRTiWeTmWsTrX1TvXBT-XIU0XMU2XQU5XSU8XWUBXaUEXdUIXgUKXkUMXmUPXnURXqUUXsUVXuUYXvUaXxUdXzUeX_UjY0UmY3UqY6UtY7UuY8UsY7UoY3UgX_UYXvURXqUNXmUKXkUK' +
  'XkULXkUOXnURXpURXqUKXkTvXRTLWRUpTmWHTSWaTaWcTfWcThWdTiWgTjWjTkWoTlWsTmWvTnWxToWzTpW_TqW_TqX1TrX2TrX2TrX1TrX2TsX2TrX2TrX3TsX3TsX3TsX4TsX4TtX5TsX6TtX7Tu' +
  'X7TuX7TuX6TuX6TtX6TtX6TuX7TtX7TvX8TuX8TuX8TvX9TuX8TvX9TvX8TvX9TwXBTvXCTwXETuXCTsWpTlVRTdUOU6U0UbTrUzTiVF.64z0ijTbWFTfWbTzXAUHXfUWXtUfX-UoY3UwY7V2YBV8Y' +
  'GVJYLVtYQXHY7Y2XSYKWkYRV-YNVUYFV7Y4UrXvUZXiUKXVU9XJU1XBTxX4TsWxTnWhTgVrTbUTU5TxUkTlVD.38s0olTeWTTgWdThWfThWdThWbThWZTgWXTgWXTfWXTgWYThWYTgWYTgWYThWZTg' +
  'WZThWZTgWZThWaThWbThWcThWdThWdThWdTiWdThWdTiWdThWdTiWdThWdThWcTiWeThWeTiWfThWgThWhTiWgThWgThWhTiWhThWhTiWiTiWhThWjThWiThWjThWjTjWjTlWjTmWjTnWiTmWjTnWk' +
  'TlWkTlWlTlWlTkWlTlWlTlWmTlWmTlWoTlWpTlWpTlWpTlWqTmWpTlWqTmWqTlWrTmWsTmWsTnWtTnWuTnWvToWwToWxTpWzTpWzTpWzTqW-TpW_TqX1TrX4TvXBT_XLUFXeUiY3VIYNVyYVWzYJXr' +
  'XhY9XCYJWkYOWKYQW4YRVvYQVnYOViYOVdYNVZYMVWYMVTYNVPYNVKYKV8Y0UhXEU0WeTeWhTjXNUIY7UyYMVCYNVFYKVEYHVCYGVAYEVAYGV9YFVAYHVBYHVDYHVFYJVGYIVIYJVJYIVJYIVIYHVF' +
  'YIVCYLV8YUVDYXW2WrYYV6YQUcY3UZXyUeXzUkY0UsY5UwY9UzYAU-YBUyYBUyYAUxY9UxYAUxY9UxY9UwY9UwY8UvY9UwY9UwY8UxYAUxY9UyYAUyY9UyYAUyYAUzYAU-YBU-YBU_YAUzYBU-YAUy' +
  'YBUyY9UyYAUyYAUyYAUzYAUzYAU-YBU-YBU-YAU_YBU-YCU_YBU-YAU-YBUzYBU-YAU-YBV0YCU_YBV1YCV0YCV1YCV0YCV0YCV1YCV1YCV2YCV2YCV2YDV2YDV2YDV5YFVAYHVKYJVfYPWFYSWuYL' +
  'XrXgYMWlYNWbYSW9YPVaYCUsXmULXMU0X5TtW-ToWwToWwTnWxToWxToWyToWyTpWyTpWzTpW-TpW_TqW_TqW_TqW-TpW-TqWzTpW-TpX0TqX0TrX0TqX0TqW_TqW_TqX0TqX0TqX1TsX3TrX2TrX0' +
  'TrX0TqW_TqW_TqX1TrX3TsX4TsX4TtX4TsX2TrX1TrX2TrX2TsX4TsX5TsX5TtX4TsX4TsX2TsX3TrX2TsX3TsX3TsX3TrX4TsX3TsX4TsX4TtX5TtX6TtX6TtX5TtX5TsX5TtX4TsX6TtX5TtX6Tu' +
  'X5TtX3TrX1TqW_TnX2TnXCTwXgUNY9V1YMVKYOVQYNVQYLVNYJVLYJVKYJVLYKVLYKVNYKVPYLVPYLVQYKVQYLVQYLVQYLVRYLVQYLVQYLVRYLVQYLVQYLVRYMVTYLVTYMVVYMVVYMVWYNVWYMVYYN' +
  'VXYNVYYMVWYNVTYLVLYGV6X-UbXDTrWUTaVPTdVCTiUSU3TmU-.7hv15eYJWgVCYiVhYTVRYDU6X7TrWvUPXUUxY3V4YHUzYDUoY6UeY0UcXyUiX_UuY5V4YCV7YCUwY3URXhU6XOU1XLU7XSUGXdU' +
  'NXlURXrUOXoUCXcTmX7TKWDUtTlWLTVWeTbWdTfWbThWbTiWdTjWkTkWrTmWyTpX1TrX6TtXATvXFTzXKT_XQU4XVU8XaUCXgUGXlULXqUPXvUVY0UfY7UwYFVKYMVeYQVmYVVl.3oz1eNU5XJUaYC' +
  'UeYFUIXAT_VATzUOTyUUTrUuTjVMTdVmTbW4TdWITeWVTgWdTjWlTkWrTpWyTtX5TzXFU2XOU7XVUAXYUBXaUCXbUEXdUGXfUJXiUMXmUQXpUUXsUWXvUaXxUdXyUfX_UhY0UkY1UmY3UpY5UsY7Ux' +
  'YAUzYBUzYAUvY8UoY3UeXzUWXuUPXpUNXmUKXjUIXiUHXgUFXeUFXdUDXcUCXbUAXZUAXYU7XVU6XTU3XQU1XMT-XJTyXETvX9TsX4ToW-TmWsThWhTbWNTaVhUAUOUFULUHUGVnTVW2TVX9TvY9Uy' +
  'YNVFYLVEYGV8YCV2YAUyY7UtY5UrY5UoY3UmY2UjX_UgXyUcXwUYXsUUXoUQXmUMXkUKXgUGXdUEXYUAXSU5XMU0XFTyXATvX4TrWxTnWnTkWZThWJTdW4TbVnTbVRTfU_TpUXU3U6UVTrUvTiVKTd' +
  'VhTbV_TcWDTdWQTgWbTjWlToWwTrX3TwXBT-XIU1XNU5XSU7XVU9XYUCXbUEXdUIXhUKXjUOXnURXpUUXtUWXuUaXxUcXzUfX-UiY1UmY3UpY5UtY7UvY9UyYAU_YBV3YDV7YEVBYHVHYIVNYKVUYM' +
  'VaYNVgYOVnYPVtYQV_YRW8YPWLYPWcYLWvYHXDY7XYXuXsXaY4XHYEX0YJWnYNWYYPWJYQW2YPVqYPVeYMVTYKVMYIVEYFV8YDV2YBU-Y8UvY6UrY4UnY2UkY0UhX-UeXyUbXvUXXuUWXtUVXsUVXr' +
  'UVXqUSXnULXmUCXnU5XwUUY0WmWhYYWFYeWiYFXcXoY2XTYFWyYOWVYSW9YRVtYOVaYJVIYCV1Y6UrY2UiY0UfX-UdXzUdXxUcXrUXXlUNXdU8XcTzXtUEYMWPWDYwVfYVV6YCUKXaUAXRUWXhUuY2' +
  'V6YEVBYJV9YIV6YGV4YEV4YCV7YEV9YGVBYIVBYKV6YHUoY3UBXSTnWxTgWlThWiThWjTkWkTkWmTlWmTkWmTkWmTkWkTjWkTjWjTjWiTjWhTjWiTjWiTjWiTkWlTkWmTlWpTnWsTnWuTnWxTpWwTn' +
  'WwToWwTnWuTnWuTnWtTnWuTnWtTmWtTnWtTmWrTmWsTmWrTmWrTmWsTnWtTnWvTnWvToWvToWwTnWvToWwToWwToWvTnWwTmWwTnW-TsX8UAXZV7YMVsYZXGYFYXWeYTW1YKVTYGVAYFV4YEV2YDV3' +
  'YEV5YFV7YEV8YFV8YGV9YFV9YGVAYGVBYGVBYGVBYGVBYGVAYGVBYGVCYHVCYHVDYHVEYIVFYHVFYIVGYIVFYHVFYIVFYHVEYHVFYIVFYIVGYIVHYIVHYIVHYJVIYIVHYIVHYJVHYIVHYIVIYIVJYI' +
  'VMYKVOYPVPYbVRYbVxWsYBVEYTUxYKU_YGV8YGVJYIVUYMVhYPVzYQWTYQX6YFY4XOYLWjYRWOYSVeY8UlXdUBX2TrWmTkWdTgWbTgWcThWeTiWiTjWkTkWlTlWmTjWlThWkTfWqThXAT-XyUnYLVI' +
  'YQVQYNVQYLVMYJVJYHVIYIVHYIVHYJVJYJVKYKVMYJVMYKVNYKVOYKVMYKVMYJVKYJVJYJVKYJVKYKVLYJVMYLVOYKVPYLVQYLVQYKVQYLVQYLVPYKVPYKVOYLVOYKVOYKVPYLVQYLVRYLVSYLVSYM' +
  'VSYLVSYMVSYLVSYLVRYLVSYLVSYMVSYLVTYMVUYMVWYNVXYMVWYMVWYMVWYMVWYMVWYNVXYMVYYNVYYMVYYNVYYMVWYMVVYMVVYMVWYNVZYNVcYOVeYOVhYOVgYOVgYOVfYOVfYNVeYOVeYOVfYOVf' +
  'YNVgYOVgYPVhYOVjYOVjYPVkYOVlYPVlYOVmYPVmYPVoYPVoYPVqYPVsYPVtYPVvYQVuYPVvYPVvYQVxYPVyYPW0YQW3YPW6YPW8YQW8YPWAYQWCYOWGYOWLYNWTYLWYYLWfYLWkYHWsYCX0Y2XEXt' +
  'XUXlXhXkXkXlXkXgXkXLXrWbY9WBYNWQYPX9YGXpXkYXVIY8UjY6UmY5UjXeUBWRTcVvTYVfTcVRThVDTlV0TpUqTwUfU1UUU8UKUHUCURU3UcTzUmTtUvTpV1TnV6TlVDTjVJThVOThVTTfVYTfVc' +
  'TeVfTeVhTdVjTeVnTdVqTdVuTcVzTdV_TcW2TcW1TdW0TcV_TcV_TdW1TcW3TdW7TdWATdWDTdWDTdWDTeWDTdWETdWETeWFTdWFTdWHTeWITeWITdWJTeWJTdWJTeWJTeWJTeWKTeWMTeWNTfWOTf' +
  'WPTeWPTfWNTeWLTdWITdWGTdWHTeWKTfWPThWVThWcTjWfTiWhTiWeThWbThWZTgWWTfWXThWWTgWYTgWaThWZThWaTgWaThWZThWZTgWYTgWZThWZThWbThWaThWcThWbThWcThWbThWcTiWbThWc' +
  'ThWbThWcThWcTiWdThWdTiWeTiWeTiWfTiWeTiWeThWeTiWeTiWfTiWfTiWfTiWhTjWgTiWhTjWhTjWhTiWhTjWhTiWgTiWfTjWeTjWfTlWkTkWsTiX2TdXATdWmUgUcWmTaWtTaWjTfWgTjWkTmWq' +
  'TnWvToWzTpWzToWyTpWyToWxTpWxToWyTpWzTpWzTpW-TpW-TqW_TqW_TpW_TqW_TqX0TrX1TrX1TrX2TrX2TsX2TrX3TsX3TrX3TsX3TsX4TtX4TsX4TsX4TtX6TtX8TuXATvXATuX5TtWvToWXTh' +
  'W3TZVYTaUAUJTsUsTcVN.3VT1siYaW6YRWwVmYiVwYVViYLVAYBUqY5UhY3UfY2UgY2UhY1UhY1UfY0UcXzUYXxUWXwUUXtUUXuUWXvUaXxUeX-UdX-UYXvUNXlUDXaU5XQU3XPU3XRU3XZU0XeTpX' +
  'AU0UoUgTjV0TqW2TcWYTbWmThWsTkWwTmW-TpX1TqX6TrX9TuXETxXHTyXLT_XNU0XQU2XSU4XVU6XZU9XcUBXfUFXjUHXnUMXsURXyUZY3UjYBUyYIVDYOVU.2Gv24BYPWsWYYbWSYSWTYOUdXbU2' +
  'XJU5XQUIXdUUXqUYXvUWXuUQXnUIXhUDXbU9XWU6XSU5XMU2XHTzXETrXDTcXGTUWtVJUHXLTmXaTtXNTyXDTyX8TxX9TyXDT-XLU1XQU5XXU9XaUCXdUFXhUIXlUOXrUUXzUfY6UsYHV2'
)
