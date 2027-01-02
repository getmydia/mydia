export const screens = [
  {
    id: "indexers.search",
    parityPage: "page:/search",
    slice: "indexers-quality",
    path: "/search",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
  {
    id: "indexers.admin",
    parityPage: "page:/admin/indexers",
    slice: "indexers-quality",
    path: "/admin/indexers",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
  {
    id: "quality.profiles",
    parityPage: "page:/admin/quality",
    slice: "indexers-quality",
    path: "/admin/quality",
    // The guided setup has Elixir's address here; the editor is behind it.
    spaPath: "/admin/quality/profiles",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
  {
    id: "quality.custom_formats",
    parityPage: "page:/admin/custom-formats",
    slice: "indexers-quality",
    path: "/admin/custom-formats",
    viewports: ["desktop", "phone"],
    themes: ["mydia-dark"],
  },
];
