const VERTEX = `
attribute vec2 aCorner;
void main() {
  gl_Position = vec4(aCorner, 0.0, 1.0);
}
`;

// A single triangle draws a warped set of illuminated contours and a fine dot grid.
const FRAGMENT = `
precision mediump float;
uniform vec2 uSize;
uniform vec2 uPointer;
uniform float uTime;

void main() {
  vec2 uv = gl_FragCoord.xy / uSize;
  vec2 p = (uv - vec2(0.63, 0.52)) * vec2(uSize.x / uSize.y, 1.0);
  p -= uPointer * 0.036;
  float phase = uTime;
  vec2 q = vec2(p.x * 0.86 + p.y * 0.5, p.y * 0.86 - p.x * 0.5);
  q.y *= 1.42;
  float distance = length(q);
  vec2 direction = q / max(distance, 0.01);
  float ripple = 0.08 * sin(q.y * 8.0 + q.x * 4.0 + phase)
               + 0.038 * sin(q.x * 13.0 - q.y * 5.0 - phase * 1.6);
  float radius = distance + ripple;
  float ringPhase = radius * 58.0 + 1.15 * direction.x * direction.y;
  float wave = cos(ringPhase);
  float line = smoothstep(0.82, 1.0, wave);
  float glow = smoothstep(-0.02, 1.0, wave) * 0.36;
  float band = smoothstep(0.13, 0.25, radius) * (1.0 - smoothstep(0.53, 0.92, radius));
  float light = 0.45 + 0.55 * smoothstep(-0.7, 0.95, direction.x + direction.y * 0.65);
  float crest = smoothstep(0.22, 0.38, radius) * (1.0 - smoothstep(0.44, 0.64, radius));
  float pulse = 0.84 + 0.16 * sin(phase * 2.0 + radius * 18.0);
  float tint = smoothstep(-0.18, 0.30, q.y + q.x * 0.35 + ripple);
  vec3 ink = mix(vec3(0.32, 0.33, 0.99), vec3(0.34, 0.97, 1.0), tint);

  vec2 grid = abs(fract(gl_FragCoord.xy / max(10.0, uSize.y * 0.066)) - 0.5);
  float dots = 1.0 - smoothstep(0.014, 0.064, max(grid.x, grid.y));
  float halo = 1.0 - smoothstep(0.0, 0.85, distance);
  vec3 color = vec3(0.039, 0.060, 0.111) + vec3(0.036, 0.052, 0.134) * halo;
  color += vec3(0.29, 0.52, 0.9) * dots * (0.07 + halo * 0.15);
  color += ink * (line + glow) * band * light * (0.55 + crest * 0.38) * pulse;
  color += vec3(0.54, 0.73, 1.0) * line * crest * light * 0.2;
  gl_FragColor = vec4(color, 1.0);
}
`;

const FRAME_INTERVAL = 1000 / 24;
const IDLE_INTERVAL = 7000;
const MAX_WIDTH = 640;
const MAX_HEIGHT = 384;

function compile(gl, type, source) {
  const shader = gl.createShader(type);
  if (!shader) return null;
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  return shader;
}

function createRenderer(gl) {
  const vertex = compile(gl, gl.VERTEX_SHADER, VERTEX);
  const fragment = compile(gl, gl.FRAGMENT_SHADER, FRAGMENT);
  const program = gl.createProgram();
  if (!vertex || !fragment || !program) {
    gl.deleteShader(vertex);
    gl.deleteShader(fragment);
    gl.deleteProgram(program);
    return null;
  }
  gl.attachShader(program, vertex);
  gl.attachShader(program, fragment);
  gl.linkProgram(program);
  gl.deleteShader(vertex);
  gl.deleteShader(fragment);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    gl.deleteProgram(program);
    return null;
  }

  const vertices = gl.createBuffer();
  if (!vertices) {
    gl.deleteProgram(program);
    return null;
  }
  gl.bindBuffer(gl.ARRAY_BUFFER, vertices);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  gl.useProgram(program);
  const corner = gl.getAttribLocation(program, "aCorner");
  gl.enableVertexAttribArray(corner);
  gl.vertexAttribPointer(corner, 2, gl.FLOAT, false, 0, 0);
  const size = gl.getUniformLocation(program, "uSize");
  const pointer = gl.getUniformLocation(program, "uPointer");
  const time = gl.getUniformLocation(program, "uTime");

  return (width, height, phase, x, y) => {
    gl.viewport(0, 0, width, height);
    gl.uniform2f(size, width, height);
    gl.uniform2f(pointer, x, y);
    gl.uniform1f(time, phase);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  };
}

export function mountLaunchArt(canvas) {
  if (!canvas || !window.ResizeObserver || !window.IntersectionObserver) return () => {};
  const motion = matchMedia("(prefers-reduced-motion: reduce)");
  const card = canvas.closest(".launch-content");
  const dialogs = [...document.querySelectorAll("dialog")];
  let gl;
  let renderer;
  let visible = false;
  let paused = false;
  let dirty = true;
  let width = 0;
  let height = 0;
  let frame = 0;
  let timer = 0;
  let previous = 0;
  let animateUntil = 0;
  let phase = 0;
  let pointerX = 0;
  let pointerY = 0;
  let lightX = 0;
  let lightY = 0;

  function canDraw() {
    return visible && !document.hidden && !paused && !dialogs.some((dialog) => dialog.open);
  }

  function cancel() {
    cancelAnimationFrame(frame);
    clearTimeout(timer);
    frame = timer = previous = 0;
  }

  function schedule() {
    if (frame || timer || !width || !height || !canDraw()) return;
    if (gl !== undefined && !renderer) return;
    if (dirty) {
      frame = requestAnimationFrame(draw);
    } else if (!motion.matches && performance.now() < animateUntil) {
      const delay = Math.max(0, FRAME_INTERVAL - (performance.now() - previous));
      timer = setTimeout(() => {
        timer = 0;
        frame = requestAnimationFrame(draw);
      }, delay);
    }
  }

  function draw(now) {
    frame = 0;
    if (!canDraw()) return;
    if (gl === undefined) {
      try {
        gl = canvas.getContext("webgl", {
          alpha: false,
          antialias: false,
          depth: false,
          stencil: false,
          powerPreference: "low-power",
          failIfMajorPerformanceCaveat: true,
        });
      } catch {
        gl = null;
      }
      if (!gl) return;
      renderer = createRenderer(gl);
    }
    if (!renderer) return;

    const scale = Math.min(devicePixelRatio, 1.25, MAX_WIDTH / width, MAX_HEIGHT / height);
    const pixelsWide = Math.max(1, Math.round(width * scale));
    const pixelsHigh = Math.max(1, Math.round(height * scale));
    if (canvas.width !== pixelsWide) canvas.width = pixelsWide;
    if (canvas.height !== pixelsHigh) canvas.height = pixelsHigh;
    if (motion.matches) {
      lightX = lightY = phase = 0;
    } else {
      if (previous) phase = (phase + Math.min(now - previous, 70) * 0.00036) % (Math.PI * 10);
      lightX += (pointerX - lightX) * 0.2;
      lightY += (pointerY - lightY) * 0.2;
    }
    renderer(pixelsWide, pixelsHigh, phase, lightX, lightY);
    if (!canvas.hasAttribute("data-rendered")) canvas.dataset.rendered = "";
    dirty = false;
    previous = now;
    schedule();
  }

  function update() {
    cancel();
    animateUntil = performance.now() + IDLE_INTERVAL;
    schedule();
  }

  new ResizeObserver(([entry]) => {
    ({ width, height } = entry.contentRect);
    dirty = true;
    update();
  }).observe(canvas);
  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    update();
  }).observe(card);
  const dialogObserver = new MutationObserver(update);
  for (const dialog of dialogs) dialogObserver.observe(dialog, { attributeFilter: ["open"] });
  document.addEventListener("visibilitychange", update);
  motion.addEventListener("change", () => {
    dirty = true;
    update();
  });
  card.addEventListener("pointermove", (event) => {
    if (motion.matches || event.pointerType === "touch") return;
    const rect = card.getBoundingClientRect();
    pointerX = (event.clientX - rect.left) / rect.width - 0.5;
    pointerY = 0.5 - (event.clientY - rect.top) / rect.height;
    animateUntil = performance.now() + IDLE_INTERVAL;
    schedule();
  }, { passive: true });
  card.addEventListener("pointerleave", () => {
    pointerX = pointerY = 0;
    animateUntil = Math.max(animateUntil, performance.now() + 400);
    schedule();
  });
  canvas.addEventListener("webglcontextlost", (event) => {
    event.preventDefault();
    renderer = null;
    delete canvas.dataset.rendered;
    cancel();
  });
  canvas.addEventListener("webglcontextrestored", () => {
    renderer = createRenderer(gl);
    dirty = true;
    update();
  });

  return (isPaused) => {
    if (paused === isPaused) return;
    paused = isPaused;
    update();
  };
}
