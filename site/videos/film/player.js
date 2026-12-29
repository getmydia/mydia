// The player film: [seconds, draw] for each scene, in order.
import { caption, clamp, easeInOut, easeOut, element, endCard, frameOf, image, mix, part, RECORDINGS, recording, stillOf, wipe } from "/film/kit.js";

const leaving = (t, d) => easeInOut(part(t, d - 0.35, 0.35));

function device(s, [width, height, left, top, radius], src) {
  const made = element(
    `<div class="device" style="left:${left}px;top:${top}px;width:${width}px;height:${height}px;border-radius:${radius}px"><img></div>`,
    s.root,
  );
  image(made.firstElementChild, src);
  return made;
}

function intro(s, t, d) {
  if (!s.pills) {
    s.pills = ["Plex", "Jellyfin", "Mydia Server"].map((name) => element(`<div class="pill">${name}</div>`, s.root));
    s.mark = element('<img style="position:absolute;left:865px;top:660px;width:190px">', s.root);
    image(s.mark, "/brand/mydia-mark-on-dark.svg");
  }
  const gather = easeInOut(part(t, 2.35, 0.75));
  s.pills.forEach((pill, i) => {
    const enter = easeOut(part(t, 0.55 + i * 0.13, 0.6));
    pill.style.left = `${mix(450 + i * 360, 810, gather)}px`;
    pill.style.opacity = enter * (1 - part(gather, 0.65, 0.35));
    pill.style.transform = `translateY(${(1 - enter) * 50}px) scale(${mix(1, 0.45, gather)})`;
  });
  const enter = easeOut(part(t, 2.85, 0.6));
  const leave = easeInOut(part(t, d - 0.4, 0.4));
  s.mark.style.opacity = enter * (1 - leave);
  s.mark.style.transform = `scale(${mix(0.5, 1, enter) + leave * 0.15})`;
  caption(s, t - 0.1, d - 0.1, "One player<br>for all your servers.", "", { style: "big", top: 330 });
}

function devices(s, t, d) {
  const phone = (n) => frameOf("player_phone", Math.round(clamp(n, 0, RECORDINGS.player_phone.n - 1)));
  s.devices ??= [
    device(s, [1120, 630, 400, 290, 14], stillOf("player_themes", "booth")),
    device(s, [680, 510, 170, 500, 22], stillOf("player_tablet", "home")),
    device(s, [312, 675, 1430, 345, 44], phone(0)),
  ];
  image(s.devices[2].firstElementChild, phone((t - 1) * 55));
  const leave = leaving(t, d);
  s.devices.forEach((node, i) => {
    const enter = easeOut(part(t, 0.1 + i * 0.22, 0.95));
    node.style.opacity = Math.min(1, enter * 1.5) * (1 - leave);
    node.style.transform = `translateY(${(1 - enter) * 190 - leave * 30 - t * i * 3}px)`;
  });
  caption(s, t, d, "On every screen you own", "Android, Android TV, iOS, iPadOS, macOS, Windows, Linux and the web.");
}

const FEATURES = [
  ["Download for offline", "Movies and episodes, saved on your device."],
  ["Cast to the TV", "Chromecast and DLNA on your home network."],
  ["Switch profiles", "Plex Home users, with PIN support."],
];

function features(s, t, d) {
  s.phone ??= device(s, [398, 861, 300, 110, 54], stillOf("player_phone_title", "title"));
  s.lines ??= FEATURES.map(([heading, text], i) =>
    element(`<div class="feature" style="top:${268 + i * 196}px"><h1>${heading}</h1><p>${text}</p></div>`, s.root),
  );
  const enter = easeOut(part(t, 0, 0.8));
  const leave = leaving(t, d);
  s.phone.style.opacity = enter * (1 - leave);
  s.phone.style.transform = `translateY(${(1 - enter) * 160 - leave * 30}px)`;
  s.lines.forEach((line, i) => {
    const k = easeOut(part(t, 0.35 + i * 0.55, 0.7));
    line.style.opacity = k * (1 - leave);
    line.style.transform = `translateX(${(1 - k) * 50}px)`;
  });
}

function playback(s, t, d) {
  recording(s, t, d, "player_playback", { cursor: false, full: true });
  // The film's licence asks for this credit.
  s.credit ??= element('<div class="credit">Sintel © Blender Foundation, CC BY 3.0</div>', s.root);
  s.credit.style.opacity = easeOut(part(t, 0.4, 0.6)) * (1 - part(t, d - 0.35, 0.3));
  caption(s, t, d, "Hardware-accelerated playback", "", { style: "corner", top: 28 });
}

export default [
  [4, intro],
  [4.7, (s, t, d) => {
    recording(s, t, d, "player_home", { cursor: false });
    caption(s, t, d, "Pick up where you left off", "Movies and episodes in progress, from every connected server.");
  }],
  [RECORDINGS.player_show.n / 60 + 0.3, (s, t, d) => {
    recording(s, t, d, "player_show");
    caption(s, t, d, "Browse your shows and movies", "Seasons, cast and what to watch next.");
  }],
  [4.5, playback],
  [6, devices],
  [5, features],
  [4, (s, t, d) => {
    wipe(s, t, d, "player_themes", ["booth", "oled", "slate"], 1);
    caption(s, t, d, "Pick your theme", "Projection Booth, OLED Black or Slate.");
  }],
  [3.9, (s, t) => endCard(s, t, "Free and open source.", "mydia.dev/player")],
];
