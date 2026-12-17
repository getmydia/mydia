export const screens = [
  {
    id: "streaming.play",
    parityPage: "page:/play/:type/:id",
    slice: "system-streaming",
    path: "/play/movie/{movie}",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
    masks: [
      { selector: "video", reason: "video decode surface is not deterministic" },
    ],
  },
  {
    id: "streaming.admin_dashboard",
    parityPage: "page:/admin/dashboard",
    slice: "system-streaming",
    path: "/admin/dashboard",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
];
