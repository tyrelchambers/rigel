// A flare that breaks off Rigel and travels down the page with the reader.
//
// It drops onto each screenshot in turn, runs around the border and sets it
// alight, gathers at the far edge, then lets go and falls to the next one. At
// the bottom of the page it lands on Rigel's place in Orion.
//
// Everything is a function of scroll position, so it plays backwards too.

import { clamp, mix, program, smooth } from "./gl";
import { FLARE_FS, QUAD_VS, RIM_FS } from "./shaders";

type V2 = [number, number];

interface Stop {
  frame: HTMLElement;
  /** The frame in page coordinates. */
  x: number;
  y: number;
  w: number;
  h: number;
  /** Where along its width the flare lands and leaves. */
  k: number;
  /** Scroll positions between which the flare holds this frame. */
  from: number;
  to: number;
}

interface FlareState {
  /** Head first, in CSS pixels on screen. */
  tail: V2[];
  power: number;
  /** 0 to 1: how far it has merged back into Rigel. */
  home: number;
  lit: { x: number; y: number };
  hold?: { stop: Stop; t: number };
}

const TAIL = 12;
/** Room around a frame for its flames. */
const PAD = 96;

export function startFlare(gl: WebGL2RenderingContext, shots: HTMLElement[]) {
  const flare = program(gl, QUAD_VS, FLARE_FS);
  const none = gl.createVertexArray();

  // The burning border has its own small canvas that moves into whichever frame
  // is alight, so it scrolls and tilts with it exactly.
  const rim = document.createElement("canvas");
  rim.setAttribute("aria-hidden", "true");
  rim.style.cssText = `position:absolute;left:${-PAD}px;top:${-PAD}px;max-width:none;pointer-events:none;z-index:1`;
  const rgl = rim.getContext("webgl2", { alpha: true, antialias: false, premultipliedAlpha: true });
  const burn = rgl && program(rgl, QUAD_VS, RIM_FS);
  if (rgl) rgl.bindVertexArray(rgl.createVertexArray());

  // GPUs finish compiling a shader on its first draw. Do that now, on nothing,
  // so the first ignition doesn't drop frames.
  for (const [g, s] of [[gl, flare], [rgl, burn]] as const) {
    if (!g || !s) continue;
    g.useProgram(s.p);
    if (g === gl) {
      g.bindVertexArray(none);
      g.enable(g.BLEND);
      g.blendFunc(g.ONE, g.ONE_MINUS_SRC_ALPHA);
    }
    g.uniform4f(s.u("uRect"), 0, 0, 0, 0);
    g.drawArrays(g.TRIANGLE_STRIP, 0, 4);
  }

  let stops: Stop[] = [];
  let limb: V2 = [0, 0];
  let start = 0;
  let endTop = 1;
  let vh = 1;
  let phone = false;

  function measure(m: { w: number; h: number; endTop: number; limb: V2 }) {
    ({ endTop, limb, h: vh } = m);
    start = vh * 0.02;
    // One column on a phone, so the flare flies behind the copy: keep it quiet.
    phone = m.w < 900;
    stops = [];
    for (const shot of shots) {
      const b = shot.getBoundingClientRect();
      if (!b.width) continue; // a tab that isn't showing
      const y = b.top + scrollY;
      stops.push({
        frame: shot.firstElementChild as HTMLElement,
        x: b.left + scrollX, y, w: b.width, h: b.height,
        k: phone ? 0.9 : b.width > m.w * 0.6 ? 0.76 : 0.5,
        from: y - vh * 0.62,
        to: y + b.height - vh * 0.42,
      });
    }
    // Keep them in order with room to fly, even where frames overlap.
    const gap = vh * 0.14;
    let free = start + vh * 0.2;
    stops.forEach((s, i) => {
      s.from = Math.max(s.from, free);
      s.to = Math.max(s.to, s.from + vh * 0.25);
      const next = stops[i + 1];
      if (next && next.from < s.to + gap) s.to = Math.max(s.from + vh * 0.25, (next.from + s.to - gap) / 2);
      free = s.to + gap;
    });
  }

  function leg(a: V2, b: V2, u: number): V2 {
    const t = clamp(u);
    const e = mix(t, t * t * (3 - 2 * t), 0.6);
    const drop = Math.max(60, Math.abs(b[1] - a[1]) * 0.5);
    const i = 1 - e;
    const c1 = 3 * i * i * e;
    const c2 = 3 * i * e * e;
    return [
      i ** 3 * a[0] + c1 * a[0] + c2 * b[0] + e ** 3 * b[0],
      i ** 3 * a[1] + c1 * (a[1] + drop) + c2 * (b[1] - drop) + e ** 3 * b[1],
    ];
  }

  /** `y` is the eased scroll position; `rigel` is where the star is on screen. */
  function at(y: number, rigel: V2): FlareState | null {
    if (!stops.length || y < start) return null;
    const onScreen = ([px, py]: V2): V2 => [px - scrollX, py - scrollY];
    const landing = (s: Stop): V2 => [s.x + s.w * s.k, s.y];
    const leaving = (s: Stop): V2 => [s.x + s.w * s.k, s.y + s.h];

    const i = stops.findIndex((s) => y < s.to);
    const s = stops[i];
    if (s && y >= s.from) {
      const t = (y - s.from) / (s.to - s.from);
      const p = onScreen(t < 0.5 ? landing(s) : leaving(s));
      return {
        tail: Array(TAIL).fill(p),
        // It sinks into the border, then gathers itself to go.
        power: Math.max(smooth(0.1, 0, t), smooth(0.88, 1, t)),
        home: 0,
        lit: { x: p[0], y: mix(s.y, s.y + s.h, smooth(0.15, 0.85, t)) - scrollY },
        hold: { stop: s, t },
      };
    }

    const prev = i < 0 ? stops[stops.length - 1] : stops[i - 1];
    const a = prev ? leaving(prev) : limb;
    const b: V2 = s ? landing(s) : [rigel[0] + scrollX, rigel[1] + scrollY];
    const y0 = prev ? prev.to : start;
    const y1 = s ? s.from : Math.max(y0 + 1, endTop - vh * 0.04);
    const u = clamp((y - y0) / (y1 - y0));
    const tail = Array.from({ length: TAIL }, (_, n) => onScreen(leg(a, b, u - n * 0.034)));
    const home = s ? 0 : smooth(0.86, 1, u);
    return {
      tail,
      power: (prev ? 1 : smooth(0, 0.25, u)) * (1 - home),
      home,
      lit: { x: tail[0][0], y: tail[0][1] },
    };
  }

  function draw(f: FlareState, t: number, W: number, H: number, dpr: number, gain: number) {
    if (f.power > 0.01) {
      const xs = f.tail.map((p) => p[0] * dpr);
      const ys = f.tail.map((p) => H - p[1] * dpr);
      const pad = 270 * dpr;
      const x0 = Math.min(...xs) - pad;
      const x1 = Math.max(...xs) + pad;
      const y0 = Math.min(...ys) - pad;
      const y1 = Math.max(...ys) + pad;
      gl.useProgram(flare.p);
      gl.bindVertexArray(none);
      gl.uniform4f(flare.u("uRect"), (x0 + x1) / W - 1, (y0 + y1) / H - 1, (x1 - x0) / W, (y1 - y0) / H);
      gl.uniform2fv(flare.u("uTail"), xs.flatMap((x, n) => [x, ys[n]]));
      gl.uniform1f(flare.u("uT"), t);
      gl.uniform1f(flare.u("uPx"), dpr);
      gl.uniform1f(flare.u("uPower"), f.power * gain * (phone ? 0.5 : 1));
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    }
    if (f.hold) ignite(f.hold.stop, f.hold.t, t, Math.min(dpr, 1.5));
    else clear();
  }

  function ignite(s: Stop, k: number, t: number, dpr: number) {
    if (!rgl || !burn) return;
    if (rim.parentElement !== s.frame) s.frame.append(rim);
    const cw = s.w + PAD * 2;
    const ch = s.h + PAD * 2;
    const W = Math.round(cw * dpr);
    const H = Math.round(ch * dpr);
    if (rim.width !== W || rim.height !== H) {
      rim.width = W;
      rim.height = H;
      rim.style.width = `${cw}px`;
      rim.style.height = `${ch}px`;
    }
    const round = 2 * (s.w + s.h);
    rgl.viewport(0, 0, W, H);
    rgl.useProgram(burn.p);
    rgl.uniform4f(burn.u("uRect"), 0, 0, 1, 1);
    rgl.uniform2f(burn.u("uHalf"), (s.w * dpr) / 2, (s.h * dpr) / 2);
    rgl.uniform2f(burn.u("uMid"), W / 2, H / 2);
    rgl.uniform1f(burn.u("uPx"), dpr);
    rgl.uniform1f(burn.u("uT"), t);
    rgl.uniform1f(burn.u("uIn"), (s.w * s.k) / round);
    rgl.uniform1f(burn.u("uOut"), (s.w + s.h + s.w * (1 - s.k)) / round);
    rgl.uniform1f(burn.u("uSpread"), smooth(0, 0.4, k) * 1.12);
    rgl.uniform1f(burn.u("uKeep"), 1.18 * (1 - smooth(0.55, 1, k)));
    rgl.uniform1f(burn.u("uGain"), smooth(1, 0.94, k));
    rgl.drawArrays(rgl.TRIANGLE_STRIP, 0, 4);
  }

  function clear() {
    rim.remove();
  }

  return { measure, at, draw, clear };
}
