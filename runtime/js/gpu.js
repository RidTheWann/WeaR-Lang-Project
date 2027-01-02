// Browser side of std/gpu.wr: WebGL 2. Used by the js and wasm targets. `code` holds the GLSL that the compiler made.
const wear_gpu = (() => {
  const g = globalThis, code = new Map();
  let canvas = null, gl = null, parallel = null, blank = null, lost = false, work = 0;
  const values = new Float32Array(256), slots = new Array(8).fill(null);
  const screen = { screen: true };
  const WHOLE = `#version 300 es
void main() { gl_Position = vec4(gl_VertexID == 1 ? 3.0 : -1.0, gl_VertexID == 2 ? 3.0 : -1.0, 0.0, 1.0); }`;

  const part = (kind, text) => {
    const s = gl.createShader(kind);
    gl.shaderSource(s, text);
    gl.compileShader(s);
    return s;
  };

  function ready(s) {
    if (s.done) return true;
    if (!gl || lost) return false;
    if (parallel && !gl.getProgramParameter(s.it, parallel.COMPLETION_STATUS_KHR)) return false;
    s.done = true;
    if (!gl.getProgramParameter(s.it, gl.LINK_STATUS)) {
      s.error = [gl.getShaderInfoLog(s.v), gl.getShaderInfoLog(s.p), gl.getProgramInfoLog(s.it)].filter(Boolean).join("\n") || "unknown";
      console.error(s.name + ": " + s.error);
      return true;
    }
    gl.useProgram(s.it);
    gl.uniform1iv(gl.getUniformLocation(s.it, "wr_slots"), [0, 1, 2, 3, 4, 5, 6, 7]);
    s.values = gl.getUniformLocation(s.it, "wr_values");
    s.size = gl.getUniformLocation(s.it, "wr_size");
    return true;
  }

  return {
    code,
    open(w, h) {
      if (!g.document) return false;
      if (!canvas) {
        canvas = document.createElement("canvas");
        canvas.id = "wear-gpu";
        gl = canvas.getContext("webgl2", { alpha: false, antialias: false, depth: false, powerPreference: "high-performance" });
        // Pictures with numbers above 1 need one of these two.
        if (gl && !gl.getExtension("EXT_color_buffer_float") && !gl.getExtension("EXT_color_buffer_half_float")) gl = null;
        if (gl) {
          parallel = gl.getExtension("KHR_parallel_shader_compile");
          gl.bindVertexArray(gl.createVertexArray());
          blank = gl.createTexture();
          gl.bindTexture(gl.TEXTURE_2D, blank);
          gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, 1, 1);
          canvas.addEventListener("webglcontextlost", () => { lost = true; canvas.style.display = "none"; });
          document.body.append(canvas);
        }
      }
      if (!gl || lost) return false;
      canvas.width = Number(w); canvas.height = Number(h);
      return true;
    },
    canvas: () => canvas,
    size(w, h) {
      w = Number(w); h = Number(h);
      if (canvas && (canvas.width !== w || canvas.height !== h)) { canvas.width = w; canvas.height = h; }
    },
    density: () => g.devicePixelRatio || 1,
    lost: () => lost || !gl,
    shader(vertex, pixel) {
      const s = { name: pixel, done: false, error: "" };
      if (!gl) return { ...s, done: true, error: "no WebGL 2" };
      s.v = part(gl.VERTEX_SHADER, vertex ? code.get(vertex) ?? "" : WHOLE);
      s.p = part(gl.FRAGMENT_SHADER, code.get(pixel) ?? "");
      s.it = gl.createProgram();
      gl.attachShader(s.it, s.v);
      gl.attachShader(s.it, s.p);
      gl.linkProgram(s.it);
      return s;
    },
    ready,
    error: (s) => (ready(s) ? s.error : ""),
    texture(w, h, depth) {
      const t = { w: Number(w), h: Number(h), it: null, frame: null, depth: null };
      if (!gl) return t;
      t.it = gl.createTexture();
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, t.it);
      gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA16F, t.w, t.h);
      for (const k of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER]) gl.texParameteri(gl.TEXTURE_2D, k, gl.LINEAR);
      t.frame = gl.createFramebuffer();
      gl.bindFramebuffer(gl.FRAMEBUFFER, t.frame);
      gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t.it, 0);
      if (depth) {
        t.depth = gl.createRenderbuffer();
        gl.bindRenderbuffer(gl.RENDERBUFFER, t.depth);
        gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_COMPONENT24, t.w, t.h);
        gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, t.depth);
      }
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      return t;
    },
    // Three characters with six bits each for every number, see `Texture.fill`.
    fill(t, text) {
      if (!gl) return;
      const data = new Uint16Array(t.w * t.h * 4);
      for (let i = 0, j = 0; i < data.length; i++, j += 3) {
        data[i] = (text.charCodeAt(j) - 48) << 12 | (text.charCodeAt(j + 1) - 48) << 6 | (text.charCodeAt(j + 2) - 48);
      }
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, t.it);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, t.w, t.h, gl.RGBA, gl.HALF_FLOAT, data);
    },
    free(t) {
      if (!gl) return;
      for (let i = 0; i < 8; i++) if (slots[i] === t) slots[i] = null;
      gl.deleteTexture(t.it);
      gl.deleteFramebuffer(t.frame);
      if (t.depth) gl.deleteRenderbuffer(t.depth);
    },
    value(i, x) { values[Number(i) & 255] = x; },
    slot(i, t) { slots[Number(i) & 7] = t; },
    screen: () => screen,
    loop(frame) {
      if (!g.requestAnimationFrame) return; // no page, see `open`
      let last = 0, sent = 0, fence = null;
      // The pause of a hidden tab is not work.
      document.addEventListener("visibilitychange", () => { sent = 0; });
      const step = (now) => {
        if (lost) { fence = null; work = 0; }
        if (fence) {
          if (gl.clientWaitSync(fence, 0, 0) === gl.TIMEOUT_EXPIRED) { requestAnimationFrame(step); return; }
          gl.deleteSync(fence);
          fence = null;
          if (sent) work = now - sent;
        }
        const seconds = last ? Math.min(0.25, (now - last) / 1000) : 0;
        last = now;
        frame(seconds); // an error ends the loop, as in std/game.wr
        if (gl && !lost) {
          fence = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
          gl.flush();
          sent = now;
        }
        requestAnimationFrame(step);
      };
      requestAnimationFrame(step);
    },
    load: () => work,
    calm: () => !!g.matchMedia?.("(prefers-reduced-motion: reduce)").matches,
    clear(t) {
      if (!gl || lost) return;
      gl.bindFramebuffer(gl.FRAMEBUFFER, t.frame);
      gl.depthMask(true);
      gl.clearColor(0, 0, 0, 0);
      gl.clear(gl.COLOR_BUFFER_BIT | (t.depth ? gl.DEPTH_BUFFER_BIT : 0));
    },
    draw(s, target, count, add, clear) {
      if (!ready(s) || s.error || lost) return;
      count = Number(count);
      const [w, h] = target.screen ? [canvas.width, canvas.height] : [target.w, target.h];
      gl.bindFramebuffer(gl.FRAMEBUFFER, target.screen ? null : target.frame);
      gl.viewport(0, 0, w, h);
      gl.useProgram(s.it);
      gl.uniform4fv(s.values, values);
      gl.uniform2f(s.size, w, h);
      for (let i = 0; i < 8; i++) {
        gl.activeTexture(gl.TEXTURE0 + i);
        // A picture cannot be read while it is drawn.
        gl.bindTexture(gl.TEXTURE_2D, slots[i] && slots[i] !== target ? slots[i].it : blank);
      }
      const deep = count > 0 && !!target.depth;
      (deep ? gl.enable : gl.disable).call(gl, gl.DEPTH_TEST);
      (add ? gl.enable : gl.disable).call(gl, gl.BLEND);
      gl.blendFunc(gl.ONE, gl.ONE);
      gl.depthFunc(gl.LEQUAL);
      gl.depthMask(true);
      if (count > 0 && clear && !add) {
        gl.clearColor(0, 0, 0, 0);
        gl.clear(gl.COLOR_BUFFER_BIT | (deep ? gl.DEPTH_BUFFER_BIT : 0));
      }
      gl.depthMask(!add);
      gl.drawArrays(gl.TRIANGLES, 0, count > 0 ? count : 3);
    },
  };
})();
