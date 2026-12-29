// The server film: [seconds, draw] for each scene, in order.
import { caption, endCard, posterWall, RECORDINGS, recording, wipe } from "/film/kit.js";

const importing = RECORDINGS.import;
const adding = RECORDINGS.add;
const FIRST = 18; // the import recording's first frame in the film

export default [
  [3.7, (s, t, d) => {
    posterWall(s, t, d);
    caption(s, t - 0.35, d - 0.35, "Your movies and shows,<br>on your own server.", "Mydia Server: a self-hosted library and download manager", { style: "big", top: 392 });
  }],
  // As long as the import itself took.
  [(importing.n - FIRST) / 60, (s, t, d) => {
    recording(s, t, d, "import", { from: FIRST, zoom: [[0.5, 1.22, 860, 330], [(importing.marks.done - FIRST) / 60 + 1.8, 1.22, 860, 405]] });
    caption(s, t, d, "Point it at your folders", "Mydia identifies every file and adds it to your library.");
  }],
  [5.8, (s, t, d) => {
    recording(s, t, d, "home", { zoom: [[1.5, 1.22, 900, 440, 1.6]] });
    caption(s, t, d, "See everything at a glance", "What you own, what just arrived and what is trending.");
  }],
  [4.7, (s, t, d) => {
    recording(s, t, d, "movies", { zoom: [[3, 1.22, 900, 440]] });
    caption(s, t, d, "Browse your whole library", "Posters, quality and status on every title.");
  }],
  [4.9, (s, t, d) => {
    recording(s, t, d, "show", { cursor: false, zoom: [[2.4, 1.22, 900, 420, 1.2]] });
    caption(s, t, d, "Track every season", "See which episodes you have and which are missing.");
  }],
  [adding.n / 60 + 0.1, (s, t, d) => {
    recording(s, t, d, "add", { zoom: [[0.2, 1.3, 822, 200], [(adding.marks.search + 27) / 60, 1.3, 822, 480]] });
    caption(s, t, d, "Search, then add", "Mydia monitors the title and downloads matching releases from your indexers.");
  }],
  [4.6, (s, t, d) => {
    recording(s, t, d, "calendar", { cursor: false, zoom: [[0.5, 1.22, 900, 430, 1.4]] });
    caption(s, t, d, "Know what airs next", "Every upcoming episode of your shows, day by day.");
  }],
  [5.2, (s, t, d) => {
    wipe(s, t, d, "themes", ["mydia-dark", "dracula", "nord", "sunset", "mydia-light"], 0.72);
    caption(s, t, d, "Make it yours", "14 built-in themes, light and dark.");
  }],
  [3.9, (s, t) => endCard(s, t, "Free, open source and self-hosted.", "mydia.dev/server")],
];
