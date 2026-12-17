export const screens = [
  {
    id: "downloads.queue",
    parityPage: "page:/downloads",
    slice: "downloads",
    path: "/downloads",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
    states: [
      { name: "issues", steps: [{ visitQuery: "tab=issues" }] },
    ],
  },
  {
    id: "downloads.clients",
    parityPage: "page:/admin/clients",
    slice: "downloads",
    path: "/admin/clients",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
  {
    id: "downloads.path_mappings",
    parityPage: "page:/admin/path-mappings",
    slice: "downloads",
    path: "/admin/path-mappings",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
  {
    id: "downloads.release_blacklist",
    parityPage: "page:/admin/release-blacklist",
    slice: "downloads",
    path: "/admin/release-blacklist",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
];
