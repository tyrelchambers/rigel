// The page's backdrop: Rigel, and the sky between it and here.
//
// Scrolling moves a camera. It starts beside the star, backs away until Rigel
// is a point, then travels the 863 light-years to Earth facing it the whole
// way. The stars are real (HYG catalogue, see public/sky/README.md) and sit at
// their real distances, so they drift past and settle into Orion on arrival.

import { BACK_FS, FIELD_FS, FIELD_VS, LINE_FS, LINE_VS, NEBULA_FS, QUAD_VS, STAR_FS } from "./shaders";

/** Parsecs from the Sun to Rigel, and light-years per parsec. */
const RIGEL_PC = 264.55;
const LY = 3.26156;

// Orion's figure, in the same frame as stars.bin.
type V3 = [number, number, number];
const RIG: V3 = [0, 0, RIGEL_PC];
const BET: V3 = [-26.7, 40.74, 144.69];
const BEL: V3 = [-3.55, 19.43, 74.84];
const MIN: V3 = [-16.17, 29.1, 209.69];
const NIL: V3 = [-57.22, 73.47, 598.86];
const TAK: V3 = [-25.76, 24.4, 222.93];
const SAI: V3 = [-28.25, -5.38, 196.32];
const MEI: V3 = [-29.77, 104.61, 318.65];
// Drawn outwards from Rigel: from, to, when it starts (0 to 0.65).
const FIGURE: [V3, V3, number][] = [
  [RIG, MIN, 0], [RIG, SAI, 0], [SAI, TAK, 0.2], [MIN, NIL, 0.2], [NIL, TAK, 0.3],
  [MIN, BEL, 0.4], [TAK, BET, 0.4], [BEL, BET, 0.55], [BEL, MEI, 0.6], [BET, MEI, 0.6],
];

const clamp = (x: number, a = 0, b = 1) => Math.min(b, Math.max(a, x));
const mix = (a: number, b: number, t: number) => a + (b - a) * t;
const smooth = (a: number, b: number, x: number) => {
  const t = clamp((x - a) / (b - a));
  return t * t * (3 - 2 * t);
};

interface Program {
  p: WebGLProgram;
  u: (name: string) => WebGLUniformLocation | null;
}

function program(gl: WebGL2RenderingContext, vs: string, fs: string): Program {
  const p = gl.createProgram()!;
  for (const [type, src] of [[gl.VERTEX_SHADER, vs], [gl.FRAGMENT_SHADER, fs]] as const) {
    const s = gl.createShader(type)!;
    gl.shaderSource(s, src);
    gl.compileShader(s);
    gl.attachShader(p, s);
  }
  gl.linkProgram(p);
  if (!gl.getProgramParameter(p, gl.LINK_STATUS)) {
    const logs = gl.getAttachedShaders(p)!.map((s) => gl.getShaderInfoLog(s)).join("\n");
    throw new Error(`sky shader: ${gl.getProgramInfoLog(p)}\n${logs}`);
  }
  const cache = new Map<string, WebGLUniformLocation | null>();
  return {
    p,
    u(name) {
      if (!cache.has(name)) cache.set(name, gl.getUniformLocation(p, name));
      return cache.get(name)!;
    },
  };
}

export interface SkyFrame {
  /** Light-years travelled from Rigel. */
  lightYears: number;
  /** Rigel's position in CSS pixels. */
  x: number;
  y: number;
  /** 0 to 1: how much of Orion's figure is drawn. */
  figure: number;
}

export interface SkyOptions {
  canvas: HTMLCanvasElement;
  /** The camera leaves the star while this scrolls away. */
  hero: HTMLElement;
  /** The camera reaches Earth as this comes into view. */
  end: HTMLElement;
  onFrame?: (f: SkyFrame) => void;
}

/** Starts the sky. Throws when WebGL2 isn't available, so callers can fall back. */
export function startSky({ canvas, hero, end, onFrame }: SkyOptions) {
  const gl = canvas.getContext("webgl2", { alpha: false, antialias: true, powerPreference: "high-performance" });
  if (!gl) throw new Error("WebGL2 unavailable");

  const still = matchMedia("(prefers-reduced-motion: reduce)");
  const star = program(gl, QUAD_VS, STAR_FS);
  const back = program(gl, QUAD_VS, BACK_FS);
  const field = program(gl, FIELD_VS, FIELD_FS);
  const line = program(gl, LINE_VS, LINE_FS);
  const none = gl.createVertexArray();

  // Bake the nebula once; every frame after that is a single texture read.
  const TW = 2560;
  const TH = 1440;
  const tex = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_2D, tex);
  gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, TW, TH);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.MIRRORED_REPEAT);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.MIRRORED_REPEAT);
  {
    const neb = program(gl, QUAD_VS, NEBULA_FS);
    const fb = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, tex, 0);
    gl.viewport(0, 0, TW, TH);
    gl.useProgram(neb.p);
    gl.bindVertexArray(none);
    gl.uniform4f(neb.u("uRect"), 0, 0, 1, 1);
    gl.uniform2f(neb.u("uRes"), TW, TH);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.deleteFramebuffer(fb);
    gl.deleteProgram(neb.p);
  }

  const fieldVao = gl.createVertexArray();
  let starCount = 0;
  const ready = fetch("/sky/stars.bin")
    .then((r) => (r.ok ? r.arrayBuffer() : Promise.reject(new Error(String(r.status)))))
    .then((buf) => {
      gl.bindVertexArray(fieldVao);
      gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
      gl.bufferData(gl.ARRAY_BUFFER, buf, gl.STATIC_DRAW);
      gl.enableVertexAttribArray(0);
      gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 16, 0);
      gl.enableVertexAttribArray(1);
      gl.vertexAttribPointer(1, 2, gl.UNSIGNED_BYTE, false, 16, 12);
      starCount = buf.byteLength / 16;
      wake();
    })
    .catch(() => {}); // The star and nebula stand on their own.

  const lineVao = gl.createVertexArray();
  gl.bindVertexArray(lineVao);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(
    gl.ARRAY_BUFFER,
    new Float32Array(FIGURE.flatMap(([a, b, o]) => [...a, ...a, o, ...b, ...a, o])),
    gl.STATIC_DRAW,
  );
  [[0, 3, 0], [1, 3, 12], [2, 1, 24]].forEach(([i, n, off]) => {
    gl.enableVertexAttribArray(i);
    gl.vertexAttribPointer(i, n, gl.FLOAT, false, 28, off);
  });

  let w = 0;
  let h = 0;
  let heroH = 1;
  let endTop = 1;
  let quality = 1;

  function measure() {
    w = canvas.clientWidth;
    h = canvas.clientHeight;
    const dpr = Math.min(devicePixelRatio || 1, 2) * quality;
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
    heroH = hero.offsetHeight;
    endTop = end.getBoundingClientRect().top + scrollY + end.offsetHeight - h;
    wake();
  }

  let at = scrollY;
  let mx = 0;
  let my = 0;
  let px = 0;
  let py = 0;

  function draw(t: number, y: number, gain: number) {
    const dpr = canvas.width / w;
    const wide = w >= 900;
    // Leaving the star, then the journey home.
    let away = smooth(0.3, 1, y / heroH);
    let trip = clamp((y - heroH * 0.85) / Math.max(1, endTop - heroH * 0.85));
    if (still.matches) {
      away = y > heroH * 0.8 ? 1 : 0;
      trip = away;
    }
    const travelled = RIGEL_PC * smooth(0, 1, trip) * 0.5 + RIGEL_PC * trip * 0.5;

    const r0 = wide ? Math.min(h * 0.46, w * 0.3) : Math.min(w * 0.46, h * 0.24);
    const r = r0 * Math.exp(Math.log(0.6 / r0) * away);
    const f = (wide ? h * 1.92 : Math.min(w * 1.9, h * 1.05));
    const from = wide ? [w * 0.755 + Math.max(0, 1440 - w) * 0.35, h * 0.45] : [w * 0.86, h * 0.1];
    const mid = wide ? [w * 0.8, h * 0.3] : [w * 0.8, h * 0.2];
    const home = wide ? [w * 0.82, h * 0.8] : [w * 0.72, h * 0.44];
    const k = smooth(0.35, 1, trip);
    const cx = mix(mix(from[0], mid[0], away), home[0], k) + px * (1 - away * 0.6);
    // On a phone the last copy sits under Orion, so they scroll away together.
    const past = wide ? 0 : Math.max(0, y - endTop);
    const cy = mix(mix(from[1], mid[1], away), home[1], k) + py * (1 - away * 0.6) - past;
    const X = cx * dpr;
    const Y = (h - cy) * dpr;
    const figure = still.matches ? trip : smooth(0.93, 1, trip);
    // Quieter behind the copy in the middle of the page.
    const dim = 1 - 0.25 * smooth(0.6, 1, away) * (1 - smooth(0.82, 0.97, trip));

    gl!.viewport(0, 0, canvas.width, canvas.height);
    gl!.disable(gl!.BLEND);
    gl!.useProgram(back.p);
    gl!.bindVertexArray(none);
    gl!.uniform4f(back.u("uRect"), 0, 0, 1, 1);
    gl!.uniform2f(back.u("uRes"), canvas.width, canvas.height);
    gl!.uniform2f(back.u("uShift"), 0.06 - trip * 0.13 - px * 0.0001, -0.04 + trip * 0.09 + py * 0.0001);
    gl!.uniform1f(back.u("uZoom"), mix(0.62, 0.8, 0.5 * away + 0.5 * trip));
    gl!.uniform1f(back.u("uDim"), dim * mix(0.4, 1, gain));
    gl!.drawArrays(gl!.TRIANGLE_STRIP, 0, 4);

    gl!.enable(gl!.BLEND);
    gl!.blendFunc(gl!.ONE, gl!.ONE_MINUS_SRC_ALPHA);
    if (starCount) {
      gl!.useProgram(field.p);
      gl!.bindVertexArray(fieldVao);
      gl!.uniform2f(field.u("uC"), X, Y);
      gl!.uniform2f(field.u("uRes"), canvas.width, canvas.height);
      gl!.uniform1f(field.u("uZ"), RIGEL_PC - travelled);
      gl!.uniform1f(field.u("uF"), f * dpr);
      gl!.uniform1f(field.u("uPx"), dpr);
      gl!.uniform1f(field.u("uT"), t);
      gl!.uniform1f(field.u("uDim"), dim * gain);
      gl!.drawArrays(gl!.POINTS, 0, starCount);
    }
    if (figure > 0) {
      gl!.useProgram(line.p);
      gl!.bindVertexArray(lineVao);
      gl!.uniform2f(line.u("uC"), X, Y);
      gl!.uniform2f(line.u("uRes"), canvas.width, canvas.height);
      gl!.uniform1f(line.u("uZ"), RIGEL_PC - travelled);
      gl!.uniform1f(line.u("uF"), f * dpr);
      gl!.uniform1f(line.u("uDraw"), figure);
      gl!.uniform1f(line.u("uA"), 0.42);
      gl!.drawArrays(gl!.LINES, 0, FIGURE.length * 2);
    }

    // Only the star's own box is shaded, so it costs nothing once it's small.
    const reach = Math.max(r * 3.3, 130) * dpr;
    gl!.useProgram(star.p);
    gl!.bindVertexArray(none);
    gl!.uniform4f(star.u("uRect"), (X / canvas.width) * 2 - 1, (Y / canvas.height) * 2 - 1, (reach / canvas.width) * 2, (reach / canvas.height) * 2);
    gl!.uniform2f(star.u("uC"), X, Y);
    gl!.uniform1f(star.u("uR"), r * dpr);
    gl!.uniform1f(star.u("uT"), t);
    gl!.uniform1f(star.u("uGain"), gain);
    gl!.uniform1f(star.u("uPoint"), smooth(40, 6, r) * mix(1, 0.8, trip));
    gl!.uniform1f(star.u("uPx"), dpr);
    gl!.drawArrays(gl!.TRIANGLE_STRIP, 0, 4);

    onFrame?.({ lightYears: travelled * LY, x: cx, y: cy, figure });
  }

  let raf = 0;
  let last = 0;
  let born = 0;
  let slow = 0;
  let seen = 0;

  function tick(now: number) {
    raf = 0;
    if (!born) born = now;
    const dt = Math.min(100, now - last);
    last = now;
    const reduce = still.matches;
    at = reduce ? scrollY : at + (scrollY - at) * (1 - Math.exp(-dt / 90));
    px += (mx - px) * (1 - Math.exp(-dt / 400));
    py += (my - py) * (1 - Math.exp(-dt / 400));
    draw(reduce ? 40 : 40 + (now - born) / 1000, at, reduce ? 1 : smooth(0, 1800, now - born));

    // Drop resolution if this GPU can't keep up with the close-up.
    if (now - born > 2500 && dt < 100) {
      seen++;
      if (dt > 24) slow++;
      if (seen === 60) {
        if (slow > 30 && quality > 0.5) {
          quality *= 0.75;
          measure();
        }
        seen = slow = 0;
      }
    }
    if (!reduce) wake();
  }
  function wake() {
    if (!raf && !frozen) raf = requestAnimationFrame(tick);
  }

  let frozen = false;
  const onScroll = () => wake();
  const onPointer = (e: PointerEvent) => {
    if (e.pointerType !== "mouse" || still.matches) return;
    mx = (0.5 - e.clientX / w) * 26;
    my = (0.5 - e.clientY / h) * 18;
  };
  addEventListener("scroll", onScroll, { passive: true });
  addEventListener("pointermove", onPointer, { passive: true });
  still.addEventListener("change", wake);
  new ResizeObserver(measure).observe(document.body);
  new ResizeObserver(measure).observe(canvas);
  measure();

  if (import.meta.env.DEV) {
    // Lets a script stop the loop and photograph single frames.
    Object.assign(window, {
      __sky: {
        ready,
        still(t: number) {
          frozen = true;
          cancelAnimationFrame(raf);
          raf = 0;
          measure();
          draw(t, scrollY, 1);
          gl!.finish();
        },
      },
    });
  }
}
