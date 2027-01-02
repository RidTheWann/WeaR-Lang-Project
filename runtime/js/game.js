// Browser side of std/game.wr: canvas 2D, input, sound. Used by the js and wasm targets.
const wear_game = (() => {
  const g = globalThis;
  let canvas = null, ctx = null, W = 0, H = 0;
  let last = 0, dt = 0, running = false, closed = false, callback = null;
  const down = new Set(), pressed = new Set(), released = new Set();
  const mouse = [0, 0, 0, 0, 0, 0, 0, 0];
  let audio = null, noise = null, late = [];
  const styles = new Map();

  // 0xRRGGBB with the *inverted* alpha in the top byte, so that plain RGB numbers are opaque.
  const css = (c) => {
    c = Number(c);
    let s = styles.get(c);
    if (s === undefined) {
      const a = 255 - (Math.floor(c / 0x1000000) & 255);
      const r = (c >> 16) & 255, gr = (c >> 8) & 255, b = c & 255;
      s = a === 255 ? `rgb(${r},${gr},${b})` : `rgba(${r},${gr},${b},${a / 255})`;
      if (styles.size > 4096) styles.clear();
      styles.set(c, s);
    }
    return s;
  };

  // The name of a key says where it is on the keyboard. keydown and keyup agree about that, whatever Shift does.
  const places = new Map(Object.entries({
    Space: "space", ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up", ArrowDown: "down", Enter: "enter",
    NumpadEnter: "enter", Escape: "escape", ShiftLeft: "shift", ShiftRight: "shift", ControlLeft: "ctrl",
    ControlRight: "ctrl", AltLeft: "alt", AltRight: "alt", Tab: "tab", Backspace: "backspace",
    Backquote: "`", Minus: "-", Equal: "=", BracketLeft: "[", BracketRight: "]", Backslash: "\\", Semicolon: ";",
    Quote: "'", Comma: ",", Period: ".", Slash: "/",
    NumpadAdd: "=", NumpadSubtract: "-", NumpadDivide: "/", NumpadDecimal: ".",
  }));
  for (const c of "abcdefghijklmnopqrstuvwxyz") places.set(`Key${c.toUpperCase()}`, c);
  for (const c of "0123456789") places.set(`Digit${c}`, c).set(`Numpad${c}`, c);
  const known = new Set(places.values());

  // Programs may also use capital letters and the characters that a US keyboard gives with Shift.
  const shifted = "~!@#$%^&*()_+{}|:\"<>?", plain = "`1234567890-=[]\\;',./";
  const keyNamed = (name) => {
    if (known.has(name)) return name;
    name = name.toLowerCase();
    if (name === " ") return "space";
    return name.length === 1 && shifted.includes(name) ? plain[shifted.indexOf(name)] : name;
  };

  function clearPresses() {
    pressed.clear(); released.clear();
    mouse[5] = mouse[6] = mouse[7] = 0;
  }

  function listen() {
    const typing = (e) => /^(INPUT|TEXTAREA|SELECT)$/.test(e.target?.tagName ?? "") || e.target?.isContentEditable;
    g.addEventListener("keydown", (e) => {
      if (typing(e)) return;
      const n = places.get(e.code);
      if (!n) return;
      if (!down.has(n)) pressed.add(n);
      down.add(n);
      if (running && /^(left|right|up|down|space|tab|backspace)$/.test(n)) e.preventDefault();
      if (e.target === canvas && /^(left|right|up|down|space)$/.test(n)) e.preventDefault();
    });
    g.addEventListener("keyup", (e) => {
      const n = places.get(e.code);
      if (down.delete(n)) released.add(n);
    });
    // Keys released while another window has the focus never send keyup.
    g.addEventListener("blur", () => {
      down.forEach((n) => released.add(n));
      down.clear();
      mouse[2] = mouse[3] = mouse[4] = 0;
    });
    // Browsers keep sound back until the first key press or click.
    for (const kind of ["keydown", "pointerdown", "pointerup", "click"]) {
      g.addEventListener(kind, () => { if (audio && audio.state !== "running") audio.resume(); }, true);
    }
    const move = (e) => {
      const r = canvas.getBoundingClientRect();
      mouse[0] = (e.clientX - r.left) * W / r.width;
      mouse[1] = (e.clientY - r.top) * H / r.height;
    };
    canvas.addEventListener("pointermove", move);
    canvas.addEventListener("pointerdown", (e) => {
      move(e);
      const b = Math.min(e.button, 2);
      mouse[2 + b] = 1;
      mouse[5 + b] = 1;
      canvas.setPointerCapture?.(e.pointerId);
      canvas.focus?.();
      e.preventDefault();
    });
    const up = (e) => { mouse[2 + Math.min(Math.max(e.button, 0), 2)] = 0; };
    canvas.addEventListener("pointerup", up);
    canvas.addEventListener("pointercancel", up);
    canvas.addEventListener("contextmenu", (e) => e.preventDefault());
  }

  function tone(freq, seconds, volume, shape) {
    const t = audio.currentTime, gain = audio.createGain();
    gain.gain.setValueAtTime(volume, t);
    gain.gain.exponentialRampToValueAtTime(0.001, t + seconds);
    gain.connect(audio.destination);
    let src;
    if (shape === 3) {
      if (!noise) {
        noise = audio.createBuffer(1, audio.sampleRate, audio.sampleRate);
        const d = noise.getChannelData(0);
        for (let i = 0; i < d.length; i++) d[i] = Math.random() * 2 - 1;
      }
      src = audio.createBufferSource();
      src.buffer = noise;
      src.loop = true;
    } else {
      src = audio.createOscillator();
      src.type = ["square", "sine", "sawtooth"][shape] ?? "square";
      src.frequency.value = freq;
    }
    src.connect(gain);
    src.start(t);
    src.stop(t + seconds);
  }

  // The sounds of the last moment, for the start of the audio: the key press that allows sound often asks for one.
  const recent = () => late.filter((s) => g.performance.now() - s.at < 100);

  return {
    open(title, w, h) {
      if (!g.document) return false;
      closed = false;
      W = Number(w); H = Number(h);
      const first = !canvas;
      canvas = document.getElementById("wear-canvas");
      if (!canvas) {
        canvas = document.createElement("canvas");
        canvas.id = "wear-canvas";
        document.body.append(canvas);
      }
      canvas.hidden = false;
      canvas.tabIndex = 0;
      const ratio = Math.min(g.devicePixelRatio || 1, 3);
      canvas.width = Math.round(W * ratio);
      canvas.height = Math.round(H * ratio);
      Object.assign(canvas.style, {
        display: "block", width: `min(100%, ${W}px)`, height: "auto", aspectRatio: `${W} / ${H}`,
        touchAction: "none", outline: "none",
      });
      ctx = canvas.getContext("2d");
      ctx.scale(ratio, ratio);
      ctx.textBaseline = "top";
      document.title = title;
      if (first) listen();
      canvas.focus?.({ preventScroll: true });
      return true;
    },
    // `frame` returns true, or nothing when the program has ended.
    loop(frame) {
      callback = frame;
      if (running || closed) return; // called from a frame: the new function takes over with the next one
      running = true;
      last = 0;
      const tick = (now) => {
        // Long pauses (hidden tab, debugger) must not become one giant step.
        dt = last ? Math.min((now - last) / 1000, 0.1) : 1 / 60;
        last = now;
        running = !closed && callback(dt) === true && !closed;
        if (!running) return;
        clearPresses();
        g.requestAnimationFrame(tick);
      };
      g.requestAnimationFrame(tick);
    },
    // gpu.run can drive input for a game without a second animation loop.
    beginGpuFrame(seconds) { if (!running) dt = seconds; },
    endGpuFrame() { if (!running) clearPresses(); },
    begin: () => false,
    end() {},
    quit() { closed = true; },
    delta: () => dt,
    width: () => W,
    height: () => H,
    clear(c) { ctx.fillStyle = css(Number(c) & 0xFFFFFF); ctx.fillRect(0, 0, W, H); },
    rect(x, y, w, h, c) { ctx.fillStyle = css(c); ctx.fillRect(x, y, w, h); },
    circle(x, y, r, c) {
      if (!(r > 0)) return;
      ctx.fillStyle = css(c); ctx.beginPath(); ctx.arc(x, y, r, 0, Math.PI * 2); ctx.fill();
    },
    line(x1, y1, x2, y2, w, c) {
      if (!(w > 0)) return; // the canvas would keep the last width
      ctx.strokeStyle = css(c); ctx.lineWidth = w; ctx.beginPath(); ctx.moveTo(x1, y1); ctx.lineTo(x2, y2); ctx.stroke();
    },
    triangle(x1, y1, x2, y2, x3, y3, c) {
      ctx.fillStyle = css(c); ctx.beginPath(); ctx.moveTo(x1, y1); ctx.lineTo(x2, y2); ctx.lineTo(x3, y3); ctx.closePath(); ctx.fill();
    },
    text(s, x, y, size, c) {
      if (!(size > 0)) return;
      ctx.font = `${size}px ui-monospace, "SF Mono", Menlo, Consolas, "DejaVu Sans Mono", monospace`;
      ctx.fillStyle = css(c);
      // Force the documented advance of 0.6 * size whatever font the system picks.
      const chars = [...s];
      for (let i = 0; i < chars.length; i++) ctx.fillText(chars[i], x + i * size * 0.6, y);
    },
    // A picture is a value of JavaScript, so it goes away with the last Image that holds it.
    imageNew(w, h) {
      const c = document.createElement("canvas");
      c.width = Math.max(1, Number(w)); c.height = Math.max(1, Number(h));
      return { c, x: c.getContext("2d") };
    },
    imageSet(im, x, y, c) {
      x = Number(x); y = Number(y);
      im.x.clearRect(x, y, 1, 1);
      im.x.fillStyle = css(c);
      im.x.fillRect(x, y, 1, 1);
    },
    imageDraw(im, x, y, w, h, flip) {
      if (!(w > 0) || !(h > 0)) return;
      ctx.imageSmoothingEnabled = false;
      if (flip) {
        ctx.save(); ctx.translate(x + w, y); ctx.scale(-1, 1); ctx.drawImage(im.c, 0, 0, w, h); ctx.restore();
      } else {
        ctx.drawImage(im.c, x, y, w, h);
      }
    },
    // 1 or 0; -1: there is no such key.
    key(name, mode) {
      const n = keyNamed(name);
      return known.has(n) ? +[down, pressed, released][Number(mode)].has(n) : -1;
    },
    mouse: (what) => mouse[Number(what)] ?? 0,
    beep(freq, seconds, volume, shape) {
      const A = g.AudioContext ?? g.webkitAudioContext;
      if (!A || !(seconds > 0) || !(volume > 0) || !Number.isFinite(freq)) return;
      seconds = Math.min(seconds, 10);
      volume = Math.min(volume, 1);
      shape = Number(shape);
      if (!audio) {
        audio = new A();
        audio.onstatechange = () => {
          if (audio.state !== "running") return;
          for (const s of recent()) tone(...s.sound);
          late = [];
        };
      }
      if (audio.state === "running") {
        tone(freq, seconds, volume, shape);
        return;
      }
      late = recent();
      late.push({ at: g.performance.now(), sound: [freq, seconds, volume, shape] });
    },
  };
})();
