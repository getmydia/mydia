// The building blocks of a film. Every block draws its scene at time `t` (in
// seconds, of `d`) and keeps its elements on `s`, the scene's own object.
export const RECORDINGS = window.RECORDINGS; // meta.json of each recording

export const clamp = (x, low = 0, high = 1) => Math.min(high, Math.max(low, x));
export const mix = (from, to, k) => from + (to - from) * k;
/** How far `t` is through a part that starts at `start` and lasts `length`. */
export const part = (t, start, length) => clamp((t - start) / length);
export const easeOut = (x) => 1 - (1 - clamp(x)) ** 4;
export const easeInOut = (x) => {
  const k = clamp(x);
  return k < 0.5 ? 4 * k ** 3 : 1 - (-2 * k + 2) ** 3 / 2;
};

export function element(html, parent) {
  const holder = document.createElement("div");
  holder.innerHTML = html;
  const made = holder.firstElementChild;
  parent.append(made);
  return made;
}

const loading = new Set();
/** Shows `src` in `img`; `loaded` waits for the pictures shown last. */
export function image(img, src) {
  if (img.dataset.shown !== src) {
    img.dataset.shown = src;
    img.src = src;
    loading.add(img);
  }
}
export async function loaded() {
  const waiting = [...loading];
  loading.clear();
  await Promise.all(
    waiting.map((img) =>
      img.decode().catch(() => {
        throw new Error(`Missing picture ${img.dataset.shown}`);
      }),
    ),
  );
}
export const frameOf = (name, n) => `/recordings/${name}/${String(n).padStart(5, "0")}.jpg`;
export const stillOf = (name, key) => `/recordings/${name}/${key}.jpg`;

/** A heading and a line of text that rise into place. `style` is big, end or corner. */
export function caption(s, t, d, heading, text = "", { style = "", top } = {}) {
  s.caption ??= element(
    `<div class="caption ${style}" ${top ? `style="top:${top}px"` : ""}><h1>${heading}</h1><p>${text}</p></div>`,
    s.root,
  );
  const leave = part(t, d - 0.35, 0.3);
  [...s.caption.children].forEach((line, i) => {
    const enter = easeOut(part(t, 0.12 + i * 0.14, 0.7));
    line.style.opacity = enter * (1 - leave);
    line.style.transform = `translateY(${(1 - enter) * 26 - leave * 14}px)`;
  });
}

const CURSOR =
  '<svg class="cursor" viewBox="0 0 24 24"><path d="M4 2l15 11.2-6.6 1L9 21z" fill="#fff" stroke="#0b0f1a" stroke-width="1.6" stroke-linejoin="round"/></svg>';

function enterWindow(node, t, d, rest = "") {
  const enter = easeOut(part(t, 0, 0.8));
  const leave = easeInOut(part(t, d - 0.35, 0.35));
  node.style.opacity = Math.min(enter * 1.6, 1) * (1 - leave);
  node.style.transform = `perspective(2200px) translateY(${(1 - enter) * 150 - leave * 30}px) rotateX(${(1 - enter) * 13}deg) scale(${mix(0.94, 1, enter) - leave * 0.02})${rest}`;
}

/**
 * Plays a 1440 x 810 recording in a window.
 *
 * `from` is its first frame. `zoom` lists moves as [time, scale, x, y, length]
 * with x and y the point to centre. `cursor: false` hides the pointer, `full`
 * fills the picture.
 */
export function recording(s, t, d, name, { from = 0, zoom = [], cursor = true, full = false } = {}) {
  const meta = RECORDINGS[name];
  const k = full ? 1920 / 1440 : 1;
  if (!s.window) {
    s.window = element(`<div class="window ${full ? "full" : ""}"><img></div>`, s.root);
    Object.assign(
      s.window.style,
      full
        ? { left: 0, top: 0, width: "1920px", height: "1080px" }
        : { left: "240px", top: "222px", width: "1440px", height: "810px" },
    );
    if (cursor) {
      s.ripple = element('<div class="ripple"></div>', s.window);
      s.cursor = element(CURSOR, s.window);
    }
  }
  const n = Math.round(clamp(from + t * 60, 0, meta.n - 1));
  const picture = s.window.firstElementChild;
  image(picture, frameOf(name, n));
  enterWindow(s.window, t, d);

  let [scale, x, y] = [1, 720, 405];
  for (const [start, toScale, toX, toY, length = 0.9] of zoom) {
    const move = easeInOut(part(t, start, length));
    [scale, x, y] = [mix(scale, toScale, move), mix(x, toX, move), mix(y, toY, move)];
  }
  const left = clamp(720 - x * scale, 1440 - 1440 * scale, 0);
  const top = clamp(405 - y * scale, 810 - 810 * scale, 0);
  picture.style.transform = `translate(${left * k}px, ${top * k}px) scale(${scale})`;
  if (cursor) {
    const at = [(meta.cursors[n][0] * scale + left) * k, (meta.cursors[n][1] * scale + top) * k];
    s.cursor.style.left = `${at[0] - 5}px`;
    s.cursor.style.top = `${at[1] - 3}px`;
    const click = meta.clicks.findLast((frame) => frame <= n) ?? Number.NEGATIVE_INFINITY;
    const spread = clamp((n - click) / 24);
    s.ripple.style.cssText = `left:${at[0] - 40 * spread}px;top:${at[1] - 40 * spread}px;width:${80 * spread}px;height:${80 * spread}px;opacity:${1 - spread}`;
  }
}

/** Stills of one page that wipe over each other, `each` seconds apart. */
export function wipe(s, t, d, name, keys, each) {
  if (!s.window) {
    s.window = element('<div class="window" style="left:240px;top:222px;width:1440px;height:810px"></div>', s.root);
    s.stills = keys.map((key) => {
      const still = element("<img>", s.window);
      image(still, stillOf(name, key));
      return still;
    });
  }
  enterWindow(s.window, t, d);
  s.stills.forEach((still, i) => {
    const edge = i ? easeInOut(part(t, 0.35 + i * each, 0.55)) * 125 : 125;
    still.style.clipPath = `polygon(0 0, ${edge}% 0, ${edge - 22}% 100%, 0 100%)`;
  });
}

/** The library's posters, drifting behind the opening words. */
export function posterWall(s, t, d) {
  const [columns, rows] = [8, 6];
  if (!s.wall) {
    const count = window.POSTERS.length;
    const stride = count % 7 ? 7 : 5; // keeps equal posters apart
    s.wall = element('<div class="wall"><div></div></div>', s.root);
    s.vignette = element('<div class="vignette"></div>', s.root);
    s.columns = Array.from({ length: columns }, (_, c) => {
      const column = element("<div></div>", s.wall.firstElementChild);
      for (let r = 0; r < rows; r++) {
        const poster = element(`<img style="top:${r * 400}px">`, column);
        image(poster, `/posters/${window.POSTERS[((c * rows + r) * stride) % count]}`);
      }
      return column;
    });
  }
  const enter = easeOut(part(t, 0, 1.6));
  const leave = easeInOut(part(t, d - 0.5, 0.5));
  s.wall.firstElementChild.style.transform = `rotateX(16deg) rotateZ(-7deg) scale(${mix(1.18, 1, enter) + leave * 0.12})`;
  s.wall.style.opacity = enter * (1 - leave);
  s.vignette.style.opacity = 1 - leave;
  s.columns.forEach((column, i) => {
    const drift = (i % 2 ? 1 : -1) * (60 + t * 34) + (i % 3) * 60;
    column.style.transform = `translate(${(i - 4) * 282 + 15}px, ${drift - 1200}px)`;
  });
}

/** The logo, a line and the address. */
export function endCard(s, t, line, address) {
  if (!s.logo) {
    s.logo = element('<img style="position:absolute;left:585px;top:330px;width:750px">', s.root);
    image(s.logo, "/brand/mydia-lockup-horizontal-on-dark.svg");
  }
  const enter = easeOut(part(t, 0.1, 0.9));
  s.logo.style.opacity = enter;
  s.logo.style.transform = `scale(${mix(0.9, 1, enter)})`;
  caption(s, t - 0.35, 99, line, address, { style: "end", top: 610 });
}
