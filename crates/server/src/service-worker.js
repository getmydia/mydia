// Retires the service worker of the Elixir web UI.
//
// Up to 0.21 that UI registered a worker at this URL. This app has none, and a
// browser keeps the old worker, with everything it cached, for as long as the
// URL answers 404. So this version replaces it, deletes its caches and
// unregisters itself. Pages open at that moment keep working: with no fetch
// handler here, their requests go to the network.
//
// The web player under /player/ has a worker of its own, in a narrower scope;
// neither it nor any cache not named below is touched.
const OLD_CACHES = ["mydia-v1", "mydia-v2"];

self.addEventListener("install", () => self.skipWaiting());

self.addEventListener("activate", (event) => {
  event.waitUntil(
    Promise.allSettled(OLD_CACHES.map((name) => caches.delete(name))).then(() =>
      self.registration.unregister(),
    ),
  );
});
