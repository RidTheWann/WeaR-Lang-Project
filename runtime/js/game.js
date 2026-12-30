// Browser side of std/game.wr: canvas 2D, input, sound. Used by the js and wasm targets.
const wear_game = (() => {
  const g = globalThis;
  let canvas = null, ctx = null, W = 0, H = 0;
  let last = 0, dt = 0, running = false, callback = null;
  const down = new Set(), pressed = new Set(), released = new Set();
  const mouse = [0, 0, 0, 0, 0, 0, 0, 0];
  const images = [];
  let audio = null, noise = null;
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

  const names = {
    " ": "space", ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up", ArrowDown: "down",
    Enter: "enter", Escape: "escape", Shift: "shift", Control: "ctrl", Alt: "alt", Tab: "tab",
    Backspace: "backspace",
  };
  const keyName = (e) => {
    // The physical key, so that WASD works while Shift is held.
    if (/^Key[A-Z]$/.test(e.code)) return e.code[3].toLowerCase();
    if (/^Digit[0-9]$/.test(e.code)) return e.code[5];
    return names[e.key] ?? (e.key.length === 1 ? e.key.toLowerCase() : "");
  };

  function listen() {
    const typing = (e) => /^(INPUT|TEXTAREA|SELECT)$/.test(e.target?.tagName ?? "") || e.target?.isContentEditable;
    g.addEventListener("keydown", (e) => {
      if (typing(e)) return;
      const n = keyName(e);
      if (!n) return;
      if (!down.has(n)) pressed.add(n);
      down.add(n);
      if (/^(left|right|up|down|space|tab|backspace)$/.test(n)) e.preventDefault();
    });
    g.addEventListener("keyup", (e) => {
      const n = keyName(e);
      if (down.delete(n)) released.add(n);
    });
    // Keys released while another window has the focus never send keyup.
    g.addEventListener("blur", () => { down.clear(); mouse[2] = mouse[3] = mouse[4] = 0; });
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

  return {
    open(title, w, h) {
      if (!g.document) return false;
      W = Number(w); H = Number(h);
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
      listen();
      canvas.focus?.({ preventScroll: true });
      return true;
    },
    loop(frame) {
      callback = frame;
      running = true;
      last = 0;
      const tick = (now) => {
        if (!running) return;
        // Long pauses (hidden tab, debugger) must not become one giant step.
        dt = last ? Math.min((now - last) / 1000, 0.1) : 1 / 60;
        last = now;
        try {
          callback(dt);
        } catch (e) {
          running = false;
          throw e;
        }
        pressed.clear(); released.clear();
        mouse[5] = mouse[6] = mouse[7] = 0;
        g.requestAnimationFrame(tick);
      };
      g.requestAnimationFrame(tick);
    },
    begin: () => false,
    end() {},
    quit() { running = false; },
    delta: () => dt,
    width: () => W,
    height: () => H,
    clear(c) { ctx.globalCompositeOperation = "copy"; ctx.fillStyle = css(c); ctx.fillRect(0, 0, W, H); ctx.globalCompositeOperation = "source-over"; },
    rect(x, y, w, h, c) { ctx.fillStyle = css(c); ctx.fillRect(x, y, w, h); },
    circle(x, y, r, c) {
      if (!(r > 0)) return;
      ctx.fillStyle = css(c); ctx.beginPath(); ctx.arc(x, y, r, 0, Math.PI * 2); ctx.fill();
    },
    line(x1, y1, x2, y2, w, c) {
      ctx.strokeStyle = css(c); ctx.lineWidth = w; ctx.beginPath(); ctx.moveTo(x1, y1); ctx.lineTo(x2, y2); ctx.stroke();
    },
    triangle(x1, y1, x2, y2, x3, y3, c) {
      ctx.fillStyle = css(c); ctx.beginPath(); ctx.moveTo(x1, y1); ctx.lineTo(x2, y2); ctx.lineTo(x3, y3); ctx.closePath(); ctx.fill();
    },
    text(s, x, y, size, c) {
      ctx.font = `${size}px ui-monospace, "SF Mono", Menlo, Consolas, "DejaVu Sans Mono", monospace`;
      ctx.fillStyle = css(c);
      // Force the documented advance of 0.6 * size whatever font the system picks.
      const chars = [...s];
      for (let i = 0; i < chars.length; i++) ctx.fillText(chars[i], x + i * size * 0.6, y);
    },
    imageNew(w, h) {
      const c = document.createElement("canvas");
      c.width = Math.max(1, Number(w)); c.height = Math.max(1, Number(h));
      images.push({ c, x: c.getContext("2d") });
      return images.length - 1;
    },
    imageSet(id, x, y, c) {
      const im = images[Number(id)];
      x = Number(x); y = Number(y);
      im.x.clearRect(x, y, 1, 1);
      im.x.fillStyle = css(c);
      im.x.fillRect(x, y, 1, 1);
    },
    imageDraw(id, x, y, w, h, flip) {
      const im = images[Number(id)];
      ctx.imageSmoothingEnabled = false;
      if (flip) {
        ctx.save(); ctx.translate(x + w, y); ctx.scale(-1, 1); ctx.drawImage(im.c, 0, 0, w, h); ctx.restore();
      } else {
        ctx.drawImage(im.c, x, y, w, h);
      }
    },
    key(name, mode) {
      mode = Number(mode);
      return (mode === 0 ? down : mode === 1 ? pressed : released).has(name);
    },
    mouse: (what) => mouse[Number(what)] ?? 0,
    beep(freq, seconds, volume, shape) {
      const A = g.AudioContext ?? g.webkitAudioContext;
      if (!A || !(seconds > 0)) return;
      seconds = Math.min(seconds, 10);
      volume = Math.min(Math.max(volume, 0), 1);
      audio ??= new A();
      // Browsers keep audio suspended until the first key press or click.
      if (audio.state === "suspended") audio.resume();
      const t = audio.currentTime, gain = audio.createGain();
      gain.gain.setValueAtTime(volume, t);
      gain.gain.exponentialRampToValueAtTime(0.001, t + seconds);
      gain.connect(audio.destination);
      let src;
      if (Number(shape) === 3) {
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
        src.type = ["square", "sine", "sawtooth"][Number(shape)] ?? "square";
        src.frequency.value = freq;
      }
      src.connect(gain);
      src.start(t);
      src.stop(t + seconds);
    },
  };
})();
