// The stars between Rigel and here. Orion and its bright neighbours are mapped
// by hand; everything fainter is scattered at random around them.
//
// Positions are in parsecs from the Sun: z points at Rigel, y is north.

export type V3 = [number, number, number];

/** Parsecs from the Sun to Rigel. */
export const RIGEL_PC = 264.5;
const RIGEL_RA = 5.242;
const RIGEL_DEC = -8.2;

/** From right ascension (hours), declination (degrees) and distance (parsecs). */
function place(ra: number, dec: number, d: number): V3 {
  const a = ((ra - RIGEL_RA) * Math.PI) / 12;
  const e = (dec * Math.PI) / 180;
  const e0 = (RIGEL_DEC * Math.PI) / 180;
  return [
    -d * Math.cos(e) * Math.sin(a),
    d * (Math.sin(e) * Math.cos(e0) - Math.cos(e) * Math.cos(a) * Math.sin(e0)),
    d * (Math.sin(e) * Math.sin(e0) + Math.cos(e) * Math.cos(a) * Math.cos(e0)),
  ];
}

// Right ascension, declination, distance, brightness seen from Earth, colour
// (negative is blue, 1.5 is orange).
type Row = [ra: number, dec: number, d: number, mag: number, colour: number];
const ORION = {
  betelgeuse: [5.919, 7.41, 152, 0.45, 1.5],
  bellatrix: [5.419, 6.35, 77, 1.64, -0.2],
  mintaka: [5.533, -0.3, 212, 2.2, -0.2],
  alnilam: [5.604, -1.2, 600, 1.7, -0.2],
  alnitak: [5.679, -1.94, 226, 1.8, -0.2],
  saiph: [5.796, -9.67, 198, 2.07, -0.2],
  meissa: [5.586, 9.93, 336, 3.4, -0.2],
} satisfies Record<string, Row>;

const NEIGHBOURS: Row[] = [
  [5.591, -5.91, 412, 2.8, -0.2], // the sword
  [5.588, -5.39, 412, 4, 0],
  [5.408, -2.4, 300, 3.35, -0.2],
  [4.831, 6.96, 8, 3.2, 0.5], // the bow
  [4.853, 5.6, 320, 3.7, -0.2],
  [4.904, 2.44, 400, 3.7, -0.2],
  [5.131, -5.09, 27, 2.8, 0.15], // Cursa
  [6.753, -16.72, 2.6, -1.46, 0], // Sirius
  [4.599, 16.51, 20, 0.87, 1.5], // Aldebaran
  [5.545, -17.82, 680, 2.6, 0.2], // the hare
  [5.471, -20.76, 49, 2.8, 0.8],
];

const at = ([ra, dec, d]: Row) => place(ra, dec, d);
const RIG: V3 = [0, 0, RIGEL_PC];
const BET = at(ORION.betelgeuse);
const BEL = at(ORION.bellatrix);
const MIN = at(ORION.mintaka);
const NIL = at(ORION.alnilam);
const TAK = at(ORION.alnitak);
const SAI = at(ORION.saiph);
const MEI = at(ORION.meissa);

/** Orion's lines, drawn outwards from Rigel: from, to, when it starts (0 to 0.65). */
export const FIGURE: [V3, V3, number][] = [
  [RIG, MIN, 0], [RIG, SAI, 0], [SAI, TAK, 0.2], [MIN, NIL, 0.2], [NIL, TAK, 0.3],
  [MIN, BEL, 0.4], [TAK, BET, 0.4], [BEL, BET, 0.55], [BEL, MEI, 0.6], [BET, MEI, 0.6],
];

/** Every star but Rigel, five floats each: x, y, z, absolute magnitude, colour. */
export function starField(count = 6400): Float32Array {
  const out: number[] = [];
  const add = (p: V3, mag: number, colour: number) => {
    const d = Math.hypot(...p);
    out.push(...p, mag - 5 * (Math.log10(d) - 1), colour);
  };
  for (const row of [...Object.values(ORION) as Row[], ...NEIGHBOURS]) add(at(row), row[3], row[4]);

  // Seeded, so the sky is the same on every visit.
  let seed = 11;
  const rnd = () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  while (out.length < count * 5) {
    // A cone around Rigel, a little denser in the middle.
    const spread = 0.8 * rnd() ** 0.6;
    const turn = rnd() * Math.PI * 2;
    const z = 20 + 700 * rnd() ** 1.7;
    // Nothing right in the camera's path.
    if (spread * z < 4) continue;
    // Each magnitude has about three times as many stars as the one before.
    const mag = Math.max(3.8, 8.6 + Math.log10(1 - rnd()) / 0.48);
    // Mostly blue-white, with some orange giants.
    const colour = rnd() < 0.7 ? -0.2 + rnd() * 0.7 : 0.8 + rnd() * 0.8;
    add([Math.cos(turn) * spread * z, Math.sin(turn) * spread * z, z], mag, colour);
  }
  return new Float32Array(out);
}
